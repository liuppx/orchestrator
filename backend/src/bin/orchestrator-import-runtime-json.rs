#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orchestrator::db::import(orchestrator::App::load()?).await
}
