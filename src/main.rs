use arc_swap::ArcSwap;
use axum::{Router, routing::get};
use proxygen::{
    api_admin, api_public, cache,
    client::openai_v1::OpenAiV1Client,
    config::{
        ApiKeySecrets, AppState, ConfigStore, load_config, log_api_key_sources, start_hot_reload,
    },
};
use std::{env, path::PathBuf, sync::Arc};
#[cfg(not(feature = "lambda"))]
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    dotenvy::dotenv().ok();
    #[cfg(feature = "lambda")]
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter("info")
        .init();
    #[cfg(not(feature = "lambda"))]
    tracing_subscriber::fmt().with_env_filter("info").init();
    let config_path = env::var("CONFIG_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| "config.yaml".into());
    let config_store = ConfigStore::from_environment(config_path).await?;
    let api_key_secrets = ApiKeySecrets::from_environment().await?;
    let config = load_config(&config_store, &api_key_secrets).await?;
    log_api_key_sources(&config, &config_store, &api_key_secrets);
    #[cfg(not(feature = "lambda"))]
    let configured_public_port = config.public_port;
    #[cfg(not(feature = "lambda"))]
    let configured_admin_port = config.admin_port;
    let cache = cache::from_environment().await?;
    let client = OpenAiV1Client::new()?;
    let state = AppState {
        config: Arc::new(ArcSwap::from_pointee(config)),
        config_store,
        api_key_secrets,
        cache,
        client,
    };
    start_hot_reload(state.clone());
    let public = api_public::router(state.clone());

    #[cfg(feature = "lambda")]
    let app = Router::new()
        .merge(public)
        .route(
            "/admin",
            get(|| async { axum::response::Redirect::permanent("/admin/") }),
        )
        .route("/admin/", get(api_admin::ui::asset))
        .nest("/admin", api_admin::router(state));

    #[cfg(feature = "lambda")]
    {
        tracing::info!(git_hash = proxygen::GIT_HASH, "Lambda runtime started");
        lambda_http::run(app).await?;
        return Ok(());
    }

    #[cfg(not(feature = "lambda"))]
    {
        let public_port = env::var("PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(configured_public_port);
        let admin_on_main_port = env::args().skip(1).any(|arg| arg == "--admin-on-main-port");
        let public_listener = TcpListener::bind(("0.0.0.0", public_port)).await?;
        if !admin_on_main_port {
            let admin_listener = TcpListener::bind(("0.0.0.0", configured_admin_port)).await?;
            let admin = api_admin::standalone_router(state);
            tracing::info!(
                git_hash = proxygen::GIT_HASH,
                public_port,
                admin_port = configured_admin_port,
                "proxy servers started"
            );
            tokio::try_join!(
                axum::serve(public_listener, public),
                axum::serve(admin_listener, admin)
            )?;
            return Ok(());
        }
        let app = Router::new()
            .merge(public)
            .route(
                "/admin",
                get(|| async { axum::response::Redirect::permanent("/admin/") }),
            )
            .route("/admin/", get(api_admin::ui::asset))
            .nest("/admin", api_admin::router(state));
        tracing::info!(
            git_hash = proxygen::GIT_HASH,
            public_port,
            admin_path = "/admin",
            "proxy server started"
        );
        axum::serve(public_listener, app).await?;
        Ok(())
    }
}
