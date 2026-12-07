use std::{fs, io, path::Path, time::Duration};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    RoomClientError, RoomGatewayClient,
    conversation_validation::{canonical_bytes, parse_json},
    mediator_state::CheckpointStore,
    room_client::room_skills::{
        RoomSkill, RoomSkillClaim, RoomSkillCompletion, RoomSkillFailure, RoomSkillLease,
        RoomSkillOutcome, RoomSkillPacket, RoomSkillReceipt,
    },
};

const WORKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerBinding {
    pub task_id: Uuid,
    pub agent_id: Uuid,
    pub input_digest: String,
}

impl WorkerBinding {
    pub(crate) fn from_packet(packet: &RoomSkillPacket) -> Result<Self, DispatchError> {
        let value = json!({
            "taskId": packet.task_id, "roomId": packet.room_id, "requesterId": packet.requester_id,
            "agentId": packet.agent_id, "skillId": packet.skill_id, "input": packet.input,
            "contextRevision": packet.context_revision, "events": packet.events,
            "parentTaskId": packet.parent_task_id, "delegationRequestId": packet.delegation_request_id,
            "sourceEventId": packet.source_event_id,
        });
        let bytes = canonical_bytes(&value).map_err(|_| DispatchError::Binding)?;
        Ok(Self {
            task_id: packet.task_id,
            agent_id: packet.agent_id,
            input_digest: format!("{:x}", Sha256::digest(bytes)),
        })
    }
}

pub enum WorkerReceipt {
    Absent,
    Running(WorkerBinding),
    Terminal(WorkerBinding, RoomSkillOutcome),
}

#[derive(Debug, thiserror::Error)]
#[error("worker acknowledgement unavailable")]
pub struct WorkerUnavailable;

#[async_trait]
pub trait RoomSkillWorker: Send + Sync {
    fn agent_id(&self) -> Uuid;
    fn supports(&self, skill: RoomSkill) -> bool;
    async fn receipt(&self, binding: &WorkerBinding) -> Result<WorkerReceipt, WorkerUnavailable>;
    /// The worker reserves the task ID durably before starting, and acknowledges that reservation.
    async fn start(
        &self,
        binding: &WorkerBinding,
        packet: &RoomSkillPacket,
    ) -> Result<WorkerReceipt, WorkerUnavailable>;

    /// Apply worker-specific result checks before preparing a broker completion.
    fn accepts_outcome(&self, _packet: &RoomSkillPacket, _outcome: &RoomSkillOutcome) -> bool {
        true
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error("room skill broker request failed")]
    Broker(#[from] RoomClientError),
    #[error("private room skill checkpoint unavailable")]
    State(#[from] io::Error),
    #[error("room skill task binding did not match")]
    Binding,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    binding: WorkerBinding,
    lease: Option<RoomSkillLease>,
    attempted_until: Option<DateTime<Utc>>,
    update_id: Option<Uuid>,
    completion: Option<RoomSkillCompletion>,
}

impl Record {
    fn park(&mut self) {
        self.lease = None;
        self.completion = None;
    }
}

pub struct RoomSkillDispatcher<W> {
    broker: RoomGatewayClient,
    worker: W,
    agent_id: Uuid,
    state: CheckpointStore,
    last_recovery: Option<Uuid>,
}

impl<W: RoomSkillWorker> RoomSkillDispatcher<W> {
    pub fn new(
        broker: RoomGatewayClient,
        worker: W,
        directory: &Path,
    ) -> Result<Self, DispatchError> {
        let agent_id = worker.agent_id();
        if agent_id.is_nil() {
            return Err(DispatchError::Binding);
        }
        Ok(Self {
            broker,
            worker,
            agent_id,
            state: CheckpointStore::open(directory)?,
            last_recovery: None,
        })
    }

    pub async fn tick(&mut self) -> Result<Option<RoomSkillReceipt>, DispatchError> {
        let mut task_ids = Vec::new();
        for entry in fs::read_dir(self.state.directory())? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|id| id.parse::<Uuid>().ok())
            {
                task_ids.push(id);
            }
        }
        task_ids.sort_unstable();
        if let Some(last) = self.last_recovery {
            let next = task_ids.partition_point(|task| *task <= last);
            task_ids.rotate_left(next);
        }
        // Give one active checkpoint a turn before fresh claims. Slow or
        // unavailable receipts cannot hold the whole queue.
        for task_id in task_ids {
            let Some(mut record) = self.load(task_id)? else {
                continue;
            };
            let Some(lease) = &record.lease else { continue };
            if record.completion.is_some() {
                self.last_recovery = Some(task_id);
                if let Some(receipt) = self.publish(&mut record).await? {
                    return Ok(Some(receipt));
                }
                break;
            }
            if lease.expires_at <= Utc::now() {
                record.park();
                self.save(&record)?;
                continue;
            }
            self.last_recovery = Some(task_id);
            let claim = match self.broker.resume_room_skill_context(lease).await {
                Ok(claim) => claim,
                Err(error) if lease_gone(&error) => {
                    record.park();
                    self.save(&record)?;
                    break;
                }
                Err(error) if uncertain_response(&error) => break,
                Err(error) if task_conflict(&error) => {
                    self.block(task_id)?;
                    break;
                }
                Err(error) => return Err(error.into()),
            };
            if let Some(receipt) = self.advance(&claim, &mut record).await? {
                return Ok(Some(receipt));
            }
            break;
        }

        let Some(claim) = self.broker.claim_room_skill(self.agent_id).await? else {
            return Ok(None);
        };
        let binding = WorkerBinding::from_packet(claim.packet())?;
        let previous = self.load(binding.task_id)?;
        if self.is_blocked(binding.task_id)? {
            return self.close_blocked(&claim).await;
        }
        let mut record = match previous {
            Some(mut record) => {
                if record.binding != binding {
                    self.block(binding.task_id)?;
                    return self.close_blocked(&claim).await;
                }
                if let Some(completion) = &record.completion {
                    record.completion = Some(completion.rebind(&claim)?);
                }
                record.lease = Some(claim.saved_lease());
                record
            }
            None => Record {
                binding,
                lease: Some(claim.saved_lease()),
                attempted_until: None,
                update_id: None,
                completion: None,
            },
        };
        self.save(&record)?;
        if record.completion.is_some() {
            return self.publish(&mut record).await;
        }
        self.advance(&claim, &mut record).await
    }

