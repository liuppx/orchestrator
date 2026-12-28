#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orchestrator::workers::runtime(orchestrator::App::load()?).await
}
