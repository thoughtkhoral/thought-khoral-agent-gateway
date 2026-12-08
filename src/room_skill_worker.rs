use std::{
    io,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    conversation_validation::parse_json,
    mediator_state::CheckpointStore,
    room_client::room_skills::{
        RoomSkillFailure, RoomSkillOutcome, RoomSkillPacket, validate_room_skill_packet,
    },
    room_skill_dispatcher::{WorkerBinding, WorkerReceipt, WorkerUnavailable},
};

const MAX_REQUEST_BYTES: usize = 256 * 1024;
const MAX_RECEIPT_BYTES: usize = 64 * 1024;
const AGENT_ID_HEADER: &str = "x-thought-khoral-worker-id";

pub(crate) struct WorkerHttpClient {
    pub(crate) agent_id: Uuid,
    endpoint: SocketAddr,
    authorization: HeaderValue,
    client: reqwest::Client,
}

impl WorkerHttpClient {
    pub(crate) fn new(
        agent_id: Uuid,
        secret: &str,
        endpoint: SocketAddr,
    ) -> Result<Self, WorkerUnavailable> {
        if agent_id.is_nil() || !endpoint.ip().is_loopback() {
            return Err(WorkerUnavailable);
        }
        Ok(Self {
            agent_id,
            endpoint,
            authorization: authorization(secret).ok_or(WorkerUnavailable)?,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .map_err(|_| WorkerUnavailable)?,
        })
    }

    pub(crate) async fn require_ready(&self, path: &str) -> Result<(), WorkerUnavailable> {
        let response = self
            .client
            .get(self.url(path))
            .header(AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|_| WorkerUnavailable)?;
        if response.status() != StatusCode::NO_CONTENT
            || response
                .headers()
                .get(AGENT_ID_HEADER)
                .and_then(|value| value.to_str().ok())
                != Some(self.agent_id.to_string().as_str())
        {
            return Err(WorkerUnavailable);
        }
        Ok(())
    }

    pub(crate) async fn request(
        &self,
        path: &str,
        binding: &WorkerBinding,
        body: &impl Serialize,
        allow_absent: bool,
    ) -> Result<WorkerReceipt, WorkerUnavailable> {
        if binding.agent_id != self.agent_id {
            return Err(WorkerUnavailable);
        }
        let mut response = self
            .client
            .post(self.url(path))
            .header(AUTHORIZATION, self.authorization.clone())
            .json(body)
            .send()
            .await
            .map_err(|_| WorkerUnavailable)?;
        match response.status() {
            StatusCode::NO_CONTENT if allow_absent => return Ok(WorkerReceipt::Absent),
            StatusCode::OK => {}
            _ => return Err(WorkerUnavailable),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| WorkerUnavailable)? {
            if chunk.len() > MAX_RECEIPT_BYTES - bytes.len() {
                return Err(WorkerUnavailable);
            }
            bytes.extend_from_slice(&chunk);
        }
        decode::<Terminal>(&bytes)
            .map_err(|_| WorkerUnavailable)?
            .into_receipt(binding)
    }

    pub(crate) fn a2a_transport(&self, path: &str) -> a2a_client::jsonrpc::JsonRpcTransport {
        a2a_client::jsonrpc::JsonRpcTransport::new(self.client.clone(), self.url(path))
    }

    pub(crate) fn a2a_parameters(&self) -> Result<a2a_client::ServiceParams, WorkerUnavailable> {
        Ok([
            (
                "authorization".to_owned(),
                vec![
                    self.authorization
                        .to_str()
                        .map_err(|_| WorkerUnavailable)?
                        .to_owned(),
                ],
            ),
            ("A2A-Version".to_owned(), vec![a2a::VERSION.to_owned()]),
        ]
        .into_iter()
        .collect())
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.endpoint)
    }
}

#[derive(Serialize)]
pub(crate) struct Start<'a> {
    pub(crate) binding: &'a WorkerBinding,
    pub(crate) packet: &'a RoomSkillPacket,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRequest {
    pub(crate) binding: WorkerBinding,
    pub(crate) packet: RoomSkillPacket,
}

impl StartRequest {
    pub(crate) fn validate(&self, agent_id: Uuid) -> bool {
        validate_room_skill_packet(&self.packet, agent_id).is_ok()
            && WorkerBinding::from_packet(&self.packet).ok().as_ref() == Some(&self.binding)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Terminal {
    binding: WorkerBinding,
    outcome: RoomSkillOutcome,
}

impl Terminal {
    pub(crate) fn into_receipt(
        self,
        binding: &WorkerBinding,
    ) -> Result<WorkerReceipt, WorkerUnavailable> {
        if self.binding != *binding {
            return Err(WorkerUnavailable);
        }
        Ok(WorkerReceipt::Terminal(self.binding, self.outcome))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Checkpoint {
    Reserved { binding: WorkerBinding },
    Terminal(Terminal),
}

pub(crate) struct WorkerState {
    agent_id: Uuid,
    store: Mutex<CheckpointStore>,
}

impl WorkerState {
    pub(crate) fn open(agent_id: Uuid, directory: &Path) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            agent_id,
            store: Mutex::new(CheckpointStore::open(directory)?),
        }))
    }

