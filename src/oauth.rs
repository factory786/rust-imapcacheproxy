//! Provider-neutral OAuth 2.0 device authorization flow.
//!
//! Operators supply the authorization and token endpoints. Only the encrypted
//! refresh token is returned; access tokens are never persisted.

use std::time::{Duration, Instant};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use crate::error::{Error, Result};

const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const MAX_DEVICE_EXPIRY: Duration = Duration::from_secs(15 * 60);
const MAX_POLL_INTERVAL: Duration = Duration::from_secs(60);
const MAX_ACCESS_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// Endpoints and client identity for one OAuth device flow.
#[derive(Debug, Clone)]
pub struct DeviceFlowConfig {
    pub device_authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeviceAuthorization {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    expires_in: u64,
    #[serde(default = "default_interval")]
    interval: u64,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

/// One access token obtained from a refresh token.
pub struct AccessToken {
    pub token: SecretString,
    pub expires_in: Duration,
    pub refresh_token: Option<SecretString>,
}

fn default_interval() -> u64 {
    5
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|error| Error::Network(format!("create OAuth HTTP client: {error}")))
}

fn validate_endpoint(endpoint: &str, label: &str) -> Result<()> {
    let url = reqwest::Url::parse(endpoint)
        .map_err(|error| Error::Config(format!("invalid {label}: {error}")))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    if url.scheme() != "https" && !local {
        return Err(Error::Config(format!(
            "{label} must use HTTPS unless it targets localhost"
        )));
    }
    Ok(())
}

/// Run the device flow and return the refresh token.
pub async fn run_device_flow(config: DeviceFlowConfig) -> Result<SecretString> {
    validate_endpoint(
        &config.device_authorization_endpoint,
        "OAuth device endpoint",
    )?;
    validate_endpoint(&config.token_endpoint, "OAuth token endpoint")?;
    let client = http_client()?;
    let mut request = vec![("client_id", config.client_id.as_str())];
    if let Some(scope) = config.scope.as_deref() {
        request.push(("scope", scope));
    }
    let response = client
        .post(&config.device_authorization_endpoint)
        .form(&request)
        .send()
        .await
        .map_err(|error| Error::Network(format!("start OAuth device flow: {error}")))?;
    if !response.status().is_success() {
        return Err(Error::Authentication(format!(
            "OAuth device authorization failed with status {}",
            response.status()
        )));
    }
    let authorization: DeviceAuthorization = response
        .json()
        .await
        .map_err(|error| Error::Protocol(format!("invalid OAuth device response: {error}")))?;

    let verification = authorization
        .verification_uri_complete
        .as_deref()
        .unwrap_or(&authorization.verification_uri);
    println!(
        "Open {verification} and enter code {}",
        authorization.user_code
    );

    let lifetime = Duration::from_secs(authorization.expires_in.max(1)).min(MAX_DEVICE_EXPIRY);
    let deadline = Instant::now() + lifetime;
    let mut interval = Duration::from_secs(authorization.interval.max(1)).min(MAX_POLL_INTERVAL);
    loop {
        tokio::time::sleep(interval).await;
        if Instant::now() >= deadline {
            return Err(Error::Authentication(
                "OAuth device authorization expired".to_string(),
            ));
        }
        let response = client
            .post(&config.token_endpoint)
            .form(&[
                ("client_id", config.client_id.as_str()),
                ("grant_type", DEVICE_CODE_GRANT),
                ("device_code", authorization.device_code.as_str()),
            ])
            .send()
            .await
            .map_err(|error| Error::Network(format!("poll OAuth token endpoint: {error}")))?;
        let status = response.status();
        let token: TokenResponse = response
            .json()
            .await
            .map_err(|error| Error::Protocol(format!("invalid OAuth token response: {error}")))?;
        if status.is_success() {
            return match token.refresh_token {
                Some(refresh_token) => Ok(SecretString::from(refresh_token)),
                None => Err(Error::Authentication(
                    "OAuth provider did not return a refresh token".to_string(),
                )),
            };
        }
        match token.error.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => {
                interval = (interval + Duration::from_secs(5)).min(MAX_POLL_INTERVAL)
            }
            Some("access_denied") => {
                return Err(Error::Authentication(
                    "OAuth device authorization was denied".to_string(),
                ))
            }
            Some("expired_token") => {
                return Err(Error::Authentication(
                    "OAuth device authorization expired".to_string(),
                ))
            }
            Some(other) => {
                return Err(Error::Authentication(format!(
                    "OAuth device flow failed: {other}"
                )))
            }
            None => {
                return Err(Error::Authentication(format!(
                    "OAuth token endpoint returned status {status}"
                )))
            }
        }
    }
}

