//! Account-scoped authenticated IMAP sessions.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{watch, Notify, OwnedSemaphorePermit, Semaphore};

use crate::error::{Error, Result};
use crate::mailbox::AccountId;

use super::ImapUpstream;

const ADOPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct PoolState {
    accounts: HashMap<AccountId, Arc<AccountPool>>,
}

/// Authentication endpoint identity used to detect account reconfiguration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountEndpointConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_reference: String,
    pub tls_server_name: Option<String>,
}

impl AccountEndpointConfig {
    pub fn for_account(account: &crate::mailbox::Account) -> Self {
        Self {
            host: account.upstream_host.clone(),
            port: account.upstream_port,
            username: account.username.clone(),
            auth_reference: account.auth.as_str().to_string(),
            tls_server_name: account.tls.server_name.clone(),
        }
    }
}

struct AccountPool {
    semaphore: Arc<Semaphore>,
    capacity: usize,
    endpoint: Mutex<Option<AccountEndpointConfig>>,
    idle: Mutex<Vec<IdleSession>>,
    authenticated: AtomicBool,
    changed: Notify,
    invalidated: watch::Sender<u64>,
    interactive_waiters: Arc<AtomicUsize>,
    interactive_notify: Notify,
}

struct InteractiveWaiter {
    pool: Arc<AccountPool>,
}

impl InteractiveWaiter {
    fn new(pool: &Arc<AccountPool>) -> Self {
        pool.interactive_waiters.fetch_add(1, Ordering::SeqCst);
        pool.interactive_notify.notify_waiters();
        Self {
            pool: Arc::clone(pool),
        }
    }
}

impl Drop for InteractiveWaiter {
    fn drop(&mut self) {
        self.pool.interactive_waiters.fetch_sub(1, Ordering::SeqCst);
    }
}

struct IdleSession {
    session: ImapUpstream,
    permit: OwnedSemaphorePermit,
    generation: u64,
}

/// Reuses authenticated connections while counting idle connections against
/// the configured per-account limit.
#[derive(Default)]
pub struct SessionPool {
    state: Mutex<PoolState>,
}

/// An exclusive connection slot. Dropping it closes an unchecked-in session.
pub struct SessionLease {
    pool: Arc<AccountPool>,
    permit: Option<OwnedSemaphorePermit>,
    generation: u64,
    invalidated: watch::Receiver<u64>,
    pub session: Option<ImapUpstream>,
}

/// A counted connection slot with no session, used by auxiliary connections.
pub struct ConnectionSlot {
    _permit: OwnedSemaphorePermit,
}

impl SessionPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn account(&self, account: AccountId, limit: u16) -> Result<Arc<AccountPool>> {
        if limit == 0 {
            return Err(Error::Config(
                "account connection limit must be greater than zero".into(),
            ));
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(pool) = state.accounts.get(&account) {
            if pool.capacity != usize::from(limit) {
                let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
                pool.invalidated
                    .send_modify(|generation| *generation = generation.wrapping_add(1));
                pool.semaphore.close();
                idle.clear();
                pool.changed.notify_waiters();
                if pool.semaphore.available_permits() != pool.capacity {
                    return Err(Error::Unavailable(
                        "upstream connection limit changed; active sessions are closing".into(),
                    ));
                }
                drop(idle);
                state.accounts.remove(&account);
            }
        }
        Ok(Arc::clone(state.accounts.entry(account).or_insert_with(
            || {
                let (invalidated, _) = watch::channel(0);
                Arc::new(AccountPool {
                    semaphore: Arc::new(Semaphore::new(usize::from(limit))),
                    capacity: usize::from(limit),
                    endpoint: Mutex::new(None),
                    idle: Mutex::new(Vec::new()),
                    authenticated: AtomicBool::new(false),
                    changed: Notify::new(),
                    invalidated,
                    interactive_waiters: Arc::new(AtomicUsize::new(0)),
                    interactive_notify: Notify::new(),
                })
            },
        )))
    }

