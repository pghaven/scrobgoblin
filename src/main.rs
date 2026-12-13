mod config;
mod event;
mod router;
mod sources;
mod targets;
mod threshold;
mod users;

use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config_str = std::fs::read_to_string("config.toml")
        .map_err(|e| anyhow::anyhow!("failed to read config.toml: {}", e))?;
    let cfg: config::Config =
        toml::from_str(&config_str).map_err(|e| anyhow::anyhow!("invalid config.toml: {}", e))?;

    let port = cfg.server.port;
    let client = reqwest::Client::new();
    let users = match users::UserDirectory::from_config(&cfg, client) {
        Ok(users) => users,
        Err(e) => {
            eprintln!("[ERROR] invalid config.toml: {}", e);
            std::process::exit(1);
        }
    };
    if users.users().iter().all(|u| u.targets.is_empty()) {
        eprintln!("[WARN] No scrobble targets configured");
    } else {
        for user in users.users() {
            let names: Vec<&str> = user.targets.iter().map(|t| t.name()).collect();
            println!("User {}: {}", user.name, names.join(", "));
        }
    }

    let state = router::AppState {
        cfg: Arc::new(cfg),
        users: Arc::new(users),
    };
    let app = router::build_router(state);

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port)).await?;
    println!("Scrobgoblin listening on 0.0.0.0:{}", port);
    axum::serve(listener, app).await?;
    Ok(())
}
