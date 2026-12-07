use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use url::{Host, Url};

const REQUIRED_CLIENT_ID: &str = "thought-khoral-agent-gateway";
const FIXED_REFERENCE_AGENT_BASE_URL: &str = "http://127.0.0.1:9090/";
const FIXED_REFERENCE_AGENT_CARD_URL: &str = "http://127.0.0.1:9090/.well-known/agent-card.json";
const TRUSTED_ROOM_GATEWAY_ORIGINS: [&str; 3] = [
    "http://127.0.0.1:8080/",
    "http://thought-khoral-room-gateway:8080/",
    "http://thought-khoral-room-gateway.thought-khoral-dev.svc.cluster.local:8080/",
];
const TRUSTED_KEYCLOAK_TOKEN_URLS: [&str; 2] = [
    "http://thought-khoral-keycloak:8080/realms/thought-khoral/protocol/openid-connect/token",
    "http://thought-khoral-keycloak.thought-khoral-dev.svc.cluster.local:8080/realms/thought-khoral/protocol/openid-connect/token",
];

/// A room-gateway authority reviewed into this crate. It cannot be constructed
/// from arbitrary configuration outside this module.
#[derive(Clone, Debug)]
pub struct RoomGatewayOrigin(Url);

impl RoomGatewayOrigin {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(crate) fn as_url(&self) -> &Url {
        &self.0
    }
}

#[derive(Clone)]
pub struct ClientCredentialsConfig {
    token_url: Url,
    client_id: String,
    client_secret: String,
}

impl ClientCredentialsConfig {
    pub(crate) fn token_url(&self) -> &Url {
        &self.token_url
    }

    pub(crate) fn client_id(&self) -> &str {
        &self.client_id
    }

    pub(crate) fn client_secret(&self) -> &str {
        &self.client_secret
    }
}

pub(crate) fn pi_room_client_config(
    origin: &str,
    token_url: &str,
    client_secret: String,
) -> Result<(RoomGatewayOrigin, ClientCredentialsConfig), ConfigError> {
    Ok((
        parse_trusted_room_gateway_origin(origin)?,
        ClientCredentialsConfig {
            token_url: parse_token_url(token_url)?,
            client_id: "thought-khoral-pi-mediator".to_owned(),
            client_secret,
        },
    ))
}

impl std::fmt::Debug for ClientCredentialsConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClientCredentialsConfig")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    room_gateway_origin: RoomGatewayOrigin,
    client_credentials: ClientCredentialsConfig,
    allowed_handoff_hosts: BTreeSet<String>,
    poll_millis: u64,
    codex: Option<CodexConfig>,
    #[cfg(unix)]
    room_skills: Option<RoomSkillsConfig>,
}

impl GatewayConfig {
    /// Parses the deployment environment without reading a browser or user
    /// credential. The fixed reference-agent card is local-only.
    pub fn parse(environment: BTreeMap<String, String>) -> Result<Self, ConfigError> {
        for key in [
            "THOUGHT_KHORAL_AGENT_LEASE_SECONDS",
            "THOUGHT_KHORAL_AGENT_UPDATE_RATE_PER_MINUTE",
        ] {
            if environment.contains_key(key) {
                return Err(ConfigError::UnsupportedSetting(key));
            }
        }
        let room_gateway_origin = parse_trusted_room_gateway_origin(required(
            &environment,
            "THOUGHT_KHORAL_ROOM_GATEWAY_ORIGIN",
        )?)?;
        let token_url =
            parse_token_url(required(&environment, "THOUGHT_KHORAL_KEYCLOAK_TOKEN_URL")?)?;
        let client_id = required(&environment, "THOUGHT_KHORAL_AGENT_GATEWAY_CLIENT_ID")?;
        if client_id != REQUIRED_CLIENT_ID {
            return Err(ConfigError::InvalidClientId);
        }
        let client_secret = required(&environment, "THOUGHT_KHORAL_AGENT_GATEWAY_CLIENT_SECRET")?;
        if client_secret.is_empty() {
            return Err(ConfigError::EmptyClientSecret);
        }
        let reference_agent_inbound_secret = required(
            &environment,
            "THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET",
        )?;
        if reference_agent_inbound_secret == client_secret {
            return Err(ConfigError::ReusedClientSecretAsInboundSecret);
        }

        parse_fixed_card_url(required(
            &environment,
            "THOUGHT_KHORAL_REFERENCE_AGENT_CARD_URL",
        )?)?;
        let allowed_handoff_hosts = parse_handoff_hosts(required(
            &environment,
            "THOUGHT_KHORAL_ALLOWED_HANDOFF_HOSTS",
        )?)?;
        let selected_handoff_host =
            required(&environment, "THOUGHT_KHORAL_REFERENCE_AGENT_HANDOFF_HOST")?;
        if !allowed_handoff_hosts.contains(selected_handoff_host) {
            return Err(ConfigError::UnallowlistedHandoffHost(
                selected_handoff_host.to_owned(),
            ));
        }

        let poll_millis =
            parse_bounded_u64(&environment, "THOUGHT_KHORAL_AGENT_POLL_MILLIS", 100, 5_000)?;

        let codex =
            CodexConfig::parse(&environment, client_secret, reference_agent_inbound_secret)?;
        #[cfg(unix)]
        let room_skills = RoomSkillsConfig::parse(
            &environment,
            client_secret,
            reference_agent_inbound_secret,
            codex.as_ref(),
        )?;
        #[cfg(not(unix))]
        if environment
            .get("THOUGHT_KHORAL_ROOM_SKILLS_ENABLED")
            .is_some_and(|value| value != "false")
        {
            return Err(ConfigError::InvalidRoomSkillsConfig);
        }
        Ok(Self {
            codex,
            #[cfg(unix)]
            room_skills,
            room_gateway_origin,
            client_credentials: ClientCredentialsConfig {
                token_url,
                client_id: client_id.to_owned(),
                client_secret: client_secret.to_owned(),
            },
            allowed_handoff_hosts,
            poll_millis,
        })
    }