/// Exchange a refresh token for a short-lived access token.
pub async fn refresh_access_token(
    token_endpoint: &str,
    client_id: &str,
    refresh_token: &SecretString,
    scope: Option<&str>,
) -> Result<AccessToken> {
    validate_endpoint(token_endpoint, "OAuth token endpoint")?;
    let mut request = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.expose_secret()),
        ("client_id", client_id),
    ];
    if let Some(scope) = scope {
        request.push(("scope", scope));
    }
    let response = http_client()?
        .post(token_endpoint)
        .form(&request)
        .send()
        .await
        .map_err(|error| Error::Network(format!("refresh OAuth access token: {error}")))?;
    let status = response.status();
    let token: TokenResponse = response
        .json()
        .await
        .map_err(|error| Error::Protocol(format!("invalid OAuth refresh response: {error}")))?;
    if !status.is_success() {
        return Err(Error::Authentication(match token.error.as_deref() {
            Some("invalid_grant") => "OAuth refresh token was rejected".to_string(),
            Some(error) => format!("OAuth refresh failed: {error}"),
            None => format!("OAuth token endpoint returned status {status}"),
        }));
    }
    let access_token = token.access_token.ok_or_else(|| {
        Error::Protocol("OAuth refresh response did not include an access token".to_string())
    })?;
    Ok(AccessToken {
        token: SecretString::from(access_token),
        expires_in: Duration::from_secs(token.expires_in.unwrap_or(3600))
            .min(MAX_ACCESS_TOKEN_LIFETIME),
        refresh_token: token.refresh_token.map(SecretString::from),
    })
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn serve_once(listener: &TcpListener, body: &str) {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![0u8; 4096];
        let _ = stream.read(&mut request).await.unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    #[test]
    fn rejects_plaintext_non_local_endpoints() {
        assert!(validate_endpoint("https://example.test/device", "endpoint").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:8080/token", "endpoint").is_ok());
        assert!(validate_endpoint("http://example.test/token", "endpoint").is_err());
    }

    #[test]
    fn parses_device_authorization_response() {
        let response: DeviceAuthorization = serde_json::from_str(
            r#"{"device_code":"device","user_code":"ABCD","verification_uri":"https://example.test/device","expires_in":600,"interval":5}"#,
        )
        .unwrap();
        assert_eq!(response.user_code, "ABCD");
        assert_eq!(response.interval, 5);
    }

    #[test]
    fn parses_pending_and_refresh_token_responses() {
        let pending: TokenResponse =
            serde_json::from_str(r#"{"error":"authorization_pending"}"#).unwrap();
        assert_eq!(pending.error.as_deref(), Some("authorization_pending"));
        assert!(pending.refresh_token.is_none());
        let token: TokenResponse =
            serde_json::from_str(r#"{"access_token":"access","refresh_token":"refresh"}"#).unwrap();
        assert_eq!(token.refresh_token.as_deref(), Some("refresh"));
    }

    #[tokio::test]
    async fn refresh_exchanges_the_stored_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            serve_once(
                &listener,
                r#"{"access_token":"access","expires_in":120,"refresh_token":"rotated"}"#,
            )
            .await;
        });
        let access = refresh_access_token(
            &format!("http://{address}/token"),
            "client",
            &SecretString::from("refresh"),
            Some("imap"),
        )
        .await
        .unwrap();
        assert_eq!(access.token.expose_secret(), "access");
        assert_eq!(access.expires_in, Duration::from_secs(120));
        assert_eq!(
            access.refresh_token.as_ref().unwrap().expose_secret(),
            "rotated"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn clamps_excessive_access_token_lifetime() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            serve_once(
                &listener,
                r#"{"access_token":"access","expires_in":18446744073709551615}"#,
            )
            .await;
        });
        let access = refresh_access_token(
            &format!("http://{address}/token"),
            "client",
            &SecretString::from("refresh"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(access.expires_in, MAX_ACCESS_TOKEN_LIFETIME);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn device_flow_stores_only_the_refresh_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            serve_once(
                &listener,
                r#"{"device_code":"device","user_code":"ABCD","verification_uri":"https://example.test/device","expires_in":30,"interval":1}"#,
            )
            .await;
            serve_once(
                &listener,
                r#"{"access_token":"access","refresh_token":"refresh"}"#,
            )
            .await;
        });
        let refresh = run_device_flow(DeviceFlowConfig {
            device_authorization_endpoint: format!("http://{address}/device"),
            token_endpoint: format!("http://{address}/token"),
            client_id: "client".to_string(),
            scope: Some("imap".to_string()),
        })
        .await
        .unwrap();
        assert_eq!(refresh.expose_secret(), "refresh");
        server.await.unwrap();
    }
}