    /// Wait for an idle authenticated session or a new connection slot.
    pub async fn checkout(&self, account: AccountId, limit: u16) -> Result<SessionLease> {
        let pool = self.account(account, limit)?;
        let _waiter = InteractiveWaiter::new(&pool);
        loop {
            let notified = pool.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(lease) = Self::take_idle(&pool) {
                return Ok(lease);
            }
            let acquire = Arc::clone(&pool.semaphore).acquire_owned();
            tokio::select! {
                permit = acquire => {
                    let permit = permit.map_err(|_| Error::Unavailable("upstream connection pool closed".into()))?;
                    let receiver = pool.invalidated.subscribe();
                    let generation = *receiver.borrow();
                    return Ok(SessionLease { pool: Arc::clone(&pool), permit: Some(permit), generation, invalidated: receiver, session: None });
                }
                _ = &mut notified => {}
            }
        }
    }

    /// Wait for a connection while leaving `reserve` permits available for
    /// interactive work.
    ///
    /// Idle sessions are reused first, so an already open background session
    /// does not consume an extra permit. When no permit is free above the
    /// reserve, the caller waits until an interactive user releases one.
    pub async fn checkout_background(
        &self,
        account: AccountId,
        limit: u16,
        reserve: u16,
    ) -> Result<SessionLease> {
        let pool = self.account(account, limit)?;
        let reserve = reserve.min(limit.saturating_sub(1));
        loop {
            let notified = pool.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(lease) = Self::take_idle(&pool) {
                return Ok(lease);
            }
            if pool.semaphore.available_permits() > usize::from(reserve) {
                if let Ok(permit) = Arc::clone(&pool.semaphore).try_acquire_owned() {
                    let receiver = pool.invalidated.subscribe();
                    let generation = *receiver.borrow();
                    return Ok(SessionLease {
                        pool: Arc::clone(&pool),
                        permit: Some(permit),
                        generation,
                        invalidated: receiver,
                        session: None,
                    });
                }
            }
            notified.await;
        }
    }

    /// Resolve when an interactive client is waiting for a connection.
    ///
    /// A background pass selects on this to yield its session so the client
    /// can proceed instead of waiting for the whole synchronization pass.
    pub async fn wait_for_interactive(&self, account: AccountId, limit: u16) -> Result<()> {
        let pool = self.account(account, limit)?;
        loop {
            let notified = pool.interactive_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if pool.interactive_waiters.load(Ordering::SeqCst) > 0 {
                return Ok(());
            }
            notified.await;
        }
    }

    /// Shared counter of interactive clients waiting for this account.
    ///
    /// Background work polls it at command boundaries so it can check its
    /// session in cleanly instead of being cancelled mid-command.
    pub fn interactive_waiter_counter(
        &self,
        account: AccountId,
        limit: u16,
    ) -> Result<Arc<AtomicUsize>> {
        Ok(Arc::clone(
            &self.account(account, limit)?.interactive_waiters,
        ))
    }

    /// Resolve when no interactive client is waiting for a connection.
    pub async fn wait_for_no_interactive(&self, account: AccountId, limit: u16) -> Result<()> {
        let pool = self.account(account, limit)?;
        loop {
            let notified = pool.interactive_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if pool.interactive_waiters.load(Ordering::SeqCst) == 0 {
                return Ok(());
            }
            notified.await;
        }
    }

    /// Bind a newly created account pool to its authenticated endpoint.
    pub fn bind_endpoint(&self, account: AccountId, config: &AccountEndpointConfig) -> Result<()> {
        let endpoint = config.clone();
        let pool = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .get(&account)
            .cloned()
            .ok_or_else(|| Error::Unavailable("upstream session pool is not active".into()))?;
        let mut current = pool
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if current.as_ref().is_some_and(|current| current != &endpoint) {
            return Err(Error::Unavailable(
                "upstream account configuration changed during login".into(),
            ));
        }
        *current = Some(endpoint);
        Ok(())
    }

    /// Bind the account endpoint before a pooled operation and invalidate the
    /// pool when the endpoint or connection limit changed.
    pub fn ensure_endpoint(
        &self,
        account: AccountId,
        limit: u16,
        config: &AccountEndpointConfig,
    ) -> Result<()> {
        let pool = self.account(account, limit)?;
        let changed = {
            let mut current = pool
                .endpoint
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let changed = current.as_ref().is_some_and(|existing| existing != config);
            if current.is_none() || changed {
                *current = Some(config.clone());
            }
            changed
        };
        if changed {
            self.invalidate(account);
        }
        Ok(())
    }

