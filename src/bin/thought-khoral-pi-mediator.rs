// SPDX-License-Identifier: Apache-2.0
use std::time::Duration;

use thought_khoral_agent_gateway::pi_mediator::{PiError, PiMediator};

#[tokio::main]
async fn main() -> Result<(), PiError> {
    let mut mediator = PiMediator::from_env()?;
    loop {
        match mediator.tick().await {
            Ok(()) => {}
            Err(PiError::Broker(ref error)) if error.is_retryable() => {}
            Err(PiError::Worker(ref error)) if error.is_connect() || error.is_timeout() => {}
            Err(error) => return Err(error),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
