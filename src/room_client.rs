use std::sync::Arc;

use async_trait::async_trait;
use reqwest::{Client, StatusCode, redirect::Policy};
use serde::Deserialize;
use thiserror::Error;
use url::Url;
use uuid::Uuid;

use crate::{
    GatewayConfig,
    config::ClientCredentialsConfig,
    domain::{ClaimRequest, ContextResponse, TaskUpdateRequest, TaskUpdateResponse},
};

const LEASE_TOKEN_HEADER: &str = "x-thought-khoral-lease-token";

pub mod room_skills;

#[cfg(test)]
#[path = "room_client/room_skills_tests.rs"]
mod room_skills_tests;

#[async_trait]
trait ServiceTokenProvider: Send + Sync {
    /// Obtains only a workload/client-credentials token. This API has no
    /// browser-token input by design.
    async fn service_access_token(&self) -> Result<String, RoomClientError>;
}

struct ClientCredentialsTokenProvider {
    client: Client,
    credentials: ClientCredentialsConfig,
}

impl ClientCredentialsTokenProvider {
    fn new(credentials: ClientCredentialsConfig) -> Result<Self, RoomClientError> {
        Ok(Self {
            client: secure_http_client()?,
            credentials,
        })
    }
}

#[async_trait]
impl ServiceTokenProvider for ClientCredentialsTokenProvider {
    async fn service_access_token(&self) -> Result<String, RoomClientError> {
        let response = self
            .client
            .post(self.credentials.token_url().clone())
            .basic_auth(
                self.credentials.client_id(),
                Some(self.credentials.client_secret()),
            )
            .form(&[("grant_type", "client_credentials")])
            .send()
            .await?
            .error_for_status()?;
        let token = response.json::<TokenResponse>().await?.access_token;
        if token.is_empty() {
            return Err(RoomClientError::EmptyServiceToken);
        }
        Ok(token)
    }
}

#[cfg(test)]
struct StaticServiceTokenProvider {
    token: String,
}

#[cfg(test)]
impl StaticServiceTokenProvider {
    fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }
}

#[cfg(test)]
#[async_trait]
impl ServiceTokenProvider for StaticServiceTokenProvider {
    async fn service_access_token(&self) -> Result<String, RoomClientError> {
        if self.token.is_empty() {
            return Err(RoomClientError::EmptyServiceToken);
        }
        Ok(self.token.clone())
    }
}

pub struct RoomGatewayClient {
    origin: Url,
    client: Client,
    token_provider: Arc<dyn ServiceTokenProvider>,
}

impl RoomGatewayClient {
    pub fn from_config(config: &GatewayConfig) -> Result<Self, RoomClientError> {
        Self::with_credentials(
            config.room_gateway_origin().clone(),
            config.client_credentials().clone(),
        )
    }

    pub(crate) fn with_credentials(
        origin: crate::config::RoomGatewayOrigin,
        credentials: ClientCredentialsConfig,
    ) -> Result<Self, RoomClientError> {
        Ok(Self {
            origin: origin.as_url().clone(),
            client: secure_http_client()?,
            token_provider: Arc::new(ClientCredentialsTokenProvider::new(credentials)?),
        })
    }

