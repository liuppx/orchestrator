#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orchestrator::machine::run(orchestrator::App::load()?).await
}