    /// Invalidate sessions when account identity or connection limits change.
    pub fn retain_if_current(
        &self,
        account: AccountId,
        limit: u16,
        config: &AccountEndpointConfig,
    ) {
        let endpoint = config.clone();
        let pool = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .get(&account)
            .cloned();
        let Some(pool) = pool else {
            return;
        };
        if pool.capacity != usize::from(limit) {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.accounts.remove(&account);
            drop(state);
            self.invalidate_pool(&pool);
            return;
        }
        let mut current = pool
            .endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match current.as_ref() {
            None => *current = Some(endpoint),
            Some(existing) if existing != &endpoint => {
                *current = Some(endpoint);
                drop(current);
                self.invalidate(account);
            }
            Some(_) => {}
        }
    }

    /// Drop pools for accounts that are no longer present in configuration.
    pub fn retain_accounts(&self, accounts: &std::collections::HashSet<AccountId>) {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let ids = state
                .accounts
                .keys()
                .filter(|id| !accounts.contains(*id))
                .copied()
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| state.accounts.remove(&id))
                .collect::<Vec<_>>()
        };
        for pool in removed {
            self.invalidate_pool(&pool);
        }
    }

    fn invalidate_pool(&self, pool: &Arc<AccountPool>) {
        let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
        pool.authenticated.store(false, Ordering::SeqCst);
        pool.invalidated
            .send_modify(|generation| *generation = generation.wrapping_add(1));
        pool.semaphore.close();
        idle.clear();
        pool.changed.notify_waiters();
    }

    /// Close every session, including active leases through invalidation.
    pub fn clear(&self) {
        let accounts = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .values()
            .map(Arc::clone)
            .collect::<Vec<_>>();
        for pool in accounts {
            let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
            pool.authenticated.store(false, Ordering::SeqCst);
            pool.invalidated
                .send_modify(|generation| *generation = generation.wrapping_add(1));
            pool.semaphore.close();
            idle.clear();
            pool.changed.notify_waiters();
        }
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .clear();
    }

    /// Take an idle session or an immediately available connection slot.
    pub fn try_checkout(&self, account: AccountId, limit: u16) -> Result<Option<SessionLease>> {
        let pool = self.account(account, limit)?;
        if let Some(lease) = Self::take_idle(&pool) {
            return Ok(Some(lease));
        }
        let Ok(permit) = Arc::clone(&pool.semaphore).try_acquire_owned() else {
            return Ok(None);
        };
        let receiver = pool.invalidated.subscribe();
        let generation = *receiver.borrow();
        Ok(Some(SessionLease {
            pool,
            permit: Some(permit),
            generation,
            invalidated: receiver,
            session: None,
        }))
    }

    /// Try to check out a connection while leaving `reserve` permits available
    /// for interactive work. Returns `None` when only reserved capacity is free.
    pub fn try_checkout_background(
        &self,
        account: AccountId,
        limit: u16,
        reserve: u16,
    ) -> Result<Option<SessionLease>> {
        let pool = self.account(account, limit)?;
        let reserve = reserve.min(limit.saturating_sub(1));
        if let Some(lease) = Self::take_idle(&pool) {
            return Ok(Some(lease));
        }
        if pool.semaphore.available_permits() <= usize::from(reserve) {
            return Ok(None);
        }
        let Ok(permit) = Arc::clone(&pool.semaphore).try_acquire_owned() else {
            return Ok(None);
        };
        let receiver = pool.invalidated.subscribe();
        let generation = *receiver.borrow();
        Ok(Some(SessionLease {
            pool,
            permit: Some(permit),
            generation,
            invalidated: receiver,
            session: None,
        }))
    }

    /// Reserve a connection slot for an auxiliary connection without taking an
    /// idle session. The slot stays counted until the returned guard is dropped.
    pub fn try_reserve(&self, account: AccountId, limit: u16) -> Result<Option<ConnectionSlot>> {
        let pool = self.account(account, limit)?;
        let Ok(permit) = Arc::clone(&pool.semaphore).try_acquire_owned() else {
            return Ok(None);
        };
        Ok(Some(ConnectionSlot { _permit: permit }))
    }

    /// Adopt a session that just authenticated successfully.
    ///
    /// Older sessions for this account are superseded. If another lease still
    /// holds the last slot, adoption waits until it observes cancellation.
    pub async fn adopt_authenticated(
        &self,
        account: AccountId,
        limit: u16,
        endpoint: &AccountEndpointConfig,
        session: ImapUpstream,
    ) -> Result<()> {
        let pool = self.account(account, limit)?;
        {
            let mut current = pool
                .endpoint
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if current.as_ref().is_some_and(|current| current != endpoint) {
                return Err(Error::Unavailable(
                    "upstream account configuration changed during login".into(),
                ));
            }
            *current = Some(endpoint.clone());
        }
        {
            let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
            pool.authenticated.store(false, Ordering::SeqCst);
            pool.invalidated
                .send_modify(|generation| *generation = generation.wrapping_add(1));
            idle.clear();
            pool.changed.notify_waiters();
        }
        let permit =
            tokio::time::timeout(ADOPT_TIMEOUT, Arc::clone(&pool.semaphore).acquire_owned())
                .await
                .map_err(|_| {
                    Error::Unavailable("timed out waiting for the account connection slot".into())
                })?
                .map_err(|_| Error::Unavailable("upstream connection pool closed".into()))?;
        let receiver = pool.invalidated.subscribe();
        let generation = *receiver.borrow();
        let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
        if *pool.invalidated.borrow() != generation {
            return Err(Error::Unavailable(
                "upstream session was invalidated".into(),
            ));
        }
        idle.push(IdleSession {
            session,
            permit,
            generation,
        });
        pool.authenticated.store(true, Ordering::SeqCst);
        pool.changed.notify_one();
        Ok(())
    }

    /// Whether an account still holds an authenticated session that can be
    /// reused by a later job.
    pub fn has_authenticated_session(&self, auth_reference: &str) -> bool {
        let pools = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .values()
            .map(Arc::clone)
            .collect::<Vec<_>>();
        pools.into_iter().any(|pool| {
            if !pool.authenticated.load(Ordering::SeqCst) {
                return false;
            }
            let matches = pool
                .endpoint
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .is_some_and(|endpoint| endpoint.auth_reference == auth_reference);
            matches && pool.capacity > pool.semaphore.available_permits()
        })
    }

    fn take_idle(pool: &Arc<AccountPool>) -> Option<SessionLease> {
        let idle = pool
            .idle
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop()?;
        pool.authenticated.store(true, Ordering::SeqCst);
        let receiver = pool.invalidated.subscribe();
        Some(SessionLease {
            pool: Arc::clone(pool),
            permit: Some(idle.permit),
            generation: idle.generation,
            invalidated: receiver,
            session: Some(idle.session),
        })
    }

    /// Invalidate idle connections and signal active leases to stop.
    pub fn invalidate(&self, account: AccountId) {
        let pool = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .get(&account)
            .cloned();
        if let Some(pool) = pool {
            let mut idle = pool.idle.lock().unwrap_or_else(|error| error.into_inner());
            pool.authenticated.store(false, Ordering::SeqCst);
            pool.invalidated
                .send_modify(|generation| *generation = generation.wrapping_add(1));
            idle.clear();
            pool.changed.notify_waiters();
        }
    }

    pub fn has_session(&self, account: AccountId) -> bool {
        let pool = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .accounts
            .get(&account)
            .cloned();
        pool.is_some_and(|pool| {
            !pool
                .idle
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_empty()
        })
    }
}

