use std::{collections::HashSet, sync::LazyLock};

use chrono::{DateTime, Duration, Utc};
use jsonschema::Resource;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{LEASE_TOKEN_HEADER, RoomClientError, RoomGatewayClient};
use crate::conversation_validation::{canonical_bytes, parse_json};

const PREFIX: &str = "internal/v2/room-skill-tasks";
const MAX_PACKET_BYTES: usize = 128 * 1024;
const MAX_RESPONSE_BYTES: usize = MAX_PACKET_BYTES + 1024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum RoomSkill {
    PublishBrief,
    RequestSummary,
    SummarizeContext,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSkillPacket {
    pub task_id: Uuid,
    pub room_id: Uuid,
    pub requester_id: Uuid,
    pub agent_id: Uuid,
    pub skill_id: RoomSkill,
    pub input: String,
    pub context_revision: u64,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub events: Vec<Value>,
    pub canonical_sha256: String,
    pub parent_task_id: Option<Uuid>,
    pub delegation_request_id: Option<Uuid>,
    pub source_event_id: Option<Uuid>,
}

pub struct RoomSkillClaim {
    packet: RoomSkillPacket,
    lease_token: Uuid,
    issuer: String,
}

impl RoomSkillClaim {
    pub fn packet(&self) -> &RoomSkillPacket {
        &self.packet
    }

    pub(crate) fn saved_lease(&self) -> RoomSkillLease {
        RoomSkillLease {
            issuer: self.issuer.clone(),
            lease_token: self.lease_token,
            task_id: self.packet.task_id,
            agent_id: self.packet.agent_id,
            context_digest: self.packet.canonical_sha256.clone(),
            expires_at: self.packet.expires_at,
        }
    }

    pub fn prepare_completion(
        &self,
        update_id: Uuid,
        outcome: RoomSkillOutcome,
    ) -> Result<RoomSkillCompletion, RoomClientError> {
        if let RoomSkillOutcome::Succeeded { citations, .. } = &outcome
            && citations.iter().any(|id| {
                let id = id.to_string();
                !self
                    .packet
                    .events
                    .iter()
                    .any(|event| event["eventId"] == id)
            })
        {
            return Err(RoomClientError::InvalidRoomSkillCompletion);
        }
        validate_outcome(&outcome)?;
        Ok(RoomSkillCompletion {
            issuer: self.issuer.clone(),
            lease_token: self.lease_token,
            submission: CompletionSubmission {
                update_id,
                task_id: self.packet.task_id,
                room_id: self.packet.room_id,
                agent_id: self.packet.agent_id,
                context_revision: self.packet.context_revision,
                context_digest: self.packet.canonical_sha256.clone(),
                outcome,
            },
        })
    }
}

/// A terminal submission that can be saved for receipt recovery. It contains
/// a lease capability and belongs in protected mediator state.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSkillCompletion {
    issuer: String,
    lease_token: Uuid,
    submission: CompletionSubmission,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoomSkillLease {
    issuer: String,
    lease_token: Uuid,
    pub(crate) task_id: Uuid,
    pub(crate) agent_id: Uuid,
    context_digest: String,
    pub(crate) expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletionSubmission {
    update_id: Uuid,
    task_id: Uuid,
    room_id: Uuid,
    agent_id: Uuid,
    context_revision: u64,
    context_digest: String,
    outcome: RoomSkillOutcome,
}

#[cfg(unix)]
impl RoomSkillCompletion {
    pub(crate) fn rebind(&self, claim: &RoomSkillClaim) -> Result<Self, RoomClientError> {
        let packet = claim.packet();
        if self.issuer != claim.issuer
            || self.submission.task_id != packet.task_id
            || self.submission.agent_id != packet.agent_id
            || self.submission.room_id != packet.room_id
            || self.submission.context_revision != packet.context_revision
        {
            return Err(RoomClientError::InvalidRoomSkillCompletion);
        }
        claim.prepare_completion(self.submission.update_id, self.submission.outcome.clone())
    }

    pub(crate) fn matches_lease(&self, lease: &RoomSkillLease) -> bool {
        self.issuer == lease.issuer
            && self.lease_token == lease.lease_token
            && self.submission.task_id == lease.task_id
            && self.submission.agent_id == lease.agent_id
            && self.submission.context_digest == lease.context_digest
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationRequest {
    request_id: Uuid,
    target_agent_id: Uuid,
    skill_id: RoomSkill,
    source_event_id: Uuid,
}

impl DelegationRequest {
    pub fn summarize(request_id: Uuid, target_agent_id: Uuid, source_event_id: Uuid) -> Self {
        Self {
            request_id,
            target_agent_id,
            skill_id: RoomSkill::SummarizeContext,
            source_event_id,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoomSkillOutcome {
    Succeeded {
        text: String,
        citations: Vec<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delegation: Option<DelegationRequest>,
    },
    Failed {
        code: RoomSkillFailure,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomSkillFailure {
    InvalidTaskInput,
    ExecutionFailed,
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DelegationReceipt {
    Accepted { task_id: Uuid },
    Denied { code: DelegationDenial },
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DelegationDenial {
    DelegationDenied,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSkillReceipt {
    pub task_id: Uuid,
    pub event_id: Uuid,
    pub delegation: Option<DelegationReceipt>,
}

impl RoomGatewayClient {
    pub async fn claim_room_skill(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RoomSkillClaim>, RoomClientError> {
        let response = self
            .room_skill_request(Method::POST, &format!("claim/{agent_id}"), None, None)
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let value = read_response(response).await?;
        validate_claim(value, agent_id, self.origin.as_str()).map(Some)
    }

    pub async fn refresh_room_skill_context(
        &self,
        previous: &RoomSkillClaim,
    ) -> Result<RoomSkillClaim, RoomClientError> {
        self.resume_room_skill_context(&previous.saved_lease())
            .await
    }

    pub(crate) async fn resume_room_skill_context(
        &self,
        lease: &RoomSkillLease,
    ) -> Result<RoomSkillClaim, RoomClientError> {
        self.require_room_skill_issuer(&lease.issuer)?;
        let response = self
            .room_skill_request(
                Method::GET,
                &format!("{}/context", lease.task_id),
                Some(lease.lease_token),
                None,
            )
            .await?;
        let current = validate_claim(
            read_response(response).await?,
            lease.agent_id,
            self.origin.as_str(),
        )?;
        if current.lease_token != lease.lease_token
            || current.packet.task_id != lease.task_id
            || current.packet.canonical_sha256 != lease.context_digest
            || current.packet.expires_at != lease.expires_at
        {
            return Err(RoomClientError::InvalidRoomSkillResponse);
        }
        Ok(current)
    }

    /// The broker can recover a terminal receipt using the completing token after lease expiry.
    pub async fn complete_room_skill(
        &self,
        claim: &RoomSkillClaim,
        update_id: Uuid,
        outcome: &RoomSkillOutcome,
    ) -> Result<RoomSkillReceipt, RoomClientError> {
        let completion = claim.prepare_completion(update_id, outcome.clone())?;
        self.submit_room_skill_completion(&completion).await
    }

    pub async fn submit_room_skill_completion(
        &self,
        completion: &RoomSkillCompletion,
    ) -> Result<RoomSkillReceipt, RoomClientError> {
        self.require_room_skill_issuer(&completion.issuer)?;
        let submission = &completion.submission;
        let has_delegation = validate_outcome(&submission.outcome)?;
        let body = serde_json::to_value(submission)
            .map_err(|_| RoomClientError::InvalidRoomSkillCompletion)?;
        let response = self
            .room_skill_request(
                Method::POST,
                &format!("{}/complete", submission.task_id),
                Some(completion.lease_token),
                Some(&body),
            )
            .await?;
        let receipt: RoomSkillReceipt = serde_json::from_value(read_response(response).await?)
            .map_err(|_| RoomClientError::InvalidRoomSkillResponse)?;
        if receipt.task_id != submission.task_id
            || receipt.event_id.is_nil()
            || receipt.delegation.is_some() != has_delegation
            || matches!(receipt.delegation, Some(DelegationReceipt::Accepted { task_id })
                if task_id.is_nil() || task_id == submission.task_id)
        {
            return Err(RoomClientError::InvalidRoomSkillResponse);
        }
        Ok(receipt)
    }

    fn require_room_skill_issuer(&self, issuer: &str) -> Result<(), RoomClientError> {
        if issuer != self.origin.as_str() {
            return Err(RoomClientError::WrongRoomSkillIssuer);
        }
        Ok(())
    }

    async fn room_skill_request(
        &self,
        method: Method,
        path: &str,
        lease: Option<Uuid>,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, RoomClientError> {
        let mut request = self
            .authorized(
                self.client
                    .request(method, self.endpoint(&format!("{PREFIX}/{path}"))?),
            )
            .await?;
        if let Some(lease) = lease {
            request = request.header(LEASE_TOKEN_HEADER, lease.to_string());
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        Ok(request.send().await?.error_for_status()?)
    }
}

async fn read_response(mut response: reqwest::Response) -> Result<Value, RoomClientError> {
    let invalid = RoomClientError::InvalidRoomSkillResponse;
    if response.status() != StatusCode::OK
        || response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(invalid);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
            return Err(invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_json(&bytes).map_err(|_| invalid)
}

fn validate_claim(
    value: Value,
    agent_id: Uuid,
    issuer: &str,
) -> Result<RoomSkillClaim, RoomClientError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct WireClaim {
        packet: RoomSkillPacket,
        lease_token: Uuid,
    }
    let invalid = RoomClientError::InvalidRoomSkillResponse;
    let mut preimage = value
        .get("packet")
        .cloned()
        .ok_or(RoomClientError::InvalidRoomSkillResponse)?;
    preimage
        .as_object_mut()
        .ok_or(RoomClientError::InvalidRoomSkillResponse)?
        .remove("canonicalSha256");
    let canonical =
        canonical_bytes(&preimage).map_err(|_| RoomClientError::InvalidRoomSkillResponse)?;
    let wire: WireClaim =
        serde_json::from_value(value).map_err(|_| RoomClientError::InvalidRoomSkillResponse)?;
    if wire.lease_token.is_nil()
        || canonical.len() > MAX_PACKET_BYTES
        || wire.packet.canonical_sha256 != format!("{:x}", Sha256::digest(canonical))
    {
        return Err(invalid);
    }
    validate_room_skill_packet(&wire.packet, agent_id)?;
    Ok(RoomSkillClaim {
        packet: wire.packet,
        lease_token: wire.lease_token,
        issuer: issuer.to_owned(),
    })
}

pub(crate) fn validate_room_skill_packet(
    packet: &RoomSkillPacket,
    agent_id: Uuid,
) -> Result<(), RoomClientError> {
    let invalid = RoomClientError::InvalidRoomSkillResponse;
    let now = Utc::now();
    if [
        packet.task_id,
        packet.room_id,
        packet.requester_id,
        packet.agent_id,
    ]
    .iter()
    .any(Uuid::is_nil)
        || packet.agent_id != agent_id
        || packet.context_revision == 0
        || packet.issued_at > now
        || packet.expires_at <= now
        || packet.expires_at - packet.issued_at != Duration::minutes(5)
        || packet.input.is_empty()
        || packet.input.chars().count() > 8_000
    {
        return Err(invalid);
    }
    match (
        packet.parent_task_id,
        packet.delegation_request_id,
        packet.source_event_id,
    ) {
        (None, None, None) => {}
        (Some(parent), Some(_), Some(source))
            if !parent.is_nil()
                && parent != packet.task_id
                && !source.is_nil()
                && packet.skill_id == RoomSkill::SummarizeContext
                && source.to_string() == packet.input => {}
        _ => return Err(invalid),
    }

    match (packet.skill_id, packet.events.as_slice()) {
        (RoomSkill::PublishBrief, []) => Ok(()),
        (RoomSkill::RequestSummary | RoomSkill::SummarizeContext, [brief])
            if is_room_brief(packet, brief) =>
        {
            Ok(())
        }
        _ => Err(invalid),
    }
}

fn is_room_brief(packet: &RoomSkillPacket, event: &Value) -> bool {
    event["contractVersion"] == "n2n.room.v2"
        && event["eventType"] == "agent.skill.succeeded"
        && event["roomId"] == packet.room_id.to_string()
        && event["eventId"] == packet.input
        && event["sequence"]
            .as_u64()
            .is_some_and(|seq| seq <= packet.context_revision)
        && event["payload"]["skillId"] == "publish-brief"
        && event["payload"]["agentId"] == event["actor"]["id"]
        && event["payload"].get("parentTaskId").is_none()
        && ROOM_EVENT_VALIDATOR.is_valid(event)
}

fn validate_outcome(outcome: &RoomSkillOutcome) -> Result<bool, RoomClientError> {
    let RoomSkillOutcome::Succeeded {
        text,
        citations,
        delegation,
    } = outcome
    else {
        return Ok(false);
    };
    let cited: HashSet<_> = citations.iter().collect();
    if text.is_empty()
        || text.chars().count() > 8_000
        || text.contains('\0')
        || citations.len() > 100
        || cited.len() != citations.len()
        || delegation
            .as_ref()
            .is_some_and(|request| !DELEGATION_VALIDATOR.is_valid(&json!(request)))
    {
        return Err(RoomClientError::InvalidRoomSkillCompletion);
    }
    Ok(delegation.is_some())
}

const ROOM_EVENT_SCHEMA: &str =
    include_str!("../../contracts/n2n.room.v2/schemas/room-v2/room-event.schema.json");

static ROOM_EVENT_VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let resources = [
        include_str!("../../contracts/n2n.room.v1/schemas/envelope.schema.json"),
        include_str!("../../contracts/n2n.room.v1/schemas/rpc.schema.json"),
        include_str!("../../contracts/n2n.room.v1/schemas/room-event.schema.json"),
        include_str!("../../contracts/n2n.room.v2/schemas/room-v2/envelope.schema.json"),
        include_str!("../../contracts/n2n.room.v2/schemas/room-v2/rpc.schema.json"),
    ]
    .into_iter()
    .map(|raw| {
        let schema = parse_schema(raw);
        let id = schema["$id"]
            .as_str()
            .expect("pinned schema resource ID")
            .to_owned();
        (id, Resource::from_contents(schema))
    });
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .with_resources(resources)
        .build(&parse_schema(ROOM_EVENT_SCHEMA))
        .expect("the pinned v2 room-event schema must compile")
});

static DELEGATION_VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema = parse_schema(include_str!(
        "../../contracts/n2n.room.v2/schemas/agent-delegation-v1/delegation.schema.json"
    ));
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(&schema)
        .expect("the pinned delegation schema must compile")
});

fn parse_schema(raw: &str) -> Value {
    serde_json::from_str(raw).expect("a pinned schema must be valid JSON")
}
