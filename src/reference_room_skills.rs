use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use a2a::{Message, Part, PartContent, Role, SendMessageRequest, TaskState, event::StreamResponse};
use a2a_client::Transport;
use async_trait::async_trait;
use futures::TryStreamExt;
use uuid::Uuid;

use crate::{
    reference_agent::REFERENCE_AGENT_ID,
    room_client::room_skills::{RoomSkill, RoomSkillFailure, RoomSkillOutcome, RoomSkillPacket},
    room_skill_dispatcher::{RoomSkillWorker, WorkerBinding, WorkerReceipt, WorkerUnavailable},
    room_skill_worker::{Start, Terminal, WorkerHttpClient, decode},
};

const ADDRESS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9090);
const A2A_PATH: &str = "/room-v2/jsonrpc";
const RECEIPT_PATH: &str = "/internal/v1/reference-agent/receipt";
const HEALTH_PATH: &str = "/internal/v1/reference-agent/healthz";
const ARTIFACT_NAME: &str = "room-skill-receipt";

pub struct ReferenceRoomSkillWorker(WorkerHttpClient);

impl ReferenceRoomSkillWorker {
    pub fn new(secret: &str) -> Result<Self, WorkerUnavailable> {
        Self::with_endpoint(secret, ADDRESS.into())
    }

    pub(crate) fn with_endpoint(
        secret: &str,
        address: SocketAddr,
    ) -> Result<Self, WorkerUnavailable> {
        WorkerHttpClient::new(REFERENCE_AGENT_ID, secret, address).map(Self)
    }

    pub async fn require_ready(&self) -> Result<(), WorkerUnavailable> {
        self.0.require_ready(HEALTH_PATH).await
    }
}

#[async_trait]
impl RoomSkillWorker for ReferenceRoomSkillWorker {
    fn agent_id(&self) -> Uuid {
        REFERENCE_AGENT_ID
    }

    fn supports(&self, skill: RoomSkill) -> bool {
        skill == RoomSkill::SummarizeContext
    }

    async fn receipt(&self, binding: &WorkerBinding) -> Result<WorkerReceipt, WorkerUnavailable> {
        self.0.request(RECEIPT_PATH, binding, binding, true).await
    }

    async fn start(
        &self,
        binding: &WorkerBinding,
        packet: &RoomSkillPacket,
    ) -> Result<WorkerReceipt, WorkerUnavailable> {
        if !self.supports(packet.skill_id)
            || binding.agent_id != REFERENCE_AGENT_ID
            || WorkerBinding::from_packet(packet).ok().as_ref() != Some(binding)
        {
            return Err(WorkerUnavailable);
        }
        let text =
            serde_json::to_string(&Start { binding, packet }).map_err(|_| WorkerUnavailable)?;
        let mut message = Message::new(
            Role::User,
            vec![Part::text(text).with_media_type("application/json")],
        );
        message.task_id = Some(binding.task_id.to_string());
        message.context_id = Some(binding.input_digest.clone());
        let request = SendMessageRequest {
            message,
            configuration: None,
            metadata: None,
            tenant: None,
        };
        let mut stream = self
            .0
            .a2a_transport(A2A_PATH)
            .send_streaming_message(&self.0.a2a_parameters()?, &request)
            .await
            .map_err(|_| WorkerUnavailable)?;
        let Some(StreamResponse::Task(task)) =
            stream.try_next().await.map_err(|_| WorkerUnavailable)?
        else {
            return Err(WorkerUnavailable);
        };
        let Some([artifact]) = task.artifacts.as_deref() else {
            return Err(WorkerUnavailable);
        };
        let [part] = artifact.parts.as_slice() else {
            return Err(WorkerUnavailable);
        };
        let PartContent::Text(text) = &part.content else {
            return Err(WorkerUnavailable);
        };
        if task.id != binding.task_id.to_string()
            || task.context_id != binding.input_digest
            || task.status.state != TaskState::Completed
            || artifact.artifact_id != format!("{}:receipt", binding.task_id)
            || artifact.name.as_deref() != Some(ARTIFACT_NAME)
            || stream
                .try_next()
                .await
                .map_err(|_| WorkerUnavailable)?
                .is_some()
        {
            return Err(WorkerUnavailable);
        }
        decode::<Terminal>(text.as_bytes())
            .map_err(|_| WorkerUnavailable)?
            .into_receipt(binding)
    }

