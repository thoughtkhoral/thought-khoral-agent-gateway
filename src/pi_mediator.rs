// SPDX-License-Identifier: Apache-2.0
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::LazyLock,
};

use chrono::{DateTime, Utc};
use jsonschema::Resource;
use reqwest::{Client, Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

use crate::{
    config::pi_room_client_config,
    conversation_validation::{canonical_bytes, parse_json},
    room_client::{RoomClientError, RoomGatewayClient, secure_http_client},
};

const WORKER_ORIGIN: &str = "http://thought-khoral-pi-agent:9093/";
const MAX_INPUT_BYTES: usize = 65_536;
const MAX_RESPONSE_BYTES: usize = 131_072;

static VALIDATORS: LazyLock<HashMap<&'static str, jsonschema::Validator>> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(include_str!(
        "../contracts/room-text-turn-v1/profile.schema.json"
    ))
    .expect("pinned room text-turn schema");
    let id = schema["$id"].as_str().expect("schema ID");
    ["input", "result"]
        .into_iter()
        .map(|name| {
            let validator = jsonschema::draft202012::options()
                .should_validate_formats(true)
                .with_resources(std::iter::once((
                    id.to_owned(),
                    Resource::from_contents(schema.clone()),
                )))
                .build(&json!({"$ref":format!("{id}#/$defs/{name}")}))
                .expect("pinned room text-turn validator");
            (name, validator)
        })
        .collect()
});