impl SessionLease {
    /// A future that resolves when this account's sessions are invalidated.
    pub async fn cancelled(&mut self) {
        if *self.invalidated.borrow() != self.generation {
            return;
        }
        let _ = self.invalidated.changed().await;
    }

    /// Observe invalidation while the leased session is mutably borrowed.
    pub fn cancellation(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut receiver = self.invalidated.clone();
        let generation = self.generation;
        async move {
            if *receiver.borrow() != generation {
                return;
            }
            let _ = receiver.changed().await;
        }
    }

    /// Return only a known-good protocol stream to the pool.
    pub fn checkin(mut self) {
        let Some(session) = self.session.take() else {
            return;
        };
        let Some(permit) = self.permit.take() else {
            return;
        };
        let mut idle = self
            .pool
            .idle
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *self.pool.invalidated.borrow() == self.generation {
            idle.push(IdleSession {
                session,
                permit,
                generation: self.generation,
            });
            self.pool.authenticated.store(true, Ordering::SeqCst);
            self.pool.changed.notify_one();
        }
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if self.session.take().is_some() {
            drop(self.permit.take());
            if self.pool.semaphore.available_permits() >= self.pool.capacity {
                self.pool.authenticated.store(false, Ordering::SeqCst);
            }
        }
        self.pool.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::mailbox::TlsMode;
    use crate::upstream::credentials::StaticCredentialProvider;
    use crate::upstream::test_server::{spawn_tls, TestServerOptions};
    use crate::upstream::{TlsConnectorFactory, UpstreamConnectionConfig};

    #[tokio::test]
    async fn adopted_session_marks_the_reference_authenticated_until_endpoint_changes() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let reference = crate::mailbox::AuthReference::new("adopt-test").unwrap();
        let config = UpstreamConnectionConfig {
            host: "localhost".into(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".into()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        };
        let endpoint = AccountEndpointConfig {
            host: "localhost".into(),
            port: server.addr.port(),
            username: "user@example.com".into(),
            auth_reference: "adopt-test".into(),
            tls_server_name: Some("localhost".into()),
        };
        let pool = SessionPool::new();
        let account = AccountId::new(7);
        pool.ensure_endpoint(account, 1, &endpoint).unwrap();
        let session =
            ImapUpstream::connect(&config, "user@example.com", &reference, &credentials, &tls)
                .await
                .unwrap();
        pool.adopt_authenticated(account, 1, &endpoint, session)
            .await
            .unwrap();
        assert!(pool.has_authenticated_session("adopt-test"));
        let lease = pool.checkout(account, 1).await.unwrap();
        assert!(lease.session.is_some());
        lease.checkin();
        assert!(pool.has_authenticated_session("adopt-test"));

        let changed = AccountEndpointConfig {
            username: "other@example.com".into(),
            ..endpoint
        };
        pool.ensure_endpoint(account, 1, &changed).unwrap();
        assert!(!pool.has_authenticated_session("adopt-test"));
    }

    #[tokio::test]
    async fn reserved_slots_count_against_the_connection_limit() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let slot = pool.try_reserve(account, 1).unwrap().unwrap();
        assert!(pool.try_reserve(account, 1).unwrap().is_none());
        assert!(pool.try_checkout(account, 1).unwrap().is_none());
        drop(slot);
        assert!(pool.try_reserve(account, 1).unwrap().is_some());
    }

    #[tokio::test]
    async fn background_checkout_reuses_the_slot_above_the_reserve() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let background = pool.checkout_background(account, 2, 1).await.unwrap();
        let interactive =
            tokio::time::timeout(Duration::from_millis(200), pool.checkout(account, 2))
                .await
                .expect("interactive checkout must use the reserved slot")
                .unwrap();
        assert!(pool.try_checkout(account, 2).unwrap().is_none());
        drop(interactive);
        drop(background);
        assert!(pool.try_checkout(account, 2).unwrap().is_some());
    }

