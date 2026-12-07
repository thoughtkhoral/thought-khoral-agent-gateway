use std::collections::BTreeMap;

use thought_khoral_agent_gateway::GatewayConfig;

#[cfg(unix)]
#[test]
fn room_skills_startup_requires_distinct_workers_and_state() {
    let mut environment = test_env("http://127.0.0.1:9090", "allowed.example");
    assert!(
        GatewayConfig::parse(environment.clone())
            .unwrap()
            .room_skills()
            .is_none()
    );
    environment.insert("THOUGHT_KHORAL_ROOM_SKILLS_ENABLED".into(), "true".into());
    assert!(GatewayConfig::parse(environment.clone()).is_err());
    for (name, value) in [
        ("BRIEF_AGENT_ID", "da825da3-8903-4743-a09f-b9ce0388c4fc"),
        (
            "BRIEF_AGENT_INBOUND_SECRET",
            "test-brief-agent-inbound-secret",
        ),
        ("BRIEF_DISPATCH_STATE_DIR", "/state/brief"),
        ("REFERENCE_DISPATCH_STATE_DIR", "/state/reference"),
    ] {
        environment.insert(format!("THOUGHT_KHORAL_{name}"), value.into());
    }
    assert!(
        GatewayConfig::parse(environment.clone())
            .unwrap()
            .room_skills()
            .is_some()
    );
    for (name, value) in [
        ("BRIEF_AGENT_ID", "74686f75-6768-746b-686f-72616c000003"),
        (
            "BRIEF_AGENT_INBOUND_SECRET",
            "test-reference-agent-inbound-secret",
        ),
        ("REFERENCE_DISPATCH_STATE_DIR", "/state/brief"),
        ("REFERENCE_DISPATCH_STATE_DIR", "relative"),
    ] {
        let mut invalid = environment.clone();
        invalid.insert(format!("THOUGHT_KHORAL_{name}"), value.into());
        assert!(GatewayConfig::parse(invalid).is_err(), "{name}");
    }
}

#[test]
fn unsupported_lease_and_rate_settings_are_rejected() {
    for key in [
        "THOUGHT_KHORAL_AGENT_LEASE_SECONDS",
        "THOUGHT_KHORAL_AGENT_UPDATE_RATE_PER_MINUTE",
    ] {
        let mut environment = test_env("http://127.0.0.1:9090", "allowed.example");
        environment.insert(key.to_owned(), "60".to_owned());
        assert!(
            GatewayConfig::parse(environment).is_err(),
            "{key} must not imply an unimplemented control"
        );
    }
}

#[test]
fn config_rejects_non_loopback_agent_or_unallowlisted_handoff_host() {
    assert!(
        GatewayConfig::parse(test_env("https://remote-agent.invalid", "allowed.example")).is_err()
    );
    assert!(
        GatewayConfig::parse(test_env("http://127.0.0.1:9090", "unregistered.example")).is_err()
    );
}

#[test]
fn config_rejects_unpinned_https_room_gateway_and_ip_handoff_hosts() {
    let mut remote_room_gateway = test_env("http://127.0.0.1:9090", "allowed.example");
    remote_room_gateway.insert(
        "THOUGHT_KHORAL_ROOM_GATEWAY_ORIGIN".into(),
        "https://room-gateway.attacker.invalid".into(),
    );
    assert!(GatewayConfig::parse(remote_room_gateway).is_err());

    let mut ip_handoff = test_env("http://127.0.0.1:9090", "127.0.0.1");
    ip_handoff.insert(
        "THOUGHT_KHORAL_ALLOWED_HANDOFF_HOSTS".into(),
        "127.0.0.1".into(),
    );
    assert!(GatewayConfig::parse(ip_handoff).is_err());

    let mut noncanonical_ip_handoff = test_env("http://127.0.0.1:9090", "127.000.0.1");
    noncanonical_ip_handoff.insert(
        "THOUGHT_KHORAL_ALLOWED_HANDOFF_HOSTS".into(),
        "127.000.0.1".into(),
    );
    assert!(GatewayConfig::parse(noncanonical_ip_handoff).is_err());
}

#[test]
fn config_requires_service_credentials_and_short_operational_limits() {
    let config = GatewayConfig::parse(test_env("http://127.0.0.1:9090", "allowed.example"))
        .expect("the pinned local reference-agent configuration is valid");

    assert_eq!(
        config.room_gateway_origin().as_str(),
        "http://127.0.0.1:8080/"
    );
    assert_eq!(config.poll_millis(), 1_000);
    assert!(config.allowed_handoff_hosts().contains("allowed.example"));
}

