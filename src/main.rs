use arc_swap::ArcSwap;
use axum::{Router, routing::get};
use proxygen::{
    api_admin, api_public,
    cache::{CacheProvider, moka::MokaCache},
    client::groq::GroqClient,
    config::{AppState, ConfigStore, load_config, start_hot_reload},
};
use std::{env, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_env_filter("info").init();
    let config_path = env::var("CONFIG_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| "config.yaml".into());
    let config_store = ConfigStore::from_environment(config_path).await?;
    let config = load_config(&config_store).await?;
    // Lambda Web Adapter uses AWS_LWA_PORT (8080 by default); PORT also works for other hosts.
    let public_port = env::var("PORT")
        .or_else(|_| env::var("AWS_LWA_PORT"))
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(config.public_port);
    let admin_on_main_port = env::args().skip(1).any(|arg| arg == "--admin-on-main-port");
    let admin_port = config.admin_port;
    let cache: Arc<dyn CacheProvider> = Arc::new(MokaCache::new());
    let client = GroqClient::new()?;
    let state = AppState {
        config: Arc::new(ArcSwap::from_pointee(config)),
        config_store,
        cache,
        client,
        public_api_key: env::var("PUBLIC_API_KEY").ok(),
        private_api_key: env::var("PRIVATE_API_KEY").ok(),
    };
    start_hot_reload(state.clone());
    let public = api_public::router(state.clone());
    let admin = api_admin::router(state);
    let public_listener = TcpListener::bind(("0.0.0.0", public_port)).await?;
    if admin_on_main_port {
        let app = Router::new()
            .merge(public)
            .route(
                "/admin",
                get(|| async { axum::response::Redirect::permanent("/admin/") }),
            )
            .route("/admin/", get(api_admin::ui::asset))
            .nest("/admin", admin);
        tracing::info!(
            git_hash = proxygen::GIT_HASH,
            public_port,
            admin_path = "/admin",
            "proxy server started"
        );
        axum::serve(public_listener, app).await?;
        return Ok(());
    }
    let admin_listener = TcpListener::bind(("0.0.0.0", admin_port)).await?;
    tracing::info!(
        git_hash = proxygen::GIT_HASH,
        public_port,
        admin_port,
        "proxy servers started"
    );
    tokio::try_join!(
        axum::serve(public_listener, public),
        axum::serve(admin_listener, admin)
    )?;
    Ok(())
}