    pub fn codex(&self) -> Option<&CodexConfig> {
        self.codex.as_ref()
    }

    #[cfg(unix)]
    pub fn room_skills(&self) -> Option<&RoomSkillsConfig> {
        self.room_skills.as_ref()
    }

    pub fn from_process_env() -> Result<Self, ConfigError> {
        Self::parse(std::env::vars().collect())
    }

    pub fn room_gateway_origin(&self) -> &RoomGatewayOrigin {
        &self.room_gateway_origin
    }

    pub fn allowed_handoff_hosts(&self) -> &BTreeSet<String> {
        &self.allowed_handoff_hosts
    }

    pub fn poll_millis(&self) -> u64 {
        self.poll_millis
    }

    pub(crate) fn client_credentials(&self) -> &ClientCredentialsConfig {
        &self.client_credentials
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid room-skills opt-in, worker identity, credential, or state directory")]
    InvalidRoomSkillsConfig,
    #[error(
        "invalid Codex opt-in, private state, credential, or reviewed model policy configuration"
    )]
    InvalidCodexConfig,
    #[error(
        "{0} is unsupported; lease duration is broker-owned and progress has a fixed three-update bound"
    )]
    UnsupportedSetting(&'static str),
    #[error("required configuration {0} is missing")]
    Missing(&'static str),
    #[error("room gateway origin is not one of the reviewed internal authorities")]
    InvalidRoomGatewayOrigin,
    #[error(
        "Keycloak token URL must be HTTP(S), credential-free, and use HTTPS outside loopback except for reviewed internal service origins"
    )]
    InvalidTokenUrl,
    #[error("only the thought-khoral-agent-gateway Keycloak client is accepted")]
    InvalidClientId,
    #[error("the Keycloak client secret must not be empty")]
    EmptyClientSecret,
    #[error("the reference-agent inbound secret must be distinct from the Keycloak client secret")]
    ReusedClientSecretAsInboundSecret,
    #[error(
        "reference agent card must be the pinned loopback card {FIXED_REFERENCE_AGENT_CARD_URL}"
    )]
    InvalidReferenceAgentCard,
    #[error("allowed handoff hosts must be non-empty, canonical DNS names")]
    InvalidHandoffHosts,
    #[error("reference-agent handoff host {0} is not in the configured allowlist")]
    UnallowlistedHandoffHost(String),
    #[error("{key} must be an integer from {minimum} through {maximum}")]
    InvalidBoundedInteger {
        key: &'static str,
        minimum: u64,
        maximum: u64,
    },
}

#[cfg(unix)]
#[derive(Clone)]
pub struct RoomSkillsConfig {
    brief_agent_id: uuid::Uuid,
    brief_secret: String,
    brief_dispatch_dir: std::path::PathBuf,
    reference_dispatch_dir: std::path::PathBuf,
}

#[cfg(unix)]
impl std::fmt::Debug for RoomSkillsConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoomSkillsConfig")
            .field("brief_agent_id", &self.brief_agent_id)
            .field("brief_dispatch_dir", &self.brief_dispatch_dir)
            .field("reference_dispatch_dir", &self.reference_dispatch_dir)
            .finish_non_exhaustive()
    }
}

