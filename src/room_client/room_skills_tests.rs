use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, task::JoinHandle};
use url::Url;
use uuid::Uuid;

use super::{
    RoomGatewayClient,
    room_skills::{DelegationReceipt, RoomSkillOutcome},
};
use crate::conversation_validation::canonical_bytes;

#[cfg(all(unix, feature = "reference-agent-server"))]
#[tokio::test]
async fn reference_a2a_worker_cites_the_delegated_brief_after_restart() {
    use crate::{
        reference_agent::{REFERENCE_AGENT_ID, local_router, local_router_with_room_skills},
        reference_room_skills::ReferenceRoomSkillWorker,
        room_skill_dispatcher::{
            RoomSkillDispatcher, RoomSkillWorker, WorkerBinding, WorkerReceipt,
        },
    };
    use std::os::unix::fs::DirBuilderExt;

    async fn serve(app: Router) -> (std::net::SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        (
            address,
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        )
    }

    let mut claim = summary_claim();
    let source = id(&claim["packet"]["input"]);
    claim["packet"]["agentId"] = json!(REFERENCE_AGENT_ID);
    claim["packet"]["parentTaskId"] = json!(Uuid::new_v4());
    claim["packet"]["delegationRequestId"] = json!(Uuid::new_v4());
    claim["packet"]["sourceEventId"] = json!(source);
    claim["packet"]["events"][0]["payload"]["text"] = json!("Fixture marker is β37-62.");
    sign(&mut claim);
    let wire_claim = claim;
    let broker = Fixture::start(vec![reply(wire_claim.clone())]).await;
    let claim = broker
        .client
        .claim_room_skill(REFERENCE_AGENT_ID)
        .await
        .unwrap()
        .unwrap();
    let packet = claim.packet();
    let binding = WorkerBinding::from_packet(packet).unwrap();
    let directory = std::env::temp_dir().join(format!("reference-agent-test-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let secret = "reference-room-skill-test-secret";
    let (legacy, legacy_server) = serve(local_router(secret)).await;
    assert!(
        ReferenceRoomSkillWorker::with_endpoint(secret, legacy)
            .unwrap()
            .require_ready()
            .await
            .is_err()
    );
    legacy_server.abort();

    let (endpoint, server) =
        serve(local_router_with_room_skills(secret, &directory).unwrap()).await;
    let unauthorized = ReferenceRoomSkillWorker::with_endpoint("wrong-secret", endpoint).unwrap();
    assert!(unauthorized.require_ready().await.is_err());
    let worker = ReferenceRoomSkillWorker::with_endpoint(secret, endpoint).unwrap();
    worker.require_ready().await.unwrap();
    assert!(matches!(
        worker.receipt(&binding).await.unwrap(),
        WorkerReceipt::Absent
    ));
    let WorkerReceipt::Terminal(returned, outcome) = worker.start(&binding, packet).await.unwrap()
    else {
        panic!("expected a Reference Agent A2A terminal response");
    };
    assert_eq!(returned, binding);
    let outcome = serde_json::to_value(outcome).unwrap();
    assert_eq!(outcome["status"], "succeeded");
    assert!(outcome["text"].as_str().unwrap().contains("β37-62"));
    assert_eq!(outcome["citations"], json!([source]));
    assert!(outcome.get("delegation").is_none());
    assert!(!worker.accepts_outcome(
        packet,
        &RoomSkillOutcome::Succeeded {
            text: "Unbound summary".into(),
            citations: vec![source],
            delegation: None,
        }
    ));
    drop(worker);
    drop(unauthorized);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    let (endpoint, server) =
        serve(local_router_with_room_skills(secret, &directory).unwrap()).await;
    let restarted = ReferenceRoomSkillWorker::with_endpoint(secret, endpoint).unwrap();
    let WorkerReceipt::Terminal(returned, saved) = restarted.receipt(&binding).await.unwrap()
    else {
        panic!("expected the durable child receipt after restart");
    };
    assert_eq!(returned, binding);
    assert_eq!(serde_json::to_value(saved).unwrap(), outcome);
    let event_id = Uuid::new_v4();
    let room = Fixture::start(vec![
        reply(wire_claim),
        reply(json!({"taskId": binding.task_id, "eventId": event_id})),
    ])
    .await;
    let dispatch_dir = directory.join("dispatch");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dispatch_dir)
        .unwrap();
    let mut dispatcher = RoomSkillDispatcher::new(
        RoomGatewayClient::with_fixture_token(room.origin.clone(), "fixture-workload"),
        restarted,
        &dispatch_dir,
    )
    .unwrap();
    assert_eq!(dispatcher.tick().await.unwrap().unwrap().event_id, event_id);
    {
        let requests = room.records.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].path.ends_with("/complete"));
        assert_eq!(requests[1].body["outcome"], outcome);
    }
    drop(dispatcher);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn brief_worker_binds_delegation_and_recovers_the_receipt_after_restart() {
    use crate::{
        brief_agent::{BriefAgentWorker, brief_agent_router},
        room_skill_dispatcher::{
            RoomSkillDispatcher, RoomSkillWorker, WorkerBinding, WorkerReceipt,
        },
    };
    use std::os::unix::fs::DirBuilderExt;

    let mut claim = summary_claim();
    claim["packet"]["skillId"] = json!("request-summary");
    sign(&mut claim);
    let mut publication = claim.clone();
    publication["packet"]["taskId"] = json!(Uuid::new_v4());
    publication["packet"]["skillId"] = json!("publish-brief");
    publication["packet"]["input"] = json!("Fixture published by the Brief Agent λ");
    publication["packet"]["events"] = json!([]);
    sign(&mut publication);
    let agent = id(&claim["packet"]["agentId"]);
    let source = id(&claim["packet"]["input"]);
    let target = Uuid::new_v4();
    let broker = Fixture::start(vec![reply(claim.clone()), reply(publication)]).await;
    let claimed = broker
        .client
        .claim_room_skill(agent)
        .await
        .unwrap()
        .unwrap();
    let publication = broker
        .client
        .claim_room_skill(agent)
        .await
        .unwrap()
        .unwrap();
    let packet = claimed.packet();
    let binding = WorkerBinding::from_packet(packet).unwrap();
    let publish_binding = WorkerBinding::from_packet(publication.packet()).unwrap();
    let directory = std::env::temp_dir().join(format!("brief-agent-test-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let secret = "brief-test-secret";
    let router = || brief_agent_router(agent, target, secret, &directory).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let app = router();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = BriefAgentWorker::with_endpoint(agent, secret, endpoint).unwrap();
    let unauthorized =
        BriefAgentWorker::with_endpoint(agent, "incorrect-secret", endpoint).unwrap();
    assert!(unauthorized.start(&binding, packet).await.is_err());
    assert!(matches!(
        client.receipt(&binding).await.unwrap(),
        WorkerReceipt::Absent
    ));
    assert!(client.start(&publish_binding, packet).await.is_err());
    assert!(client.start(&binding, publication.packet()).await.is_err());
    let WorkerReceipt::Terminal(published, result) = client
        .start(&publish_binding, publication.packet())
        .await
        .unwrap()
    else {
        panic!("expected a terminal publication receipt");
    };
    assert_eq!(published, publish_binding);
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({
            "status": "succeeded", "text": "Fixture published by the Brief Agent λ", "citations": []
        })
    );
    let WorkerReceipt::Terminal(returned, result) = client.start(&binding, packet).await.unwrap()
    else {
        panic!("expected a terminal delegation receipt");
    };
    assert_eq!(returned, binding);
    let result = serde_json::to_value(result).unwrap();
    assert_eq!(result["citations"], json!([source]));
    assert_eq!(result["delegation"]["targetAgentId"], json!(target));
    assert_eq!(result["delegation"]["skillId"], "summarize-context");
    assert_eq!(result["delegation"]["sourceEventId"], json!(source));
    assert!(!id(&result["delegation"]["requestId"]).is_nil());

    drop(client);
    drop(unauthorized);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let app = router();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = BriefAgentWorker::with_endpoint(agent, secret, endpoint).unwrap();
    let WorkerReceipt::Terminal(returned, recovered) = client.receipt(&binding).await.unwrap()
    else {
        panic!("expected a saved terminal receipt");
    };
    assert_eq!(returned, binding);
    assert_eq!(serde_json::to_value(recovered).unwrap(), result);
    let mismatched = WorkerBinding {
        input_digest: "0".repeat(64),
        ..binding.clone()
    };
    assert!(client.receipt(&mismatched).await.is_err());

    let denied = json!({
        "taskId": binding.task_id, "eventId": Uuid::new_v4(),
        "delegation": {"status": "denied", "code": "delegation_denied"}
    });
    let broker = Fixture::start(vec![reply(claim), reply(denied)]).await;
    let dispatch_state = directory.join("dispatch");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dispatch_state)
        .unwrap();
    let mut dispatcher = RoomSkillDispatcher::new(
        RoomGatewayClient::with_fixture_token(broker.origin.clone(), "fixture-workload"),
        client,
        &dispatch_state,
    )
    .unwrap();
    let receipt = dispatcher.tick().await.unwrap().unwrap();
    assert_eq!(receipt.task_id, binding.task_id);
    assert_eq!(
        receipt.delegation,
        Some(DelegationReceipt::Denied {
            code: super::room_skills::DelegationDenial::DelegationDenied,
        })
    );
    {
        let observed = broker.records.lock().unwrap();
        assert_eq!(observed.len(), 2);
        assert!(observed[1].path.ends_with("/complete"));
        assert_eq!(observed[1].body["outcome"], result);
    }
    drop(dispatcher);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn brief_adapter_rejects_receipts_from_another_execution() {
    use crate::{
        brief_agent::BriefAgentWorker,
        room_skill_dispatcher::{RoomSkillWorker, WorkerBinding},
    };

    let mut claim = summary_claim();
    claim["packet"]["skillId"] = json!("request-summary");
    sign(&mut claim);
    let agent = id(&claim["packet"]["agentId"]);
    let lease = claim["leaseToken"].clone();
    let broker = Fixture::start(vec![reply(claim)]).await;
    let claimed = broker
        .client
        .claim_room_skill(agent)
        .await
        .unwrap()
        .unwrap();
    let packet = claimed.packet();
    let binding = WorkerBinding::from_packet(packet).unwrap();
    let wrong_task = WorkerBinding {
        task_id: Uuid::new_v4(),
        ..binding.clone()
    };
    let wrong_agent = WorkerBinding {
        agent_id: Uuid::new_v4(),
        ..binding.clone()
    };
    let wrong_digest = WorkerBinding {
        input_digest: "0".repeat(64),
        ..binding.clone()
    };
    let fixture = Fixture::start(
        [wrong_task, wrong_agent, wrong_digest]
            .into_iter()
            .map(|binding| {
                reply(json!({
                    "binding": binding, "outcome": {"status": "failed", "code": "execution_failed"}
                }))
            })
            .collect(),
    )
    .await;
    let endpoint = format!("127.0.0.1:{}", fixture.origin.port().unwrap())
        .parse()
        .unwrap();
    let client = BriefAgentWorker::with_endpoint(agent, "brief-test-secret", endpoint).unwrap();
    assert!(client.start(&binding, packet).await.is_err());
    assert!(client.receipt(&binding).await.is_err());
    assert!(client.receipt(&binding).await.is_err());
    let observed = fixture.records.lock().unwrap();
    assert_eq!(observed.len(), 3);
    assert_eq!(
        observed[0].headers["authorization"],
        "Bearer brief-test-secret"
    );
    assert!(
        !observed[0]
            .headers
            .contains_key("x-thought-khoral-lease-token")
    );
    assert!(
        !observed[0]
            .body
            .to_string()
            .contains(lease.as_str().unwrap())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn dispatcher_recovers_worker_and_broker_responses_without_starting_twice() {
    use super::room_skills::{RoomSkill, RoomSkillPacket};
    use crate::room_skill_dispatcher::{
        RoomSkillDispatcher, RoomSkillWorker, WorkerBinding, WorkerReceipt, WorkerUnavailable,
    };
    use async_trait::async_trait;
    use std::{
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct Worker {
        agent: Uuid,
        starts: Arc<AtomicUsize>,
        lookups: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl RoomSkillWorker for Worker {
        fn agent_id(&self) -> Uuid {
            self.agent
        }
        fn supports(&self, skill: RoomSkill) -> bool {
            skill == RoomSkill::SummarizeContext
        }
        async fn receipt(
            &self,
            binding: &WorkerBinding,
        ) -> Result<WorkerReceipt, WorkerUnavailable> {
            if self.lookups.fetch_add(1, Ordering::SeqCst) < 2 {
                return Ok(WorkerReceipt::Absent);
            }
            Ok(WorkerReceipt::Terminal(
                binding.clone(),
                RoomSkillOutcome::Succeeded {
                    text: "Recovered result".into(),
                    citations: vec![],
                    delegation: None,
                },
            ))
        }
        async fn start(
            &self,
            binding: &WorkerBinding,
            packet: &RoomSkillPacket,
        ) -> Result<WorkerReceipt, WorkerUnavailable> {
            assert_eq!(binding.task_id, packet.task_id);
            assert_eq!(binding.agent_id, self.agent);
            self.starts.fetch_add(1, Ordering::SeqCst);
            Err(WorkerUnavailable)
        }
    }

    let claim = summary_claim();
    let mut renewed = claim.clone();
    let issued_at: chrono::DateTime<Utc> =
        serde_json::from_value(claim["packet"]["issuedAt"].clone()).unwrap();
    let renewed_at = issued_at + Duration::milliseconds(1);
    renewed["leaseToken"] = json!(Uuid::new_v4());
    renewed["packet"]["issuedAt"] = json!(renewed_at);
    renewed["packet"]["expiresAt"] = json!(renewed_at + Duration::minutes(5));
    sign(&mut renewed);
    let task = id(&claim["packet"]["taskId"]);
    let fixture = Fixture::start(vec![
        reply(claim.clone()),
        reply(claim.clone()),
        reply(claim.clone()),
        StatusCode::NO_CONTENT.into_response(),
        reply(claim.clone()),
        StatusCode::SERVICE_UNAVAILABLE.into_response(),
        StatusCode::NO_CONTENT.into_response(),
        StatusCode::NOT_FOUND.into_response(),
        reply(renewed.clone()),
        reply(json!({"taskId": task, "eventId": Uuid::new_v4()})),
    ])
    .await;
    let worker = Worker {
        agent: id(&claim["packet"]["agentId"]),
        starts: Arc::new(AtomicUsize::new(0)),
        lookups: Arc::new(AtomicUsize::new(0)),
    };
    let state = std::env::temp_dir().join(format!("room-skill-dispatch-test-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&state)
        .unwrap();
    let corrupt_task = Uuid::new_v4();
    let corrupt = state.join(format!("{corrupt_task}.json"));
    let abandoned = state.join(format!(".pending-{}", Uuid::new_v4()));
    for path in [&corrupt, &abandoned] {
        std::fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap()
            .write_all(b"{")
            .unwrap();
    }
    let dispatcher = || {
        RoomSkillDispatcher::new(
            RoomGatewayClient::with_fixture_token(fixture.origin.clone(), "fixture-workload"),
            worker.clone(),
            &state,
        )
        .unwrap()
    };

    let mut first = dispatcher();
    assert!(
        RoomSkillDispatcher::new(
            RoomGatewayClient::with_fixture_token(fixture.origin.clone(), "fixture-workload"),
            worker.clone(),
            &state,
        )
        .is_err()
    );
    assert!(first.tick().await.unwrap().is_none());
    assert!(!abandoned.exists());
    assert!(!corrupt.exists());
    assert!(state.join(format!("{corrupt_task}.blocked")).is_file());
    drop(first);
    let mut second = dispatcher();
    assert!(second.tick().await.unwrap().is_none());
    drop(second);
    let mut third = dispatcher();
    assert!(third.tick().await.unwrap().is_none());
    drop(third);
    let mut fourth = dispatcher();
    assert_eq!(fourth.tick().await.unwrap().unwrap().task_id, task);
    assert_eq!(worker.starts.load(Ordering::SeqCst), 1);
    let observed = fixture.records.lock().unwrap();
    let submissions: Vec<_> = observed
        .iter()
        .filter(|record| record.path.ends_with("/complete"))
        .collect();
    assert_eq!(submissions.len(), 3);
    assert_eq!(submissions[0].body, submissions[1].body);
    assert_eq!(
        submissions[2].body["updateId"],
        submissions[0].body["updateId"]
    );
    assert_eq!(
        submissions[2].body["outcome"],
        submissions[0].body["outcome"]
    );
    assert_eq!(
        submissions[2].body["contextDigest"],
        renewed["packet"]["canonicalSha256"]
    );
    assert_eq!(
        submissions[2].headers["x-thought-khoral-lease-token"],
        renewed["leaseToken"].as_str().unwrap()
    );
    assert!(!state.join(format!("{task}.json")).exists());
    drop(fourth);
    std::fs::remove_dir_all(&state).unwrap();
}

#[test]
fn v2_schema_pin_matches_the_reviewed_release_manifest() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts/n2n.room.v2");
    let bytes = std::fs::read(root.join("lock.json")).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        "3fb62863839ee1eb57cbf68ad44e54a5102d23a601051e9c4c7a5a0d875e9d4a"
    );
    let lock: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(lock["tag"], "n2n-room-v2.0.0");
    assert_eq!(lock["commit"], "dc62294477dbcb0dfc6ad671911db7269d59c08a");
    for (path, expected) in lock["files"].as_object().unwrap() {
        let bytes = std::fs::read(root.join(path)).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            expected.as_str().unwrap(),
            "{path}"
        );
    }
}

struct RequestRecord {
    method: String,
    path: String,
    headers: HeaderMap,
    body: Value,
}

type Records = Arc<Mutex<Vec<RequestRecord>>>;
type MockState = (Arc<Mutex<VecDeque<Response>>>, Records);

struct Fixture {
    origin: Url,
    client: RoomGatewayClient,
    records: Records,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(responses: Vec<Response>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let records = Records::default();
        let router = Router::new()
            .fallback(record_request)
            .with_state((Arc::new(Mutex::new(responses.into())), records.clone()));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            client: RoomGatewayClient::with_fixture_token(origin.clone(), "fixture-workload"),
            origin,
            records,
            server,
        }
    }
}

#[tokio::test]
async fn saved_completion_recovers_against_its_issuer_after_a_client_restart() {
    use super::room_skills::RoomSkillCompletion;

    let claim = summary_claim();
    let packet = &claim["packet"];
    let task = id(&packet["taskId"]);
    let fixture = Fixture::start(vec![
        reply(claim.clone()),
        reply(json!({"taskId": task, "eventId": Uuid::new_v4()})),
    ])
    .await;
    let claimed = fixture
        .client
        .claim_room_skill(id(&packet["agentId"]))
        .await
        .unwrap()
        .unwrap();
    let outcome = RoomSkillOutcome::Succeeded {
        text: "Saved summary".into(),
        citations: vec![id(&packet["input"])],
        delegation: None,
    };
    let stored =
        serde_json::to_vec(&claimed.prepare_completion(Uuid::new_v4(), outcome).unwrap()).unwrap();
    let recovered: RoomSkillCompletion = serde_json::from_slice(&stored).unwrap();
    drop(claimed);
    let restarted = RoomGatewayClient::with_fixture_token(fixture.origin.clone(), "fresh-workload");
    let other = Fixture::start(vec![StatusCode::FORBIDDEN.into_response()]).await;
    assert!(
        other
            .client
            .submit_room_skill_completion(&recovered)
            .await
            .is_err()
    );
    assert!(other.records.lock().unwrap().is_empty());
    let receipt = restarted
        .submit_room_skill_completion(&recovered)
        .await
        .unwrap();
    assert_eq!(receipt.task_id, task);
    let observed = fixture.records.lock().unwrap();
    assert_eq!(
        observed[1].headers["authorization"],
        "Bearer fresh-workload"
    );
    assert_eq!(
        observed[1].headers["x-thought-khoral-lease-token"],
        claim["leaseToken"].as_str().unwrap()
    );
    assert!(observed[1].body.get("leaseToken").is_none());
    assert!(observed[1].body.get("issuer").is_none());
}

#[tokio::test]
async fn live_claim_stays_bound_to_its_gateway_and_accepts_canonical_nil_delegation_id() {
    let mut claim = summary_claim();
    claim["packet"]["parentTaskId"] = json!(Uuid::new_v4());
    claim["packet"]["delegationRequestId"] = json!(Uuid::nil());
    claim["packet"]["sourceEventId"] = claim["packet"]["input"].clone();
    sign(&mut claim);
    let fixture = Fixture::start(vec![reply(claim.clone())]).await;
    let other = Fixture::start(vec![StatusCode::FORBIDDEN.into_response()]).await;
    let claimed = fixture
        .client
        .claim_room_skill(id(&claim["packet"]["agentId"]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.packet().delegation_request_id, Some(Uuid::nil()));
    assert!(
        other
            .client
            .refresh_room_skill_context(&claimed)
            .await
            .is_err()
    );
    assert!(other.records.lock().unwrap().is_empty());
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn record_request(State((responses, records)): State<MockState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 128 * 1024).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    records.lock().unwrap().push(RequestRecord {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        headers: parts.headers,
        body,
    });
    responses.lock().unwrap().pop_front().unwrap()
}

fn reply(value: Value) -> Response {
    axum::Json(value).into_response()
}

fn id(value: &Value) -> Uuid {
    value.as_str().unwrap().parse().unwrap()
}

fn sign(claim: &mut Value) {
    let packet = claim["packet"].as_object_mut().unwrap();
    packet.remove("canonicalSha256");
    let bytes = canonical_bytes(&Value::Object(packet.clone())).unwrap();
    packet.insert(
        "canonicalSha256".to_owned(),
        json!(format!("{:x}", Sha256::digest(bytes))),
    );
}

fn summary_claim() -> Value {
    let now = Utc::now() - Duration::seconds(1);
    let agent = Uuid::new_v4();
    let source = Uuid::new_v4();
    let room = Uuid::new_v4();
    let event = Uuid::new_v4();
    let mut claim = json!({
        "leaseToken": Uuid::new_v4(),
        "packet": {
            "taskId": Uuid::new_v4(), "roomId": room, "requesterId": Uuid::new_v4(),
            "agentId": agent, "skillId": "summarize-context", "input": event.to_string(),
            "contextRevision": 4, "issuedAt": now, "expiresAt": now + Duration::minutes(5),
            "events": [{
                "contractVersion": "n2n.room.v2", "requestId": Uuid::new_v4(), "roomId": room,
                "occurredAt": now, "sequence": 2, "eventId": event, "eventType": "agent.skill.succeeded",
                "actor": {"id": source, "role": "agent"},
                "payload": {"taskId": Uuid::new_v4(), "agentId": source, "skillId": "publish-brief",
                    "text": "Fixture brief λ", "citations": []}
            }]
        }
    });
    sign(&mut claim);
    claim
}

#[tokio::test]
async fn v2_client_binds_workload_lease_and_completion_and_checks_the_receipt() {
    let claim = summary_claim();
    let packet = &claim["packet"];
    let task = id(&packet["taskId"]);
    let terminal = Uuid::new_v4();
    let update_id = Uuid::new_v4();
    let fixture = Fixture::start(vec![
        reply(claim.clone()),
        reply(claim.clone()),
        reply(json!({"taskId": task, "eventId": terminal})),
        StatusCode::NO_CONTENT.into_response(),
    ])
    .await;
    let agent = id(&packet["agentId"]);
    let claimed = fixture
        .client
        .claim_room_skill(agent)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.packet().task_id, task);
    assert_eq!(
        claimed.packet().events,
        packet["events"].as_array().unwrap().to_owned()
    );
    fixture
        .client
        .refresh_room_skill_context(&claimed)
        .await
        .unwrap();
    let outcome = RoomSkillOutcome::Succeeded {
        text: "Summary".into(),
        citations: vec![id(&packet["input"])],
        delegation: None,
    };
    let receipt = fixture
        .client
        .complete_room_skill(&claimed, update_id, &outcome)
        .await
        .unwrap();
    assert_eq!(
        (receipt.task_id, receipt.event_id, receipt.delegation),
        (task, terminal, None)
    );
    assert!(
        fixture
            .client
            .claim_room_skill(agent)
            .await
            .unwrap()
            .is_none()
    );

    let observed = fixture.records.lock().unwrap();
    assert_eq!(
        observed[0].path,
        format!("/internal/v2/room-skill-tasks/claim/{agent}")
    );
    assert_eq!(observed[0].method, "POST");
    assert!(
        observed[0]
            .headers
            .get("x-thought-khoral-lease-token")
            .is_none()
    );
    assert_eq!(
        observed[1].path,
        format!("/internal/v2/room-skill-tasks/{task}/context")
    );
    assert_eq!(observed[1].method, "GET");
    assert_eq!(
        observed[2].path,
        format!("/internal/v2/room-skill-tasks/{task}/complete")
    );
    assert_eq!(observed[2].method, "POST");
    for request in observed.iter() {
        assert_eq!(request.headers["authorization"], "Bearer fixture-workload");
    }
    for request in &observed[1..3] {
        assert_eq!(
            request.headers["x-thought-khoral-lease-token"],
            claim["leaseToken"].as_str().unwrap()
        );
    }
    assert_eq!(
        observed[2].body,
        json!({
            "updateId": update_id, "taskId": packet["taskId"], "roomId": packet["roomId"],
            "agentId": packet["agentId"], "contextRevision": packet["contextRevision"],
            "contextDigest": packet["canonicalSha256"],
            "outcome": {"status": "succeeded", "text": "Summary", "citations": [packet["input"]]}
        })
    );
}

#[tokio::test]
async fn v2_client_rejects_unbound_or_oversized_claims_before_worker_use() {
    let good = summary_claim();
    let agent = id(&good["packet"]["agentId"]);
    let mut tampered = good.clone();
    tampered["packet"]["events"][0]["payload"]["text"] = json!("Tampered");
    let mut foreign = good.clone();
    foreign["packet"]["events"][0]["roomId"] = json!(Uuid::new_v4());
    sign(&mut foreign);
    let mut hidden = good.clone();
    hidden["packet"]["events"][0]["payload"]["audienceIds"] = json!([Uuid::new_v4()]);
    sign(&mut hidden);
    let mut late = good.clone();
    late["packet"]["events"][0]["sequence"] = json!(5);
    sign(&mut late);
    let mut other_agent = good.clone();
    other_agent["packet"]["agentId"] = json!(Uuid::new_v4());
    sign(&mut other_agent);
    let mut expired = good.clone();
    let now = Utc::now();
    expired["packet"]["issuedAt"] = json!(now - Duration::minutes(6));
    expired["packet"]["expiresAt"] = json!(now - Duration::minutes(1));
    sign(&mut expired);
    let mut partial_link = good.clone();
    partial_link["packet"]["parentTaskId"] = json!(Uuid::new_v4());
    sign(&mut partial_link);
    let large = Response::new(Body::from(vec![b' '; 140 * 1024]));
    let fixture = Fixture::start(vec![
        reply(tampered),
        reply(foreign),
        reply(hidden),
        reply(late),
        reply(other_agent),
        reply(expired),
        reply(partial_link),
        large,
        StatusCode::FOUND.into_response(),
    ])
    .await;
    for _ in 0..9 {
        let error = fixture.client.claim_room_skill(agent).await.err().unwrap();
        assert!(!error.is_retryable());
    }
}

#[tokio::test]
async fn v2_client_rejects_replaced_lease_and_completion_receipt_with_wrong_task() {
    let claim = summary_claim();
    let packet = &claim["packet"];
    let agent = id(&packet["agentId"]);
    let mut different_lease = claim.clone();
    different_lease["leaseToken"] = json!(Uuid::new_v4());
    let fixture = Fixture::start(vec![
        reply(claim.clone()),
        reply(different_lease),
        reply(json!({"taskId": Uuid::new_v4(), "eventId": Uuid::new_v4()})),
    ])
    .await;
    let claimed = fixture
        .client
        .claim_room_skill(agent)
        .await
        .unwrap()
        .unwrap();
    assert!(
        fixture
            .client
            .refresh_room_skill_context(&claimed)
            .await
            .is_err()
    );
    let outcome = RoomSkillOutcome::Succeeded {
        text: "Summary".into(),
        citations: vec![id(&packet["input"])],
        delegation: None,
    };
    assert!(
        fixture
            .client
            .complete_room_skill(&claimed, Uuid::new_v4(), &outcome)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn v2_client_sends_the_pinned_delegation_and_reads_the_child_receipt() {
    use super::room_skills::DelegationRequest;
    let mut claim = summary_claim();
    claim["packet"]["skillId"] = json!("request-summary");
    sign(&mut claim);
    let packet = &claim["packet"];
    let child = Uuid::new_v4();
    let fixture = Fixture::start(vec![
        reply(claim.clone()),
        reply(
            json!({"taskId": packet["taskId"], "eventId": Uuid::new_v4(),
            "delegation": {"status": "accepted", "taskId": child}}),
        ),
    ])
    .await;
    let claimed = fixture
        .client
        .claim_room_skill(id(&packet["agentId"]))
        .await
        .unwrap()
        .unwrap();
    let request =
        DelegationRequest::summarize(Uuid::new_v4(), Uuid::new_v4(), id(&packet["input"]));
    let outcome = RoomSkillOutcome::Succeeded {
        text: "Requesting a summary".into(),
        citations: vec![],
        delegation: Some(request.clone()),
    };
    let receipt = fixture
        .client
        .complete_room_skill(&claimed, Uuid::new_v4(), &outcome)
        .await
        .unwrap();
    assert_eq!(
        receipt.delegation,
        Some(DelegationReceipt::Accepted { task_id: child })
    );
    assert_eq!(
        fixture.records.lock().unwrap()[1].body["outcome"]["delegation"],
        json!(request)
    );
}