#[derive(Error, Debug)]
pub enum PiError {
    #[error("invalid Pi mediator configuration")]
    Configuration,
    #[error("Pi mediator state could not be read or made durable")]
    State(#[from] io::Error),
    #[error("Pi mediator received invalid protocol data")]
    Protocol,
    #[error("Pi broker request failed")]
    Broker(#[from] RoomClientError),
    #[error("Pi worker request failed")]
    Worker(#[from] reqwest::Error),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Claim {
    lease_token: Uuid,
    input: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    claim: Claim,
    attempted: bool,
    result: Option<Value>,
}

impl Claim {
    fn task(&self) -> Result<Uuid, PiError> {
        self.input["taskId"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or(PiError::Protocol)
    }
    fn expires(&self) -> Result<DateTime<Utc>, PiError> {
        self.input["expiresAt"]
            .as_str()
            .and_then(|time| time.parse().ok())
            .ok_or(PiError::Protocol)
    }
    fn validate(&self) -> Result<(), PiError> {
        let input = &self.input;
        if self.lease_token.is_nil()
            || !VALIDATORS["input"].is_valid(input)
            || serde_json::to_vec(input)
                .map_err(|_| PiError::Protocol)?
                .len()
                > MAX_INPUT_BYTES
        {
            return Err(PiError::Protocol);
        }
        self.task()?;
        self.expires()?;
        let entries = input["entries"].as_array().ok_or(PiError::Protocol)?;
        let final_entry = entries.last().ok_or(PiError::Protocol)?;
        if final_entry["sequence"] != input["revision"]
            || final_entry["authorRole"] != "human"
            || final_entry["eventId"] != input["triggerEventId"]
            || final_entry["authorId"] != input["requesterId"]
            || entries
                .windows(2)
                .any(|pair| pair[0]["sequence"].as_u64() >= pair[1]["sequence"].as_u64())
            || entries
                .iter()
                .filter(|entry| entry["eventId"] == input["triggerEventId"])
                .count()
                != 1
        {
            return Err(PiError::Protocol);
        }
        let mut preimage = input.clone();
        preimage
            .as_object_mut()
            .ok_or(PiError::Protocol)?
            .remove("contextDigest");
        let canonical = canonical_bytes(&preimage).map_err(|_| PiError::Protocol)?;
        if input["contextDigest"] != format!("{:x}", Sha256::digest(canonical)) {
            return Err(PiError::Protocol);
        }
        Ok(())
    }
    fn validate_result(&self, result: &Value) -> Result<(), PiError> {
        if !VALIDATORS["result"].is_valid(result)
            || [
                "profileVersion",
                "taskId",
                "roomId",
                "agentId",
                "contextDigest",
            ]
            .into_iter()
            .any(|key| result[key] != self.input[key])
        {
            return Err(PiError::Protocol);
        }
        Ok(())
    }
}

struct Checkpoint {
    directory: PathBuf,
    _lock: File,
}

impl Checkpoint {
    fn open(directory: &Path) -> Result<Self, PiError> {
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(PiError::Configuration);
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(directory.join("mediator.lock"))?;
        // Hold the advisory lock for the lifetime of this mediator process.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self {
            directory: directory.to_owned(),
            _lock: lock,
        })
    }
    fn load(&self) -> Result<Option<Pending>, PiError> {
        use std::io::Read;
        let path = self.directory.join("pending.json");
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(PiError::Protocol);
        }
        let mut bytes = Vec::new();
        file.take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(PiError::Protocol);
        }
        let value = parse_json(&bytes).map_err(|_| PiError::Protocol)?;
        let pending: Pending = serde_json::from_value(value).map_err(|_| PiError::Protocol)?;
        pending.claim.validate()?;
        if let Some(result) = &pending.result {
            pending.claim.validate_result(result)?;
        }
        Ok(Some(pending))
    }
    fn save(&self, pending: &Pending) -> Result<(), PiError> {
        let tmp = self.directory.join(format!(".pending-{}", Uuid::new_v4()));
        let bytes = serde_json::to_vec(pending).map_err(|_| PiError::Protocol)?;
        let written = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, self.directory.join("pending.json"))?;
            File::open(&self.directory)?.sync_all()
        })();
        if written.is_err() {
            let _ = fs::remove_file(tmp);
        }
        Ok(written?)
    }
    fn clear(&self) -> Result<(), PiError> {
        fs::remove_file(self.directory.join("pending.json"))?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

enum Receipt {
    Absent,
    Pending,
    Terminal(Value),
}

pub struct PiMediator {
    broker: RoomGatewayClient,
    worker: Url,
    worker_secret: String,
    http: Client,
    checkpoint: Checkpoint,
}

impl PiMediator {
    pub fn from_env() -> Result<Self, PiError> {
        let setting = |key| std::env::var(key).map_err(|_| PiError::Configuration);
        let broker_secret = setting("THOUGHT_KHORAL_PI_MEDIATOR_CLIENT_SECRET")?;
        let worker_secret = setting("THOUGHT_KHORAL_PI_WORKER_SECRET")?;
        if worker_secret.is_empty() || broker_secret.is_empty() || worker_secret == broker_secret {
            return Err(PiError::Configuration);
        }
        let (origin, credentials) = pi_room_client_config(
            &setting("THOUGHT_KHORAL_ROOM_GATEWAY_ORIGIN")?,
            &setting("THOUGHT_KHORAL_KEYCLOAK_TOKEN_URL")?,
            broker_secret,
        )
        .map_err(|_| PiError::Configuration)?;
        Self::new(
            RoomGatewayClient::with_credentials(origin, credentials)?,
            Url::parse(WORKER_ORIGIN).map_err(|_| PiError::Configuration)?,
            worker_secret,
            Path::new(&setting("THOUGHT_KHORAL_PI_MEDIATOR_STATE_DIR")?),
        )
    }

    fn new(
        broker: RoomGatewayClient,
        worker: Url,
        worker_secret: String,
        directory: &Path,
    ) -> Result<Self, PiError> {
        Ok(Self {
            broker,
            worker,
            worker_secret,
            http: secure_http_client()?,
            checkpoint: Checkpoint::open(directory)?,
        })
    }

    pub async fn tick(&mut self) -> Result<(), PiError> {
        let mut pending = match self.checkpoint.load()? {
            Some(pending) => pending,
            None => {
                let response = self
                    .broker
                    .text_turn_request(Method::POST, "claim", None, None)
                    .await?;
                match response.status() {
                    StatusCode::NO_CONTENT => return Ok(()),
                    StatusCode::OK => {}
                    status if temporary(status) => return Ok(()),
                    _ => return Err(PiError::Protocol),
                }
                let claim: Claim = serde_json::from_value(response_json(response).await?)
                    .map_err(|_| PiError::Protocol)?;
                claim.validate()?;
                let pending = Pending {
                    claim,
                    attempted: false,
                    result: None,
                };
                self.checkpoint.save(&pending)?;
                pending
            }
        };

        if pending.result.is_some() {
            return self.publish(&pending).await;
        }
        let task = pending.claim.task()?;
        if !self.can_dispatch(&pending).await? {
            return Ok(());
        }

        match self.receipt(task).await? {
            Receipt::Terminal(result) => {
                pending.claim.validate_result(&result)?;
                pending.result = Some(result);
                self.checkpoint.save(&pending)?;
                return self.publish(&pending).await;
            }
            Receipt::Pending => return Ok(()),
            Receipt::Absent => {}
        }
        if pending.attempted || pending.claim.expires()? <= Utc::now() {
            return Ok(());
        }
        if !self.can_dispatch(&pending).await? {
            return Ok(());
        }
        // Persist the transition before the HTTP request. A restart could observe
        // either side of an uncertain send and may only poll the worker receipt.
        pending.attempted = true;
        self.checkpoint.save(&pending)?;
        let endpoint = self
            .worker
            .join("v1/turns")
            .map_err(|_| PiError::Configuration)?;
        let sent = self
            .http
            .post(endpoint)
            .bearer_auth(&self.worker_secret)
            .json(&pending.claim.input)
            .send()
            .await;
        let response = match sent {
            Ok(response) if response.status() == StatusCode::OK => response,
            _ => return Ok(()),
        };
        let result = response_json(response).await?;
        pending.claim.validate_result(&result)?;
        pending.result = Some(result);
        self.checkpoint.save(&pending)?;
        self.publish(&pending).await
    }

    async fn can_dispatch(&self, pending: &Pending) -> Result<bool, PiError> {
        let task = pending.claim.task()?;
        let endpoint = format!("tasks/{task}/authority");
        let response = self
            .broker
            .text_turn_request(
                Method::GET,
                &endpoint,
                Some(pending.claim.lease_token),
                None,
            )
            .await?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(true),
            StatusCode::FORBIDDEN | StatusCode::GONE | StatusCode::CONFLICT => {
                self.checkpoint.clear()?;
                Ok(false)
            }
            status if temporary(status) => Ok(false),
            _ => Err(PiError::Protocol),
        }
    }

    async fn receipt(&self, task: Uuid) -> Result<Receipt, PiError> {
        let endpoint = self
            .worker
            .join(&format!("v1/receipts/{task}"))
            .map_err(|_| PiError::Configuration)?;
        let response = self
            .http
            .get(endpoint)
            .bearer_auth(&self.worker_secret)
            .send()
            .await?;
        match response.status() {
            StatusCode::OK => response_json(response).await.map(Receipt::Terminal),
            StatusCode::NOT_FOUND => Ok(Receipt::Absent),
            StatusCode::ACCEPTED | StatusCode::NO_CONTENT => Ok(Receipt::Pending),
            status if temporary(status) => Ok(Receipt::Pending),
            _ => Err(PiError::Protocol),
        }
    }

    async fn publish(&self, pending: &Pending) -> Result<(), PiError> {
        let task = pending.claim.task()?;
        let result = pending.result.as_ref().ok_or(PiError::Protocol)?;
        let endpoint = format!("tasks/{task}/result");
        let response = self
            .broker
            .text_turn_request(
                Method::POST,
                &endpoint,
                Some(pending.claim.lease_token),
                Some(result),
            )
            .await?;
        match response.status() {
            StatusCode::OK => {
                let ack = response_json(response).await?;
                let valid_reply = ack["replyEventId"]
                    .as_str()
                    .is_some_and(|v| v.parse::<Uuid>().is_ok());
                if ack["taskId"] != json!(task)
                    || ack.as_object().is_none_or(|value| value.len() != 2)
                    || (result["status"] == "completed" && !valid_reply)
                    || (result["status"] == "failed"
                        && ack.get("replyEventId") != Some(&Value::Null))
                {
                    return Err(PiError::Protocol);
                }
                self.checkpoint.clear()
            }
            StatusCode::FORBIDDEN | StatusCode::GONE | StatusCode::CONFLICT => {
                self.checkpoint.clear()
            }
            status if temporary(status) => Ok(()),
            _ => Err(PiError::Protocol),
        }
    }
}

fn temporary(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

async fn response_json(mut response: Response) -> Result<Value, PiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(PiError::Protocol);
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_json(&bytes).map_err(|_| PiError::Protocol)
}

#[cfg(test)]
mod tests;
