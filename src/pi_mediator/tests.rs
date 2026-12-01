use super::{PiMediator, RoomGatewayClient, canonical_bytes};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

#[derive(Clone)]
struct Fixture {
    claim: Value,
    result: Value,
    retains_receipt: bool,
    authority: Arc<AtomicBool>,
    claimed: Arc<AtomicBool>,
    invocations: Arc<AtomicUsize>,
    completions: Arc<AtomicUsize>,
}

async fn claim(State(fixture): State<Fixture>, headers: HeaderMap) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-workload-token");
    if fixture.claimed.swap(true, Ordering::SeqCst) {
        return StatusCode::NO_CONTENT.into_response();
    }
    Json(fixture.claim).into_response()
}
async fn authority(State(fixture): State<Fixture>, headers: HeaderMap) -> StatusCode {
    assert_eq!(headers["authorization"], "Bearer fixture-workload-token");
    assert_eq!(
        headers["x-thought-khoral-lease-token"].to_str().unwrap(),
        fixture.claim["leaseToken"].as_str().unwrap()
    );
    if fixture.authority.load(Ordering::SeqCst) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::GONE
    }
}
async fn complete(
    State(fixture): State<Fixture>,
    headers: HeaderMap,
    Json(result): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-workload-token");
    assert_eq!(result, fixture.result);
    if fixture.completions.fetch_add(1, Ordering::SeqCst) == 0 {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let reply_id = if result["status"] == "completed" {
        result["taskId"].clone()
    } else {
        Value::Null
    };
    Json(json!({"taskId":result["taskId"], "replyEventId":reply_id})).into_response()
}
async fn invoke(
    State(fixture): State<Fixture>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> StatusCode {
    assert_eq!(headers["authorization"], "Bearer fixture-worker-key");
    assert_eq!(input, fixture.claim["input"]);
    fixture.invocations.fetch_add(1, Ordering::SeqCst);
    // Simulates a worker accepting the request and losing its immediate response.
    StatusCode::SERVICE_UNAVAILABLE
}
async fn receipt(State(fixture): State<Fixture>, headers: HeaderMap) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-worker-key");
    if !fixture.retains_receipt || fixture.invocations.load(Ordering::SeqCst) == 0 {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(fixture.result).into_response()
}

#[tokio::test]
async fn recovers_worker_receipt_and_retries_broker_ack_without_another_invocation() {
    verify_recovery(true, false).await;
}

#[tokio::test]
async fn forwards_a_bound_normalized_failure_without_a_reply_id() {
    verify_recovery(true, true).await;
}

#[tokio::test]
async fn a_missing_receipt_after_uncertain_delivery_does_not_resend() {
    verify_recovery(false, false).await;
}

async fn verify_recovery(retains_receipt: bool, failed: bool) {
    let task = Uuid::new_v4();
    let room = Uuid::new_v4();
    let requester = Uuid::new_v4();
    let trigger = Uuid::new_v4();
    let profile = "thought-khoral.room-text-turn.v1";
    let agent = "74686f75-6768-746b-686f-72616c000005";
    let mut input = json!({"profileVersion":profile,"taskId":task,"roomId":room,"agentId":agent,
        "requesterId":requester,"triggerEventId":trigger,"expiresAt":Utc::now()+Duration::seconds(90),
        "revision":1,"entries":[{"eventId":trigger,"sequence":1,"authorId":requester,"authorRole":"human","text":"Public synthetic message"}],"decisions":[]});
    let digest = format!("{:x}", Sha256::digest(canonical_bytes(&input).unwrap()));
    input["contextDigest"] = json!(digest);
    let mut result = json!({"profileVersion":profile,"taskId":task,"roomId":room,"agentId":agent,
        "contextDigest":digest});
    if failed {
        result["status"] = json!("failed");
        result["code"] = json!("interrupted");
    } else {
        result["status"] = json!("completed");
        result["text"] = json!("Pi fixture reply");
    }
    let state = Fixture {
        retains_receipt,
        claim: json!({"leaseToken":Uuid::new_v4(),"input":input}),
        result,
        authority: Arc::new(AtomicBool::new(true)),
        claimed: Default::default(),
        invocations: Default::default(),
        completions: Default::default(),
    };
    let broker = Router::new()
        .route("/internal/room-text-turns/v1/claim", post(claim))
        .route(
            "/internal/room-text-turns/v1/tasks/{task}/authority",
            get(authority),
        )
        .route(
            "/internal/room-text-turns/v1/tasks/{task}/result",
            post(complete),
        )
        .with_state(state.clone());
    let worker = Router::new()
        .route("/v1/turns", post(invoke))
        .route("/v1/receipts/{task}", get(receipt))
        .with_state(state.clone());
    let mut servers = vec![];
    let mut endpoints = vec![];
    for app in [broker, worker] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        endpoints.push(Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    let directory = std::env::temp_dir().join(format!("pi-mediator-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let open = || {
        PiMediator::new(
            RoomGatewayClient::with_fixture_token(endpoints[0].clone(), "fixture-workload-token"),
            endpoints[1].clone(),
            "fixture-worker-key".into(),
            &directory,
        )
        .unwrap()
    };
    let mut first = open();
    first.tick().await.unwrap();
    assert_eq!(state.invocations.load(Ordering::SeqCst), 1);
    drop(first);
    let mut restarted = open();
    restarted.tick().await.unwrap();
    if !retains_receipt {
        assert!(directory.join("pending.json").is_file());
        state.authority.store(false, Ordering::SeqCst);
    }
    restarted.tick().await.unwrap();
    assert_eq!(state.invocations.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.completions.load(Ordering::SeqCst),
        if retains_receipt { 2 } else { 0 }
    );
    assert!(!directory.join("pending.json").exists());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
    for server in servers {
        server.abort();
    }
}

use std::os::unix::fs::DirBuilderExt;

/// Drive the production dispatcher against the external disposable broker and worker.
#[tokio::test]
#[ignore = "requires the platform's disposable Pi room fixture"]
async fn run_platform_room_fixture() {
    let path = std::env::var_os("THOUGHT_KHORAL_PI_FIXTURE_FILE").unwrap();
    let file = std::fs::File::open(path).unwrap();
    let fixture: Value = serde_json::from_reader(file).unwrap();
    let endpoint = |field| {
        let url = Url::parse(fixture[field].as_str().unwrap()).unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert_eq!(url.path(), "/");
        assert!(url.username().is_empty() && url.password().is_none());
        url
    };
    let broker = RoomGatewayClient::with_fixture_token(
        endpoint("broker"),
        fixture["workloadToken"].as_str().unwrap(),
    );
    let mut mediator = PiMediator::new(
        broker,
        endpoint("worker"),
        fixture["workerSecret"].as_str().unwrap().to_owned(),
        std::path::Path::new(fixture["stateDir"].as_str().unwrap()),
    )
    .unwrap();
    let stop = std::path::Path::new(fixture["stop"].as_str().unwrap());
    let seconds = fixture["timeoutSeconds"]
        .as_u64()
        .unwrap_or(45)
        .clamp(1, 225);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while !stop.is_file() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "platform fixture did not finish"
        );
        mediator.tick().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