    pub async fn run_forever(&mut self, poll_interval: Duration) -> Result<(), DispatchError> {
        loop {
            match self.tick().await {
                Ok(_) => {}
                Err(DispatchError::Broker(error)) if error.is_retryable() => {}
                Err(error) => return Err(error),
            }
            tokio::time::sleep(poll_interval).await;
        }
    }

    async fn advance(
        &self,
        claim: &RoomSkillClaim,
        record: &mut Record,
    ) -> Result<Option<RoomSkillReceipt>, DispatchError> {
        if WorkerBinding::from_packet(claim.packet())? != record.binding {
            self.block(record.binding.task_id)?;
            return self.close_blocked(claim).await;
        }
        if !self.worker.supports(claim.packet().skill_id) {
            return self
                .finish(claim, record, failure(RoomSkillFailure::InvalidTaskInput))
                .await;
        }
        let Some(wait) = worker_timeout(claim) else {
            return Ok(None);
        };
        let receipt = match tokio::time::timeout(wait, self.worker.receipt(&record.binding)).await {
            Ok(Ok(receipt)) => receipt,
            _ => return Ok(None),
        };
        let receipt = match receipt {
            WorkerReceipt::Absent => {
                if let Some(original_expiry) = record.attempted_until {
                    if original_expiry < claim.packet().expires_at && original_expiry <= Utc::now()
                    {
                        return self
                            .finish(claim, record, failure(RoomSkillFailure::ExecutionFailed))
                            .await;
                    }
                    return Ok(None);
                }
                let current = match self.broker.refresh_room_skill_context(claim).await {
                    Ok(current) => current,
                    Err(error) if lease_gone(&error) => {
                        record.park();
                        self.save(record)?;
                        return Ok(None);
                    }
                    Err(error) if uncertain_response(&error) => return Ok(None),
                    Err(error) if task_conflict(&error) => {
                        self.block(record.binding.task_id)?;
                        return Ok(None);
                    }
                    Err(error) => return Err(error.into()),
                };
                // A crash or timeout after this write may only lead to receipt lookup.
                record.attempted_until = Some(current.packet().expires_at);
                self.save(record)?;
                let Some(wait) = worker_timeout(&current) else {
                    return Ok(None);
                };
                match tokio::time::timeout(
                    wait,
                    self.worker.start(&record.binding, current.packet()),
                )
                .await
                {
                    Ok(Ok(receipt)) => receipt,
                    _ => return Ok(None),
                }
            }
            receipt => receipt,
        };
        match receipt {
            WorkerReceipt::Absent => Ok(None),
            WorkerReceipt::Running(binding) if binding == record.binding => {
                if record.attempted_until.is_none() {
                    record.attempted_until = Some(claim.packet().expires_at);
                    self.save(record)?;
                }
                Ok(None)
            }
            WorkerReceipt::Terminal(binding, outcome)
                if binding == record.binding
                    && self.worker.accepts_outcome(claim.packet(), &outcome) =>
            {
                self.finish(claim, record, outcome).await
            }
            _ => {
                self.finish(claim, record, failure(RoomSkillFailure::ExecutionFailed))
                    .await
            }
        }
    }