    pub(crate) async fn text_turn_request(
        &self,
        method: reqwest::Method,
        path: &str,
        lease: Option<Uuid>,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response, RoomClientError> {
        let mut request = self
            .authorized(self.client.request(
                method,
                self.endpoint(&format!("internal/room-text-turns/v1/{path}"))?,
            ))
            .await?;
        if let Some(lease) = lease {
            request = request.header(LEASE_TOKEN_HEADER, lease.to_string());
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        Ok(request.send().await?)
    }

    #[cfg(test)]
    pub(crate) fn with_fixture_token(origin: Url, token: &str) -> Self {
        Self::for_test(origin, Arc::new(StaticServiceTokenProvider::new(token)))
    }

    /// Loopback DNS injection for protocol fixtures; endpoint authorities remain pinned.
    pub fn from_config_with_loopback_dns(
        config: &GatewayConfig,
        ip: std::net::IpAddr,
    ) -> Result<Self, RoomClientError> {
        if !ip.is_loopback() {
            return Err(RoomClientError::InvalidConfiguredOrigin);
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .resolve("thought-khoral-room-gateway", (ip, 8080).into())
            .resolve("thought-khoral-keycloak", (ip, 8080).into())
            .build()?;
        Ok(Self {
            origin: config.room_gateway_origin().as_url().clone(),
            client: client.clone(),
            token_provider: Arc::new(ClientCredentialsTokenProvider {
                client,
                credentials: config.client_credentials().clone(),
            }),
        })
    }
    pub async fn conversation_request(
        &self,
        method: reqwest::Method,
        path: &str,
        lease: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, RoomClientError> {
        let mut request = self
            .authorized(self.client.request(
                method,
                self.endpoint(&format!("internal/agent-conversations/v1/{path}"))?,
            ))
            .await?;
        if let Some(lease) = lease {
            request = request.header(LEASE_TOKEN_HEADER, lease);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let mut response = request.send().await?.error_for_status()?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > 2_097_152 {
                return Err(RoomClientError::InvalidConversationResponse);
            }
            bytes.extend_from_slice(&chunk);
        }
        crate::conversation_validation::parse_json(&bytes)
            .map(Some)
            .map_err(|_| RoomClientError::InvalidConversationResponse)
    }
    #[cfg(test)]
    fn for_test(origin: Url, token_provider: Arc<dyn ServiceTokenProvider>) -> Self {
        Self {
            origin,
            client: secure_http_client().expect("safe HTTP client construction"),
            token_provider,
        }
    }

    pub async fn claim(
        &self,
        request: ClaimRequest,
    ) -> Result<Option<ContextResponse>, RoomClientError> {
        let response = self
            .authorized(
                self.client
                    .post(self.endpoint("internal/v1/agent-tasks/claim")?),
            )
            .await?
            .json(&request)
            .send()
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        Ok(Some(response.error_for_status()?.json().await?))
    }

    pub async fn fetch_context(
        &self,
        task_id: Uuid,
        lease_token: Uuid,
    ) -> Result<ContextResponse, RoomClientError> {
        let response = self
            .authorized(
                self.client
                    .get(self.endpoint(&format!("internal/v1/agent-tasks/{task_id}/context"))?)
                    .header(LEASE_TOKEN_HEADER, lease_token.to_string()),
            )
            .await?
            .send()
            .await?
            .error_for_status()?;
        Ok(response.json().await?)
    }

    pub async fn submit_update(
        &self,
        task_id: Uuid,
        lease_token: Uuid,
        request: TaskUpdateRequest,
    ) -> Result<TaskUpdateResponse, RoomClientError> {
        let response = self
            .authorized(
                self.client
                    .post(self.endpoint(&format!("internal/v1/agent-tasks/{task_id}/updates"))?)
                    .header(LEASE_TOKEN_HEADER, lease_token.to_string()),
            )
            .await?
            .json(&request)
            .send()
            .await?
            .error_for_status()?;
        Ok(response.json().await?)
    }

    async fn authorized(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, RoomClientError> {
        let token = self.token_provider.service_access_token().await?;
        Ok(request.bearer_auth(token))
    }

    fn endpoint(&self, relative_path: &str) -> Result<Url, RoomClientError> {
        self.origin
            .join(relative_path)
            .map_err(|_| RoomClientError::InvalidConfiguredOrigin)
    }
}

pub(crate) fn secure_http_client() -> Result<Client, RoomClientError> {
    Client::builder()
        // Workload secrets must not be sent to a host configured through the
        // ambient HTTP(S)_PROXY environment.
        .no_proxy()
        // A redirect could move a workload bearer token to another origin.
        .redirect(Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(RoomClientError::from)
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Debug, Error)]
pub enum RoomClientError {
    #[error("configured room-gateway origin cannot form an internal endpoint")]
    InvalidConfiguredOrigin,
    #[error("invalid or oversized conversation response")]
    InvalidConversationResponse,
    #[error("invalid or oversized room skill response")]
    InvalidRoomSkillResponse,
    #[error("invalid room skill completion")]
    InvalidRoomSkillCompletion,
    #[error("room skill lease belongs to a different gateway")]
    WrongRoomSkillIssuer,
    #[error("Keycloak returned an empty service access token")]
    EmptyServiceToken,
    #[error("HTTP client request failed")]
    Http(#[from] reqwest::Error),
}

impl RoomClientError {
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Http(error) => {
                !error.is_decode()
                    && error.status().is_none_or(|status| {
                        status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
                    })
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::Mutex,
    };

    use super::*;
    use crate::ClaimRequest;

    #[tokio::test]
    async fn room_client_never_forwards_a_user_access_token() {
        let server = recording_mock_room_gateway().await;
        RoomGatewayClient::for_test(server.url(), service_token_provider())
            .claim(ClaimRequest {
                lease_owner: Uuid::new_v4(),
            })
            .await
            .unwrap();

        assert_eq!(
            server.last_authorization().await,
            Some("Bearer service-token".into())
        );
    }

    #[tokio::test]
    async fn malformed_successful_claim_response_is_not_retryable() {
        let server = mock_room_gateway_with_response(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1\r\nconnection: close\r\n\r\n{",
        )
        .await;
        let error = RoomGatewayClient::for_test(server.url(), service_token_provider())
            .claim(ClaimRequest {
                lease_owner: Uuid::new_v4(),
            })
            .await
            .unwrap_err();

        assert!(!error.is_retryable());
    }

    fn service_token_provider() -> Arc<StaticServiceTokenProvider> {
        Arc::new(StaticServiceTokenProvider::new("service-token"))
    }

    struct RecordingMockRoomGateway {
        url: Url,
        authorization: Arc<Mutex<Option<String>>>,
    }

    impl RecordingMockRoomGateway {
        fn url(&self) -> Url {
            self.url.clone()
        }

        async fn last_authorization(&self) -> Option<String> {
            self.authorization.lock().await.clone()
        }
    }

    async fn recording_mock_room_gateway() -> RecordingMockRoomGateway {
        mock_room_gateway_with_response(
            b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
        .await
    }

    async fn mock_room_gateway_with_response(response: &'static [u8]) -> RecordingMockRoomGateway {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let authorization = Arc::new(Mutex::new(None));
        let recorded_authorization = Arc::clone(&authorization);

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0_u8; 4_096];
            let read = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..read]);
            let value = request
                .lines()
                .find_map(|line| line.strip_prefix("authorization: "))
                .map(str::to_owned);
            *recorded_authorization.lock().await = value;
            socket.write_all(response).await.unwrap();
        });

        RecordingMockRoomGateway {
            url: Url::parse(&format!("http://{address}")).unwrap(),
            authorization,
        }
    }
}