    fn accepts_outcome(&self, packet: &RoomSkillPacket, outcome: &RoomSkillOutcome) -> bool {
        match outcome {
            RoomSkillOutcome::Failed { .. } => true,
            RoomSkillOutcome::Succeeded {
                text,
                citations,
                delegation: None,
            } => {
                matches!(summarize(packet), RoomSkillOutcome::Succeeded {
                    text: expected, citations: source, ..
                } if *text == expected && *citations == source)
            }
            _ => false,
        }
    }
}

fn summarize(packet: &RoomSkillPacket) -> RoomSkillOutcome {
    let Some(text) = packet
        .events
        .first()
        .and_then(|event| event["payload"]["text"].as_str())
        .filter(|text| !text.is_empty() && !text.contains('\0'))
    else {
        return RoomSkillOutcome::Failed {
            code: RoomSkillFailure::InvalidTaskInput,
        };
    };
    let Ok(source) = Uuid::parse_str(&packet.input) else {
        return RoomSkillOutcome::Failed {
            code: RoomSkillFailure::InvalidTaskInput,
        };
    };
    const PREFIX: &str = "Brief summary: ";
    let text = if text.chars().count() + PREFIX.len() <= 8_000 {
        format!("{PREFIX}{text}")
    } else {
        text.to_owned()
    };
    RoomSkillOutcome::Succeeded {
        text,
        citations: vec![source],
        delegation: None,
    }
}

#[cfg(feature = "reference-agent-server")]
pub(crate) mod server {
    use std::{io, path::Path, sync::Arc};

    use a2a::{A2AError, Artifact, Task, TaskStatus};
    use a2a_server::{AgentExecutor, DefaultRequestHandler, ExecutorContext, InMemoryTaskStore};
    use axum::Router;
    use futures::stream::{self, BoxStream};

    use super::*;
    use crate::room_skill_worker::{StartRequest, WorkerState, protected};

    pub(crate) fn router(secret: &str, directory: &Path) -> io::Result<Router> {
        let worker = WorkerState::open(REFERENCE_AGENT_ID, directory)?;
        let handler = Arc::new(DefaultRequestHandler::new(
            Executor(worker.clone()),
            InMemoryTaskStore::new(),
        ));
        let router = worker
            .receipt_routes(HEALTH_PATH, RECEIPT_PATH)
            .nest(A2A_PATH, a2a_server::jsonrpc::jsonrpc_router(handler));
        protected(router, secret)
    }

    struct Executor(Arc<WorkerState>);

    impl AgentExecutor for Executor {
        fn execute(
            &self,
            context: ExecutorContext,
        ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
            let worker = self.0.clone();
            Box::pin(stream::once(async move {
                let invalid =
                    || A2AError::invalid_request("invalid Reference Agent room-skill request");
                let message = context.message.ok_or_else(invalid)?;
                let [part] = message.parts.as_slice() else {
                    return Err(invalid());
                };
                let PartContent::Text(text) = &part.content else {
                    return Err(invalid());
                };
                let request: StartRequest = decode(text.as_bytes()).map_err(|_| invalid())?;
                if message.role != Role::User
                    || context.task_id != request.binding.task_id.to_string()
                    || context.context_id != request.binding.input_digest
                    || message.context_id.as_deref() != Some(request.binding.input_digest.as_str())
                    || request.packet.skill_id != RoomSkill::SummarizeContext
                    || !request.validate(REFERENCE_AGENT_ID)
                {
                    return Err(invalid());
                }
                let terminal = worker
                    .start(request, summarize)
                    .await
                    .map_err(|_| A2AError::internal("Reference Agent receipt unavailable"))?;
                let receipt = serde_json::to_string(&terminal)
                    .map_err(|_| A2AError::internal("Reference Agent receipt unavailable"))?;
                let artifact = Artifact {
                    artifact_id: format!("{}:receipt", context.task_id),
                    name: Some(ARTIFACT_NAME.to_owned()),
                    description: None,
                    parts: vec![Part::text(receipt).with_media_type("application/json")],
                    metadata: None,
                    extensions: None,
                };
                Ok(StreamResponse::Task(Task {
                    id: context.task_id,
                    context_id: context.context_id,
                    status: TaskStatus {
                        state: TaskState::Completed,
                        message: None,
                        timestamp: None,
                    },
                    artifacts: Some(vec![artifact]),
                    history: None,
                    metadata: None,
                }))
            }))
        }

        fn cancel(
            &self,
            _context: ExecutorContext,
        ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
            Box::pin(stream::once(async {
                Err(A2AError::invalid_request(
                    "Reference Agent room skills do not support cancellation",
                ))
            }))
        }
    }
}
