mod activity;
mod admin;
mod alerts;
mod bark;
mod daily;
mod delivery;
mod directory;
mod errors;
mod monitor;
mod options;
mod protection;
mod state;
mod template;
mod thresholds;
mod usage;

use gateway_plugin_sdk::{
    CallBudgets, Manifest, Stage,
    client::{
        Empty, PluginBuilder, PluginSession, SessionConfig, SessionError, TypedReply, methods,
    },
};
use std::sync::Arc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = PluginSession::accept(
        tokio::io::stdin(),
        tokio::io::stdout(),
        SessionConfig::default(),
    )
    .await?;
    let manifest = Manifest::from_author_slice(include_bytes!("../plugin.json"))?;
    let hello = session.handshake();
    if hello.plugin_id != manifest.plugin_id()? || hello.contributes != manifest.contributes {
        return Err(SessionError::Handshake.into());
    }
    let config = bark::Config::parse(hello.configuration.clone())?;
    if config.error_alerts || config.watch_protection() {
        session.set_call_budgets(CallBudgets::from([(Stage::Observation, 15_000)]))?;
    }
    let legacy_threshold = config.thresholds.legacy;
    let monitor = Arc::new(monitor::Monitor::new(config));
    let observer = Arc::clone(&monitor);
    let plugin = PluginBuilder::from_manifest(manifest)?
        .on(methods::STATE_MIGRATE, move |call| async move {
            Ok(TypedReply::new(alerts::migrate(
                call.request,
                legacy_threshold,
            )?))
        })?
        .on(methods::OBSERVE, move |call| {
            let observer = Arc::clone(&observer);
            async move {
                observer.observe(&call.host, call.request).await?;
                Ok(TypedReply::new(Empty {}))
            }
        })?
        .on(methods::RECONCILE, move |call| {
            let monitor = Arc::clone(&monitor);
            async move {
                monitor.reconcile(&call.host).await?;
                Ok(TypedReply::new(Empty {}))
            }
        })?
        .build()?;
    session.run(plugin).await?;
    Ok(())
}