    pub(crate) async fn start(
        self: Arc<Self>,
        request: StartRequest,
        execute: impl FnOnce(&RoomSkillPacket) -> RoomSkillOutcome + Send + 'static,
    ) -> Result<Terminal, StatusCode> {
        let StartRequest { binding, packet } = request;
        tokio::task::spawn_blocking(move || {
            let store = self
                .store
                .lock()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if let Some(terminal) = Self::recover(&store, &binding)? {
                return Ok(terminal);
            }
            if packet.expires_at <= chrono::Utc::now() {
                return Err(StatusCode::BAD_REQUEST);
            }
            let file = format!("{}.json", binding.task_id);
            save(
                &store,
                &file,
                &Checkpoint::Reserved {
                    binding: binding.clone(),
                },
            )?;
            let outcome = if packet.expires_at <= chrono::Utc::now() {
                interrupted()
            } else {
                execute(&packet)
            };
            Self::finish(&store, &file, binding, outcome)
        })
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    }

    fn recover(
        store: &CheckpointStore,
        binding: &WorkerBinding,
    ) -> Result<Option<Terminal>, StatusCode> {
        let unavailable = StatusCode::SERVICE_UNAVAILABLE;
        let file = format!("{}.json", binding.task_id);
        let Some(bytes) = store.read(&file).map_err(|_| unavailable)? else {
            return Ok(None);
        };
        match decode(&bytes).map_err(|_| unavailable)? {
            Checkpoint::Terminal(terminal) if terminal.binding == *binding => Ok(Some(terminal)),
            Checkpoint::Reserved { binding: saved } if saved == *binding => {
                // The lock covers reservation and execution. A remaining reservation
                // means the previous attempt was interrupted.
                Self::finish(store, &file, saved, interrupted()).map(Some)
            }
            _ => Err(StatusCode::CONFLICT),
        }
    }

    fn finish(
        store: &CheckpointStore,
        file: &str,
        binding: WorkerBinding,
        outcome: RoomSkillOutcome,
    ) -> Result<Terminal, StatusCode> {
        let saved = Checkpoint::Terminal(Terminal { binding, outcome });
        save(store, file, &saved)?;
        let Checkpoint::Terminal(terminal) = saved else {
            unreachable!()
        };
        Ok(terminal)
    }

    pub(crate) fn receipt_routes(self: Arc<Self>, health_path: &str, receipt_path: &str) -> Router {
        Router::new()
            .route(health_path, get(health))
            .route(receipt_path, post(receipt))
            .with_state(self)
    }
}

async fn health(State(state): State<Arc<WorkerState>>) -> impl IntoResponse {
    (
        StatusCode::NO_CONTENT,
        [(AGENT_ID_HEADER, state.agent_id.to_string())],
    )
}

async fn receipt(
    State(state): State<Arc<WorkerState>>,
    bytes: Bytes,
) -> Result<Response, StatusCode> {
    let binding: WorkerBinding = decode(&bytes)?;
    if binding.agent_id != state.agent_id || binding.task_id.is_nil() {
        return Err(StatusCode::BAD_REQUEST);
    }
    tokio::task::spawn_blocking(move || {
        let store = state
            .store
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        Ok(match WorkerState::recover(&store, &binding)? {
            Some(terminal) => Json(terminal).into_response(),
            None => StatusCode::NO_CONTENT.into_response(),
        })
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
}

fn interrupted() -> RoomSkillOutcome {
    RoomSkillOutcome::Failed {
        code: RoomSkillFailure::ExecutionFailed,
    }
}

fn save(store: &CheckpointStore, file: &str, record: &Checkpoint) -> Result<(), StatusCode> {
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let bytes = serde_json::to_vec(record).map_err(|_| unavailable)?;
    store.write(file, &bytes).map_err(|_| unavailable)
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, StatusCode> {
    let value = parse_json(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    serde_json::from_value(value).map_err(|_| StatusCode::BAD_REQUEST)
}

pub(crate) fn protected(router: Router, secret: &str) -> io::Result<Router> {
    let header = authorization(secret)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid worker credential"))?;
    let digest: [u8; 32] = Sha256::digest(header.as_bytes()).into();
    Ok(router
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .layer(middleware::from_fn_with_state(digest, require_bearer)))
}

fn authorization(secret: &str) -> Option<HeaderValue> {
    if secret.is_empty() || !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    let mut value = HeaderValue::from_str(&format!("Bearer {secret}")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

async fn require_bearer(
    State(expected): State<[u8; 32]>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let mut credentials = request.headers().get_all(AUTHORIZATION).iter();
    let provided = credentials.next().ok_or(StatusCode::UNAUTHORIZED)?;
    let digest = Sha256::digest(provided.as_bytes());
    let difference = expected
        .iter()
        .zip(digest)
        .fold(0, |diff, (a, b)| diff | (a ^ b));
    if difference != 0 || credentials.next().is_some() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}
