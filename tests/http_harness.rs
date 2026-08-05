use arc_swap::ArcSwap;
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use proxygen::{
    api_admin, api_public,
    cache::{CacheProvider, moka::MokaCache},
    client::groq::GroqClient,
    config::{AppState, Config},
};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

struct Harness {
    state: AppState,
    _temp_dir: TempDir,
}

fn harness(token: Option<&str>) -> Harness {
    let temp_dir = TempDir::new().expect("create temporary test directory");
    let cache: Arc<dyn CacheProvider> = Arc::new(MokaCache::new());

    Harness {
        state: AppState {
            config: Arc::new(ArcSwap::from_pointee(Config {
                public_port: 0,
                admin_port: 0,
                tasks: Default::default(),
                llms: Default::default(),
            })),
            config_path: temp_dir.path().join("config.yaml"),
            cache,
            client: GroqClient::new().expect("create HTTP client"),
            admin_token: token.map(str::to_owned),
        },
        _temp_dir: temp_dir,
    }
}

#[tokio::test]
async fn public_health_endpoint_is_available() {
    let harness = harness(None);
    let response = api_public::router(harness.state.clone())
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_api_requires_authentication_and_persists_task_changes() {
    let harness = harness(Some("test-token"));
    let app = api_admin::router(harness.state.clone());
    let unauthenticated = app
        .clone()
        .oneshot(Request::get("/api/v1/tasks").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let task = r#"{"system_prompt":"Summarize clearly","llm_id":"groq","cache_ttl_seconds":60}"#;
    let request = Request::post("/api/v1/tasks/summarize")
        .header(header::AUTHORIZATION, "Bearer test-token")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(task))
        .unwrap();
    let created = app.clone().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    assert!(
        std::fs::read_to_string(&harness.state.config_path)
            .expect("read persisted configuration")
            .contains("summarize")
    );

    let request = Request::get("/api/v1/tasks")
        .header(header::AUTHORIZATION, "Bearer test-token")
        .body(Body::empty())
        .unwrap();
    let tasks = app.oneshot(request).await.unwrap();
    assert_eq!(tasks.status(), StatusCode::OK);
}