#[cfg(unix)]
impl RoomSkillsConfig {
    fn parse(
        env: &BTreeMap<String, String>,
        client_secret: &str,
        reference_secret: &str,
        codex: Option<&CodexConfig>,
    ) -> Result<Option<Self>, ConfigError> {
        let invalid = ConfigError::InvalidRoomSkillsConfig;
        match env
            .get("THOUGHT_KHORAL_ROOM_SKILLS_ENABLED")
            .map(String::as_str)
        {
            None | Some("false") => return Ok(None),
            Some("true") => {}
            _ => return Err(invalid),
        }
        let brief_agent_id = required(env, "THOUGHT_KHORAL_BRIEF_AGENT_ID")?
            .parse::<uuid::Uuid>()
            .map_err(|_| ConfigError::InvalidRoomSkillsConfig)?;
        let brief_secret = required(env, "THOUGHT_KHORAL_BRIEF_AGENT_INBOUND_SECRET")?;
        let brief_dispatch_dir =
            std::path::PathBuf::from(required(env, "THOUGHT_KHORAL_BRIEF_DISPATCH_STATE_DIR")?);
        let reference_dispatch_dir = std::path::PathBuf::from(required(
            env,
            "THOUGHT_KHORAL_REFERENCE_DISPATCH_STATE_DIR",
        )?);
        if brief_agent_id.is_nil()
            || brief_agent_id == crate::reference_agent::REFERENCE_AGENT_ID
            || !brief_secret.bytes().all(|byte| byte.is_ascii_graphic())
            || brief_secret == client_secret
            || brief_secret == reference_secret
            || codex.is_some_and(|codex| {
                brief_secret == codex.secret || brief_secret == codex.bridge_secret
            })
            || !brief_dispatch_dir.is_absolute()
            || !reference_dispatch_dir.is_absolute()
            || brief_dispatch_dir == reference_dispatch_dir
        {
            return Err(invalid);
        }
        Ok(Some(Self {
            brief_agent_id,
            brief_secret: brief_secret.to_owned(),
            brief_dispatch_dir,
            reference_dispatch_dir,
        }))
    }

    pub fn brief_worker(
        &self,
    ) -> Result<crate::brief_agent::BriefAgentWorker, crate::room_skill_dispatcher::WorkerUnavailable>
    {
        crate::brief_agent::BriefAgentWorker::new(self.brief_agent_id, &self.brief_secret)
    }

    pub fn brief_dispatch_dir(&self) -> &std::path::Path {
        &self.brief_dispatch_dir
    }

    pub fn reference_dispatch_dir(&self) -> &std::path::Path {
        &self.reference_dispatch_dir
    }
}

fn required<'a>(
    environment: &'a BTreeMap<String, String>,
    key: &'static str,
) -> Result<&'a str, ConfigError> {
    environment
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(ConfigError::Missing(key))
}

fn parse_trusted_room_gateway_origin(value: &str) -> Result<RoomGatewayOrigin, ConfigError> {
    let origin = Url::parse(value).map_err(|_| ConfigError::InvalidRoomGatewayOrigin)?;
    if !is_exact_origin(&origin)
        || !matches!(origin.scheme(), "http" | "https")
        || !TRUSTED_ROOM_GATEWAY_ORIGINS
            .iter()
            .any(|trusted| Url::parse(trusted).expect("valid trusted URL") == origin)
    {
        return Err(ConfigError::InvalidRoomGatewayOrigin);
    }
    Ok(RoomGatewayOrigin(origin))
}

fn parse_token_url(value: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(value).map_err(|_| ConfigError::InvalidTokenUrl)?;
    let reviewed_internal_service = TRUSTED_KEYCLOAK_TOKEN_URLS
        .iter()
        .any(|trusted| Url::parse(trusted).expect("valid trusted URL") == url);
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
        || (url.scheme() == "http" && !is_loopback(&url) && !reviewed_internal_service)
    {
        return Err(ConfigError::InvalidTokenUrl);
    }
    Ok(url)
}

fn parse_fixed_card_url(value: &str) -> Result<Url, ConfigError> {
    let value = Url::parse(value).map_err(|_| ConfigError::InvalidReferenceAgentCard)?;
    let fixed_base = Url::parse(FIXED_REFERENCE_AGENT_BASE_URL).expect("valid fixed URL");
    let fixed_card = Url::parse(FIXED_REFERENCE_AGENT_CARD_URL).expect("valid fixed URL");
    if value == fixed_base || value == fixed_card {
        Ok(fixed_card)
    } else {
        Err(ConfigError::InvalidReferenceAgentCard)
    }
}

fn parse_handoff_hosts(value: &str) -> Result<BTreeSet<String>, ConfigError> {
    let hosts = value
        .split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<BTreeSet<_>>();
    if hosts.is_empty() || hosts.iter().any(|host| !is_canonical_host(host)) {
        return Err(ConfigError::InvalidHandoffHosts);
    }
    Ok(hosts)
}

