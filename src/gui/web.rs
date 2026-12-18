//! Loopback web GUI.

use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::cli::GuiArgs;

use super::operator::{
    AddAccountRequest, AddUserRequest, GrantRequest, InitVaultRequest, Operator, PassphraseRequest,
    PasswdRequest, RemoveUserRequest, RevokeRequest, RevokeUserRequest, StartAuthRequest,
};
use super::GuiPage;

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_CSS: &str = include_str!("assets/app.css");
const APP_JS: &str = include_str!("assets/app.js");
const SESSION_COOKIE: &str = "gui_session";

#[derive(Clone)]
struct WebState {
    token: Arc<String>,
    operator: Operator,
}

/// Start the web GUI and serve until the process is stopped.
pub async fn run(page: GuiPage, args: &GuiArgs) -> Result<()> {
    let operator = Operator::new(args)?;
    let token = Arc::new(random_token());
    let state = WebState {
        token: Arc::clone(&token),
        operator,
    };
    let app = router(state);
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("bind web GUI to {}", args.listen))?;
    let address = listener.local_addr().context("read web GUI address")?;
    let url = format!("http://{address}/?token={token}&page={}", page.as_str());
    println!("GUI listening on {url}");
    let _ = std::io::stdout().flush();
    axum::serve(listener, app)
        .await
        .context("run web GUI server")
}

fn router(state: WebState) -> Router {
    let api = Router::new()
        .route("/snapshot", get(snapshot))
        .route("/accounts", post(add_account))
        .route(
            "/accounts/{name}",
            get(account_detail).delete(purge_account),
        )
        .route("/accounts/{name}/lifecycle", post(set_lifecycle))
        .route("/accounts/{name}/cached-only", post(set_cached_only))
        .route("/auth/status", get(auth_status))
        .route("/auth/accounts", get(auth_accounts))
        .route("/auth/init", post(init_vault))
        .route("/auth/start", post(start_auth))
        .route("/auth/revoke", post(revoke))
        .route("/auth/unlock", post(unlock))
        .route("/auth/lock", post(lock))
        .route("/auth/verify", post(verify))
        .route("/auth/users", get(list_users).post(add_user))
        .route("/auth/users/{name}/remove", post(remove_user))
        .route("/auth/users/{name}/grant", post(grant))
        .route("/auth/users/{name}/revoke", post(revoke_user))
        .route("/auth/users/{name}/passwd", post(passwd))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_session,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024));

    Router::new()
        .route("/", get(root))
        .route("/assets/app.css", get(css))
        .route("/assets/app.js", get(js))
        .nest("/api", api)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

#[derive(Deserialize)]
struct RootQuery {
    token: Option<String>,
    page: Option<String>,
}

async fn root(
    State(state): State<WebState>,
    headers: axum::http::HeaderMap,
    Query(query): Query<RootQuery>,
) -> Response {
    let token = query.token.unwrap_or_default();
    if !token_matches(&token, &state.token) && !session_cookie_matches(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let page = match query.page.as_deref() {
        Some("auth") => "auth",
        _ => "accounts",
    };
    let html = INDEX_HTML.replace("__INITIAL_PAGE__", page);
    let mut response = Html(html).into_response();
    if let Ok(cookie) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
        state.token
    )) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

async fn css() -> Response {
    asset(APP_CSS, "text/css; charset=utf-8")
}

async fn js() -> Response {
    asset(APP_JS, "application/javascript; charset=utf-8")
}