    #[tokio::test]
    async fn try_background_checkout_leaves_the_reserve_free() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let background = pool
            .try_checkout_background(account, 2, 1)
            .unwrap()
            .unwrap();
        assert!(
            pool.try_checkout_background(account, 2, 1)
                .unwrap()
                .is_none(),
            "the reserved slot must stay available for interactive work"
        );
        let reserved = pool.try_checkout_background(account, 2, 0).unwrap();
        assert!(reserved.is_some());
        drop(reserved);
        drop(background);

        let only = pool.try_checkout_background(account, 1, 1).unwrap();
        assert!(
            only.is_some(),
            "a one-connection account must still run background work"
        );
    }

    #[tokio::test]
    async fn background_checkout_waits_when_only_the_reserve_is_free() {
        let pool = Arc::new(SessionPool::new());
        let account = AccountId::new(1);
        let first = pool.checkout_background(account, 2, 1).await.unwrap();
        let waiter = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.checkout_background(account, 2, 1).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        assert!(pool.try_checkout(account, 2).unwrap().is_some());
        drop(first);
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("background checkout resumes after a slot is released")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn interactive_waiter_is_visible_to_background_work() {
        let pool = Arc::new(SessionPool::new());
        let account = AccountId::new(1);
        let background = pool.checkout_background(account, 1, 0).await.unwrap();
        let waiter = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.checkout(account, 1).await })
        };
        tokio::time::timeout(
            Duration::from_secs(1),
            pool.wait_for_interactive(account, 1),
        )
        .await
        .expect("background work observes the interactive waiter")
        .unwrap();
        drop(background);
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("interactive checkout proceeds after the background session is released")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn idle_sessions_are_reused_and_count_against_limit() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let config = UpstreamConnectionConfig {
            host: "localhost".into(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".into()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        };
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let reference = crate::mailbox::AuthReference::new("pool-test").unwrap();
        let pool = Arc::new(SessionPool::new());
        let account = AccountId::new(1);
        let mut first = pool.checkout(account, 1).await.unwrap();
        first.session = Some(
            ImapUpstream::connect(&config, "user@example.com", &reference, &credentials, &tls)
                .await
                .unwrap(),
        );
        assert!(pool.try_checkout(account, 1).unwrap().is_none());
        let waiting = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.checkout(account, 1).await.unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!waiting.is_finished());
        first.checkin();
        let mut reused = tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        assert!(reused
            .session
            .as_mut()
            .unwrap()
            .capabilities()
            .await
            .is_ok());
        pool.invalidate(account);
        tokio::time::timeout(Duration::from_secs(1), reused.cancelled())
            .await
            .unwrap();
        reused.checkin();
        assert!(!pool.has_session(account));
        assert!(pool
            .try_checkout(account, 1)
            .unwrap()
            .unwrap()
            .session
            .is_none());
    }

    #[tokio::test]
    async fn invalidation_interrupts_an_active_borrowed_session() {
        let server = spawn_tls(TestServerOptions::default()).await;
        let config = UpstreamConnectionConfig {
            host: "localhost".into(),
            port: server.addr.port(),
            security: TlsMode::Implicit,
            tls_server_name: Some("localhost".into()),
            allow_plaintext: false,
            connection_timeout: Duration::from_secs(5),
        };
        let tls =
            TlsConnectorFactory::with_extra_roots(None, vec![server.certificate.clone()]).unwrap();
        let credentials = StaticCredentialProvider::new("secret");
        let reference = crate::mailbox::AuthReference::new("pool-cancel").unwrap();
        let pool = Arc::new(SessionPool::new());
        let account = AccountId::new(1);
        let mut lease = pool.checkout(account, 1).await.unwrap();
        lease.session = Some(
            ImapUpstream::connect(&config, "user@example.com", &reference, &credentials, &tls)
                .await
                .unwrap(),
        );
        let cancellation = lease.cancellation();
        let invalidator = Arc::clone(&pool);
        let operation = async {
            let source = lease.session.as_mut().unwrap();
            source.capabilities().await.unwrap();
            std::future::pending::<()>().await;
        };
        let invalidation = async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            invalidator.invalidate(account);
        };
        tokio::spawn(invalidation);
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! {
                _ = cancellation => {},
                _ = operation => panic!("operation unexpectedly finished"),
            }
        })
        .await
        .unwrap();
        lease.checkin();
        assert!(!pool.has_session(account));
    }

    #[tokio::test]
    async fn cancellation_detects_invalidation_before_polling() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let lease = pool.checkout(account, 1).await.unwrap();
        let cancellation = lease.cancellation();
        pool.invalidate(account);
        tokio::time::timeout(Duration::from_secs(1), cancellation)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn limit_change_waits_for_old_leases_to_close() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let mut first = pool.checkout(account, 2).await.unwrap();
        let second = pool.checkout(account, 2).await.unwrap();
        assert!(pool.try_checkout(account, 1).is_err());
        tokio::time::timeout(Duration::from_secs(1), first.cancelled())
            .await
            .unwrap();
        drop(first);
        drop(second);
        let lease = pool.checkout(account, 1).await.unwrap();
        assert!(pool.try_checkout(account, 1).unwrap().is_none());
        drop(lease);
    }

    #[tokio::test]
    async fn dropping_uncertain_lease_releases_connection_slot() {
        let pool = SessionPool::new();
        let account = AccountId::new(1);
        let lease = pool.checkout(account, 1).await.unwrap();
        assert!(pool.try_checkout(account, 1).unwrap().is_none());
        drop(lease);
        assert!(pool.try_checkout(account, 1).unwrap().is_some());
    }
}
