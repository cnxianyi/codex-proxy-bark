mod alerts;
mod bark;
mod monitor;
mod template;
mod thresholds;

use gateway_plugin_sdk::{
    Manifest,
    client::{
        Empty, PluginBuilder, PluginSession, SessionConfig, SessionError, TypedReply, methods,
    },
};
use std::sync::Arc;
use tokio::sync::Mutex;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = PluginSession::accept(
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
    let config = Arc::new(bark::Config::parse(hello.configuration.clone())?);
    let cursor = Arc::new(Mutex::new(None));
    let legacy_threshold = config.thresholds.legacy;
    let plugin = PluginBuilder::from_manifest(manifest)?
        .on(methods::STATE_MIGRATE, move |call| async move {
            Ok(TypedReply::new(alerts::migrate(
                call.request,
                legacy_threshold,
            )?))
        })?
        .on(methods::RECONCILE, move |call| {
            let config = Arc::clone(&config);
            let cursor = Arc::clone(&cursor);
            async move {
                let mut cursor = cursor.lock().await;
                monitor::scan(&call.host, &config, &mut cursor).await?;
                Ok(TypedReply::new(Empty {}))
            }
        })?
        .build()?;
    session.run(plugin).await?;
    Ok(())
}
