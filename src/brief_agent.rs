use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    path::Path,
    sync::Arc,
};

use async_trait::async_trait;
use axum::{Json, Router, body::Bytes, extract::State, http::StatusCode, routing::post};
use uuid::Uuid;

use crate::{
    room_client::room_skills::{
        DelegationRequest, RoomSkill, RoomSkillFailure, RoomSkillOutcome, RoomSkillPacket,
    },
    room_skill_dispatcher::{RoomSkillWorker, WorkerBinding, WorkerReceipt, WorkerUnavailable},
    room_skill_worker::{
        Start, StartRequest, Terminal, WorkerHttpClient, WorkerState, decode, protected,
    },
};

pub const BRIEF_AGENT_ADDRESS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9094);
const START_PATH: &str = "/internal/v1/brief-agent/start";
const RECEIPT_PATH: &str = "/internal/v1/brief-agent/receipt";
const HEALTH_PATH: &str = "/healthz";

pub struct BriefAgentWorker(WorkerHttpClient);

impl BriefAgentWorker {
    pub fn new(agent_id: Uuid, secret: &str) -> Result<Self, WorkerUnavailable> {
        Self::with_endpoint(agent_id, secret, BRIEF_AGENT_ADDRESS.into())
    }

    pub(crate) fn with_endpoint(
        agent_id: Uuid,
        secret: &str,
        endpoint: SocketAddr,
    ) -> Result<Self, WorkerUnavailable> {
        WorkerHttpClient::new(agent_id, secret, endpoint).map(Self)
    }

    pub async fn require_ready(&self) -> Result<(), WorkerUnavailable> {
        self.0.require_ready(HEALTH_PATH).await
    }
}

#[async_trait]
impl RoomSkillWorker for BriefAgentWorker {
    fn agent_id(&self) -> Uuid {
        self.0.agent_id
    }

    fn supports(&self, skill: RoomSkill) -> bool {
        supports(skill)
    }

    async fn receipt(&self, binding: &WorkerBinding) -> Result<WorkerReceipt, WorkerUnavailable> {
        self.0.request(RECEIPT_PATH, binding, binding, true).await
    }

    async fn start(
        &self,
        binding: &WorkerBinding,
        packet: &RoomSkillPacket,
    ) -> Result<WorkerReceipt, WorkerUnavailable> {
        self.0
            .request(START_PATH, binding, &Start { binding, packet }, false)
            .await
    }
}

struct BriefAgent {
    agent_id: Uuid,
    target_id: Uuid,
    worker: Arc<WorkerState>,
}

pub fn brief_agent_router(
    agent_id: Uuid,
    target_id: Uuid,
    secret: &str,
    directory: &Path,
) -> io::Result<Router> {
    if agent_id.is_nil() || target_id.is_nil() || agent_id == target_id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Brief Agent configuration",
        ));
    }
    let worker = WorkerState::open(agent_id, directory)?;
    let router = Router::new()
        .route(START_PATH, post(start))
        .with_state(Arc::new(BriefAgent {
            agent_id,
            target_id,
            worker: worker.clone(),
        }))
        .merge(worker.receipt_routes(HEALTH_PATH, RECEIPT_PATH));
    protected(router, secret)
}

async fn start(
    State(agent): State<Arc<BriefAgent>>,
    bytes: Bytes,
) -> Result<Json<Terminal>, StatusCode> {
    let request: StartRequest = decode(&bytes)?;
    if !supports(request.packet.skill_id) || !request.validate(agent.agent_id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let target_id = agent.target_id;
    agent
        .worker
        .clone()
        .start(request, move |packet| execute(packet, target_id))
        .await
        .map(Json)
}

fn execute(packet: &RoomSkillPacket, target_id: Uuid) -> RoomSkillOutcome {
    match packet.skill_id {
        RoomSkill::PublishBrief if !packet.input.contains('\0') => RoomSkillOutcome::Succeeded {
            text: packet.input.clone(),
            citations: vec![],
            delegation: None,
        },
        RoomSkill::RequestSummary => {
            // Packet validation binds the one supplied room-wide brief to input.
            let Some(source) = Uuid::parse_str(&packet.input)
                .ok()
                .filter(|id| !id.is_nil())
            else {
                return RoomSkillOutcome::Failed {
                    code: RoomSkillFailure::InvalidTaskInput,
                };
            };
            let request_id = Uuid::new_v5(&packet.task_id, b"request-summary");
            RoomSkillOutcome::Succeeded {
                text: "Requested a summary of the selected brief.".into(),
                citations: vec![source],
                delegation: Some(DelegationRequest::summarize(request_id, target_id, source)),
            }
        }
        _ => RoomSkillOutcome::Failed {
            code: RoomSkillFailure::InvalidTaskInput,
        },
    }
}

fn supports(skill: RoomSkill) -> bool {
    matches!(skill, RoomSkill::PublishBrief | RoomSkill::RequestSummary)
}
