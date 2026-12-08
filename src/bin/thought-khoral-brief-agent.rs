#[cfg(unix)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::path::PathBuf;
    use thought_khoral_agent_gateway::brief_agent::{BRIEF_AGENT_ADDRESS, brief_agent_router};
    use uuid::Uuid;

    let agent = std::env::var("THOUGHT_KHORAL_BRIEF_AGENT_ID")?.parse::<Uuid>()?;
    let target = std::env::var("THOUGHT_KHORAL_BRIEF_AGENT_SUMMARY_TARGET_ID")?.parse::<Uuid>()?;
    if target != thought_khoral_agent_gateway::reference_agent::REFERENCE_AGENT_ID {
        return Err(
            "THOUGHT_KHORAL_BRIEF_AGENT_SUMMARY_TARGET_ID must be the pinned Reference Agent ID"
                .into(),
        );
    }
    let secret = std::env::var("THOUGHT_KHORAL_BRIEF_AGENT_INBOUND_SECRET")?;
    let directory = PathBuf::from(
        std::env::var_os("THOUGHT_KHORAL_BRIEF_AGENT_STATE_DIR")
            .ok_or("THOUGHT_KHORAL_BRIEF_AGENT_STATE_DIR is required")?,
    );
    let app = brief_agent_router(agent, target, &secret, &directory)?;
    let listener = tokio::net::TcpListener::bind(BRIEF_AGENT_ADDRESS).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("The Brief Agent requires Unix checkpoint file locking.");
    std::process::ExitCode::FAILURE
}
