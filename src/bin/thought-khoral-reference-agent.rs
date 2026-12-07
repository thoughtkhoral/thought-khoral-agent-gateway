use std::error::Error;

use thought_khoral_agent_gateway::reference_agent::local_router;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let bearer_secret = std::env::var("THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET")?;
    if bearer_secret.is_empty() {
        return Err("THOUGHT_KHORAL_REFERENCE_AGENT_INBOUND_SECRET must not be empty".into());
    }
    #[cfg(unix)]
    let app = match std::env::var_os("THOUGHT_KHORAL_REFERENCE_AGENT_ROOM_SKILLS_STATE_DIR") {
        Some(directory) => {
            let directory = std::path::Path::new(&directory);
            if !directory.is_absolute() {
                return Err(
                    "THOUGHT_KHORAL_REFERENCE_AGENT_ROOM_SKILLS_STATE_DIR must be absolute".into(),
                );
            }
            thought_khoral_agent_gateway::reference_agent::local_router_with_room_skills(
                &bearer_secret,
                directory,
            )?
        }
        None => local_router(&bearer_secret),
    };
    #[cfg(not(unix))]
    let app = local_router(&bearer_secret);
    // The Reference Agent has no configurable host, port, or egress target.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:9090").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
