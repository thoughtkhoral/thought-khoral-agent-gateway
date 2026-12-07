use std::{error::Error, time::Duration};

use thought_khoral_agent_gateway::{
    GatewayConfig, RegisteredAgent, RoomGatewayClient, a2a_adapter::A2aAdapter,
    conversation_dispatcher::ConversationDispatcher, dispatcher::Dispatcher,
};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = GatewayConfig::from_process_env()?;
    let bearer_secret = std::env::var("THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET")?;
    #[cfg(unix)]
    tokio::try_join!(
        run_legacy(&config, &bearer_secret),
        run_room_skills(&config, &bearer_secret)
    )?;
    #[cfg(not(unix))]
    run_legacy(&config, &bearer_secret).await?;
    Ok(())
}

async fn run_legacy(config: &GatewayConfig, bearer_secret: &str) -> Result<(), Box<dyn Error>> {
    // Discovery and invocation use only the pinned loopback URL and the
    // dedicated inbound secret. The server validates the same secret. This is
    // deliberately distinct from the Keycloak client credential in `config`.
    let adapter = A2aAdapter::new(bearer_secret)?;
    let registered_agent: RegisteredAgent = adapter
        .resolve_pinned_card()
        .await?
        .with_allowed_handoff_hosts(config.allowed_handoff_hosts().clone());
    let room_gateway = RoomGatewayClient::from_config(config)?;

    println!(
        "dispatching pinned local Agent Card for {} ({})",
        registered_agent.display_name, registered_agent.id
    );
    let dispatcher = Dispatcher::new(
        room_gateway,
        adapter,
        Uuid::new_v4(),
        Duration::from_secs(1),
    );
    if let Some(codex) = config.codex() {
        let conversations = ConversationDispatcher::new(
            RoomGatewayClient::from_config(config)?,
            codex.worker_client()?,
            codex.state_dir().to_path_buf(),
            Uuid::new_v4().to_string(),
        )?;
        let listener = tokio::net::TcpListener::bind("0.0.0.0:9092").await?;
        let catalog_router = codex.catalog_router()?;
        // Admission is opt-in and independent of the deterministic reference path.
        tokio::try_join!(
            async {
                dispatcher
                    .run_forever(Duration::from_millis(config.poll_millis()))
                    .await
                    .map_err(|e| -> Box<dyn Error> { Box::new(e) })
            },
            async {
                conversations
                    .run_forever(Duration::from_millis(config.poll_millis()))
                    .await
                    .map_err(|e| -> Box<dyn Error> { Box::new(e) })
            },
            async {
                axum::serve(listener, catalog_router)
                    .await
                    .map_err(|e| -> Box<dyn Error> { Box::new(e) })
            }
        )?;
    } else {
        dispatcher
            .run_forever(Duration::from_millis(config.poll_millis()))
            .await?;
    }
    Ok(())
}

#[cfg(unix)]
async fn run_room_skills(
    config: &GatewayConfig,
    reference_secret: &str,
) -> Result<(), Box<dyn Error>> {
    use thought_khoral_agent_gateway::{
        reference_room_skills::ReferenceRoomSkillWorker, room_skill_dispatcher::RoomSkillDispatcher,
    };

    let Some(profile) = config.room_skills() else {
        return std::future::pending().await;
    };
    let brief = profile.brief_worker()?;
    let reference = ReferenceRoomSkillWorker::new(reference_secret)?;
    tokio::try_join!(
        async {
            brief.require_ready().await.map_err(|_| {
                std::io::Error::other("Brief Agent readiness or identity check failed")
            })
        },
        async {
            reference.require_ready().await.map_err(|_| {
                std::io::Error::other(
                    "Reference Agent room-skills readiness or identity check failed",
                )
            })
        },
    )?;
    let mut brief = RoomSkillDispatcher::new(
        RoomGatewayClient::from_config(config)?,
        brief,
        profile.brief_dispatch_dir(),
    )?;
    let mut reference = RoomSkillDispatcher::new(
        RoomGatewayClient::from_config(config)?,
        reference,
        profile.reference_dispatch_dir(),
    )?;
    let interval = Duration::from_millis(config.poll_millis());
    tokio::try_join!(brief.run_forever(interval), reference.run_forever(interval))?;
    Ok(())
}
