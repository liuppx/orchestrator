#[tokio::main]
async fn main() -> anyhow::Result<()> {
    orchestrator::db::init(orchestrator::App::load()?).await
}