fn asset(body: &'static str, content_type: &'static str) -> Response {
    let mut response = body.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

async fn require_session(State(state): State<WebState>, request: Request, next: Next) -> Response {
    if request
        .headers()
        .get("x-gui-request")
        .and_then(|value| value.to_str().ok())
        != Some("1")
    {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    if !session_cookie_matches(&state, request.headers()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    next.run(request).await
}

fn session_cookie_matches(state: &WebState, headers: &axum::http::HeaderMap) -> bool {
    let Some(cookie) = headers.get(header::COOKIE) else {
        return false;
    };
    let Ok(cookie) = cookie.to_str() else {
        return false;
    };
    cookie.split(';').any(|part| {
        part.trim()
            .strip_prefix(SESSION_COOKIE)
            .and_then(|value| value.strip_prefix('='))
            .is_some_and(|value| token_matches(value, &state.token))
    })
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        headers.insert(HeaderName::from_static(name), HeaderValue::from_static(value));
    }
    response
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn token_matches(candidate: &str, expected: &str) -> bool {
    if candidate.len() != expected.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in candidate.bytes().zip(expected.bytes()) {
        difference |= left ^ right;
    }
    difference == 0
}

type ApiResult = std::result::Result<Json<Value>, ApiError>;

struct ApiError(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": self.0})),
        )
            .into_response()
    }
}

async fn blocking<T, F>(operation: F) -> std::result::Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| ApiError(format!("operator task failed: {error}")))?
        .map_err(|error| ApiError(error.to_string()))
}

fn ok(data: Value) -> ApiResult {
    Ok(Json(json!({"ok": true, "data": data})))
}

async fn snapshot(State(state): State<WebState>) -> ApiResult {
    let operator = state.operator.clone();
    ok(json!(blocking(move || operator.snapshot()).await?))
}

async fn account_detail(State(state): State<WebState>, Path(name): Path<String>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.account(&name)).await?)
}

async fn add_account(
    State(state): State<WebState>,
    Json(request): Json<AddAccountRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.add_account(request)).await?)
}

#[derive(Deserialize)]
struct LifecycleRequest {
    action: String,
}

async fn set_lifecycle(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<LifecycleRequest>,
) -> ApiResult {
    if !matches!(request.action.as_str(), "enable" | "disable" | "remove") {
        return Err(ApiError("invalid lifecycle action".to_string()));
    }
    let operator = state.operator.clone();
    let action = request.action;
    ok(blocking(move || operator.set_lifecycle(&name, &action)).await?)
}

#[derive(Deserialize)]
struct CachedOnlyRequest {
    enabled: bool,
}

async fn set_cached_only(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<CachedOnlyRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.set_cached_only(&name, request.enabled)).await?)
}

async fn purge_account(State(state): State<WebState>, Path(name): Path<String>) -> ApiResult {
    let operator = state.operator.clone();
    ok(json!(
        blocking(move || operator.purge_account(&name)).await?
    ))
}

async fn auth_status(State(state): State<WebState>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.vault_status()).await?)
}

async fn auth_accounts(State(state): State<WebState>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.auth_accounts()).await?)
}

async fn list_users(State(state): State<WebState>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.users()).await?)
}

async fn init_vault(
    State(state): State<WebState>,
    Json(request): Json<InitVaultRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.init_vault(request)).await?)
}

async fn start_auth(
    State(state): State<WebState>,
    Json(request): Json<StartAuthRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.start_auth(request)).await?)
}

async fn revoke(State(state): State<WebState>, Json(request): Json<RevokeRequest>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.revoke(request)).await?)
}

async fn unlock(
    State(state): State<WebState>,
    Json(request): Json<PassphraseRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.unlock(request)).await?)
}

async fn lock(State(state): State<WebState>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.lock()).await?)
}

async fn verify(
    State(state): State<WebState>,
    Json(request): Json<PassphraseRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.verify(request)).await?)
}

async fn add_user(State(state): State<WebState>, Json(request): Json<AddUserRequest>) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.add_user(request)).await?)
}

async fn remove_user(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<RemoveUserRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.remove_user(&name, request)).await?)
}

async fn grant(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<GrantRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.grant(&name, request)).await?)
}

async fn revoke_user(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<RevokeUserRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.revoke_user(&name, request)).await?)
}

async fn passwd(
    State(state): State<WebState>,
    Path(name): Path<String>,
    Json(request): Json<PasswdRequest>,
) -> ApiResult {
    let operator = state.operator.clone();
    ok(blocking(move || operator.passwd(&name, request)).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison_rejects_prefix_and_different_lengths() {
        assert!(token_matches("abcdef", "abcdef"));
        assert!(!token_matches("abcde", "abcdef"));
        assert!(!token_matches("abcdef", "abcde"));
        assert!(!token_matches("abcdeg", "abcdef"));
    }

    #[test]
    fn generated_tokens_are_hex_and_unique() {
        let first = random_token();
        let second = random_token();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
