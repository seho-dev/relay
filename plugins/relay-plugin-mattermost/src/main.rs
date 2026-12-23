#[tokio::main]
async fn main() -> anyhow::Result<()> {
    relay_sdk::serve(std::sync::Arc::new(
        relay_plugin_mattermost::MattermostPlugin::default(),
    ))
    .await
}