fn is_canonical_host(host: &str) -> bool {
    host.len() <= 253
        && host.parse::<std::net::IpAddr>().is_err()
        && !is_dotted_numeric_literal(host)
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn is_dotted_numeric_literal(host: &str) -> bool {
    host.contains('.')
        && host
            .split('.')
            .all(|label| !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()))
}

fn parse_bounded_u64(
    environment: &BTreeMap<String, String>,
    key: &'static str,
    minimum: u64,
    maximum: u64,
) -> Result<u64, ConfigError> {
    let value = required(environment, key)?;
    let parsed = value.parse::<u64>().ok();
    match parsed.filter(|parsed| (*parsed >= minimum) && (*parsed <= maximum)) {
        Some(parsed) => Ok(parsed),
        None => Err(ConfigError::InvalidBoundedInteger {
            key,
            minimum,
            maximum,
        }),
    }
}

fn is_exact_origin(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && matches!(url.path(), "" | "/")
        && url.host().is_some()
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

#[derive(Clone)]
pub struct CodexConfig {
    state_dir: std::path::PathBuf,
    secret: String,
    bridge_secret: String,
    admission: crate::conversation_validation::Admission,
}
impl std::fmt::Debug for CodexConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexConfig")
            .field("state_dir", &self.state_dir)
            .field("admission", &self.admission)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}
impl CodexConfig {
    fn parse(
        env: &BTreeMap<String, String>,
        client_secret: &str,
        reference_secret: &str,
    ) -> Result<Option<Self>, ConfigError> {
        for key in [
            "THOUGHT_KHORAL_CODEX_ENDPOINT",
            "THOUGHT_KHORAL_CODEX_CARD_URL",
        ] {
            if env.contains_key(key) {
                return Err(ConfigError::InvalidCodexConfig);
            }
        }
        match env.get("THOUGHT_KHORAL_CODEX_ENABLED").map(String::as_str) {
            None | Some("false") => return Ok(None),
            Some("true") => (),
            _ => return Err(ConfigError::InvalidCodexConfig),
        }
        let secret = required(env, "THOUGHT_KHORAL_CODEX_INVOCATION_SECRET")?;
        if secret == client_secret
            || secret == reference_secret
            || secret.len() < 16
            || secret.len() > 4096
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(ConfigError::InvalidCodexConfig);
        }
        let bridge_secret = required(env, "THOUGHT_KHORAL_CODEX_CATALOG_BRIDGE_SECRET")?;
        if bridge_secret == secret
            || bridge_secret == client_secret
            || bridge_secret == reference_secret
            || bridge_secret.len() < 32
            || bridge_secret.len() > 4096
            || !bridge_secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
        {
            return Err(ConfigError::InvalidCodexConfig);
        }
        if required(env, "THOUGHT_KHORAL_CODEX_CATALOG_BRIDGE_BIND")? != "0.0.0.0:9092" {
            return Err(ConfigError::InvalidCodexConfig);
        }
        let state_dir = std::path::PathBuf::from(required(env, "THOUGHT_KHORAL_CODEX_STATE_DIR")?);
        if !state_dir.is_absolute() {
            return Err(ConfigError::InvalidCodexConfig);
        }
        let model_json = crate::conversation_validation::parse_json(
            required(env, "THOUGHT_KHORAL_CODEX_MODEL_POLICY_JSON")?.as_bytes(),
        )
        .map_err(|_| ConfigError::InvalidCodexConfig)?;
        let models =
            serde_json::from_value(model_json).map_err(|_| ConfigError::InvalidCodexConfig)?;
        let admission = crate::conversation_validation::Admission::new(
            required(env, "THOUGHT_KHORAL_CODEX_CATALOG_REVISION")?.to_owned(),
            required(env, "THOUGHT_KHORAL_CODEX_GUIDANCE_REVISION")?.to_owned(),
            models,
        )
        .map_err(|_| ConfigError::InvalidCodexConfig)?;
        Ok(Some(Self {
            state_dir,
            secret: secret.to_owned(),
            bridge_secret: bridge_secret.to_owned(),
            admission,
        }))
    }
    pub fn catalog_router(
        &self,
    ) -> Result<axum::Router, crate::conversation_dispatcher::MediationError> {
        crate::conversation_catalog::catalog_service(
            self.worker_client()?,
            self.bridge_secret.clone(),
        )
    }
    pub fn state_dir(&self) -> &std::path::Path {
        &self.state_dir
    }
    pub fn worker_client(
        &self,
    ) -> Result<
        crate::conversation_dispatcher::WorkerClient,
        crate::conversation_dispatcher::MediationError,
    > {
        crate::conversation_dispatcher::WorkerClient::new(
            self.secret.clone(),
            self.admission.clone(),
        )
    }
}