#[test]
fn config_requires_a_distinct_reference_agent_inbound_secret() {
    let mut missing_inbound_secret = test_env("http://127.0.0.1:9090", "allowed.example");
    missing_inbound_secret.remove("THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET");
    assert!(GatewayConfig::parse(missing_inbound_secret).is_err());

    let mut reused_client_secret = test_env("http://127.0.0.1:9090", "allowed.example");
    reused_client_secret.insert(
        "THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET".into(),
        "test-secret".into(),
    );
    assert!(GatewayConfig::parse(reused_client_secret).is_err());
}

// Compose and Kubernetes use these reviewed service identities. This fails if
// an otherwise arbitrary cleartext token endpoint becomes trusted.
#[test]
fn config_accepts_only_reviewed_internal_keycloak_http_origins() {
    for token_url in [
        "http://thought-khoral-keycloak:8080/realms/thought-khoral/protocol/openid-connect/token",
        "http://thought-khoral-keycloak.thought-khoral-dev.svc.cluster.local:8080/realms/thought-khoral/protocol/openid-connect/token",
    ] {
        let mut environment = test_env("http://127.0.0.1:9090", "allowed.example");
        environment.insert("THOUGHT_KHORAL_KEYCLOAK_TOKEN_URL".into(), token_url.into());
        assert!(GatewayConfig::parse(environment).is_ok(), "{token_url}");
    }

    let mut unreviewed = test_env("http://127.0.0.1:9090", "allowed.example");
    unreviewed.insert(
        "THOUGHT_KHORAL_KEYCLOAK_TOKEN_URL".into(),
        "http://keycloak.attacker.invalid/realms/thought-khoral/protocol/openid-connect/token"
            .into(),
    );
    assert!(GatewayConfig::parse(unreviewed).is_err());
}

fn test_env(card_url: &str, selected_handoff_host: &str) -> BTreeMap<String, String> {
    [
        (
            "THOUGHT_KHORAL_ROOM_GATEWAY_ORIGIN",
            "http://127.0.0.1:8080",
        ),
        (
            "THOUGHT_KHORAL_KEYCLOAK_TOKEN_URL",
            "http://127.0.0.1:8081/realms/thought-khoral/protocol/openid-connect/token",
        ),
        (
            "THOUGHT_KHORAL_AGENT_GATEWAY_CLIENT_ID",
            "thought-khoral-agent-gateway",
        ),
        ("THOUGHT_KHORAL_AGENT_GATEWAY_CLIENT_SECRET", "test-secret"),
        (
            "THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET",
            "test-reference-agent-inbound-secret",
        ),
        ("THOUGHT_KHORAL_REFERENCE_AGENT_CARD_URL", card_url),
        ("THOUGHT_KHORAL_ALLOWED_HANDOFF_HOSTS", "allowed.example"),
        (
            "THOUGHT_KHORAL_REFERENCE_AGENT_HANDOFF_HOST",
            selected_handoff_host,
        ),
        ("THOUGHT_KHORAL_AGENT_POLL_MILLIS", "1000"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect()
}

#[test]
fn codex_is_opt_in_and_requires_distinct_bounded_credentials_and_reviewed_policy() {
    let mut env = test_env("http://127.0.0.1:9090", "allowed.example");
    assert!(GatewayConfig::parse(env.clone()).unwrap().codex().is_none());
    env.insert("THOUGHT_KHORAL_CODEX_ENABLED".into(), "true".into());
    assert!(GatewayConfig::parse(env.clone()).is_err());
    for (k, v) in [
        (
            "THOUGHT_KHORAL_CODEX_STATE_DIR",
            "/private/tmp/codex-mediation",
        ),
        (
            "THOUGHT_KHORAL_CODEX_CATALOG_BRIDGE_SECRET",
            "distinct-catalog-bridge-secret-32-chars",
        ),
        ("THOUGHT_KHORAL_CODEX_CATALOG_BRIDGE_BIND", "0.0.0.0:9092"),
        (
            "THOUGHT_KHORAL_CODEX_INVOCATION_SECRET",
            "distinct-invocation-secret",
        ),
        (
            "THOUGHT_KHORAL_CODEX_MODEL_POLICY_JSON",
            r#"{"model-a":["effort-medium"]}"#,
        ),
        ("THOUGHT_KHORAL_CODEX_CATALOG_REVISION", "catalog-1"),
        ("THOUGHT_KHORAL_CODEX_GUIDANCE_REVISION", "fixed-1"),
    ] {
        env.insert(k.into(), v.into());
    }
    let config = GatewayConfig::parse(env.clone()).unwrap();
    assert!(config.codex().is_some());
    assert!(!format!("{config:?}").contains("distinct-invocation-secret"));
    env.insert(
        "THOUGHT_KHORAL_CODEX_ENDPOINT".into(),
        "http://attacker.invalid".into(),
    );
    assert!(GatewayConfig::parse(env).is_err());
}
