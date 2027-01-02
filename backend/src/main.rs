use orchestrator::{App, db, router, shutdown};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("check-release") {
        App::check_release()?;
        return Ok(());
    }
    let app = App::load()?;
    match std::env::args().nth(1).as_deref() {
        Some("service-paths") => {
            println!(
                "{}\n{}",
                app.runtime().display(),
                app.get("HUB_BIND_ADDR", "127.0.0.1:3900")
            );
            Ok(())
        }
        Some("check-router") => app.check_router().await,
        Some("migrate") => db::migrate(&app).await,
        Some("--help" | "-h") => {
            println!("orchestrator [serve|migrate|check-router|check-release|service-paths]");
            Ok(())
        }
        None | Some("serve") => {
            if app.database_configured() {
                eprintln!("Checking PostgreSQL schema and applying pending migrations");
                db::migrate(&app).await?;
                let cleanup = app.clone();
                tokio::spawn(async move {
                    loop {
                        if let Err(error) = db::purge_service_log_results(&cleanup).await {
                            eprintln!("Unable to purge expired service log results: {error}");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(900)).await;
                    }
                });
            }
            let socket =
                tokio::net::TcpListener::bind(app.get("HUB_BIND_ADDR", "127.0.0.1:3900")).await?;
            if app.database_configured() {
                orchestrator::start_alert_monitor(app.clone());
            }
            eprintln!("Orchestrator listening on {}", socket.local_addr()?);
            axum::serve(socket, router(app))
                .with_graceful_shutdown(shutdown())
                .await?;
            Ok(())
        }
        _ => anyhow::bail!("usage: orchestrator [serve|migrate|check-router]"),
    }
}