    async fn finish(
        &self,
        claim: &RoomSkillClaim,
        record: &mut Record,
        outcome: RoomSkillOutcome,
    ) -> Result<Option<RoomSkillReceipt>, DispatchError> {
        let update_id = *record.update_id.get_or_insert_with(Uuid::new_v4);
        let completion = match claim.prepare_completion(update_id, outcome) {
            Ok(completion) => completion,
            Err(RoomClientError::InvalidRoomSkillCompletion) => {
                claim.prepare_completion(update_id, failure(RoomSkillFailure::ExecutionFailed))?
            }
            Err(error) => return Err(error.into()),
        };
        record.completion = Some(completion);
        record
            .attempted_until
            .get_or_insert(claim.packet().expires_at);
        self.save(record)?;
        self.publish(record).await
    }

    async fn publish(
        &self,
        record: &mut Record,
    ) -> Result<Option<RoomSkillReceipt>, DispatchError> {
        let completion = record.completion.as_ref().ok_or(DispatchError::Binding)?;
        match self.broker.submit_room_skill_completion(completion).await {
            Ok(receipt) => {
                self.state.remove(&state_name(record.binding.task_id))?;
                Ok(Some(receipt))
            }
            Err(error) if lease_gone(&error) => {
                record.park();
                self.save(record)?;
                Ok(None)
            }
            Err(error) if uncertain_response(&error) => Ok(None),
            Err(error) if task_conflict(&error) => {
                self.block(record.binding.task_id)?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn load(&self, task_id: Uuid) -> Result<Option<Record>, DispatchError> {
        if self.is_blocked(task_id)? {
            self.state.remove(&state_name(task_id))?;
            return Ok(None);
        }
        let Some(bytes) = (match self.state.read(&state_name(task_id)) {
            Ok(bytes) => bytes,
            Err(error)
                if error.kind() == io::ErrorKind::InvalidData
                    || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                self.block(task_id)?;
                None
            }
            Err(error) => return Err(error.into()),
        }) else {
            return Ok(None);
        };
        let record: Option<Record> = parse_json(&bytes)
            .ok()
            .and_then(|value| serde_json::from_value(value).ok());
        if let Some(record) = record
            && record.binding.task_id == task_id
            && record.binding.agent_id == self.agent_id
            && record
                .lease
                .as_ref()
                .is_none_or(|lease| lease.task_id == task_id && lease.agent_id == self.agent_id)
            && record.completion.as_ref().is_none_or(|completion| {
                record.update_id.is_some()
                    && record
                        .lease
                        .as_ref()
                        .is_some_and(|lease| completion.matches_lease(lease))
            })
        {
            return Ok(Some(record));
        }
        self.block(task_id)?;
        Ok(None)
    }

    fn save(&self, record: &Record) -> Result<(), DispatchError> {
        let bytes = serde_json::to_vec(record).map_err(|_| DispatchError::Binding)?;
        self.state
            .write(&state_name(record.binding.task_id), &bytes)?;
        Ok(())
    }

    fn is_blocked(&self, task_id: Uuid) -> Result<bool, DispatchError> {
        match fs::symlink_metadata(self.state.directory().join(blocked_name(task_id))) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn block(&self, task_id: Uuid) -> Result<(), DispatchError> {
        self.state.write(&blocked_name(task_id), b"blocked")?;
        self.state.remove(&state_name(task_id))?;
        Ok(())
    }

    async fn close_blocked(
        &self,
        claim: &RoomSkillClaim,
    ) -> Result<Option<RoomSkillReceipt>, DispatchError> {
        let update_id = Uuid::new_v5(&claim.packet().task_id, b"room-skills-blocked-checkpoint");
        let completion =
            claim.prepare_completion(update_id, failure(RoomSkillFailure::ExecutionFailed))?;
        match self.broker.submit_room_skill_completion(&completion).await {
            Ok(receipt) => Ok(Some(receipt)),
            Err(error)
                if lease_gone(&error) || uncertain_response(&error) || task_conflict(&error) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn state_name(task_id: Uuid) -> String {
    format!("{task_id}.json")
}

fn blocked_name(task_id: Uuid) -> String {
    format!("{task_id}.blocked")
}

fn worker_timeout(claim: &RoomSkillClaim) -> Option<Duration> {
    let remaining = (claim.packet().expires_at - Utc::now()).to_std().ok()?;
    (!remaining.is_zero()).then_some(remaining.min(WORKER_REQUEST_TIMEOUT))
}

fn failure(code: RoomSkillFailure) -> RoomSkillOutcome {
    RoomSkillOutcome::Failed { code }
}

fn lease_gone(error: &RoomClientError) -> bool {
    matches!(error, RoomClientError::Http(error) if error.status() == Some(StatusCode::NOT_FOUND))
}

fn uncertain_response(error: &RoomClientError) -> bool {
    error.is_retryable() || matches!(error, RoomClientError::InvalidRoomSkillResponse)
}

fn task_conflict(error: &RoomClientError) -> bool {
    matches!(
        error,
        RoomClientError::InvalidRoomSkillCompletion | RoomClientError::WrongRoomSkillIssuer
    ) || matches!(error, RoomClientError::Http(error)
            if matches!(error.status(), Some(StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY)))
}
