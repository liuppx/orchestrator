#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orchestrator::workers::outbox(orchestrator::App::load()?).await
}
