use arc_swap::ArcSwap;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    routing::get,
};
use proxygen::{
    api_admin,
    api_public::{self, textgen::task_history_key},
    cache::{CacheProvider, moka::MokaCache},
    client::groq::GroqClient,
    config::{ApiKeys, AppState, Config, ConfigStore},
};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

struct Harness {
    state: AppState,
    _temp_dir: TempDir,
}

fn harness(public_api_key: Option<&str>, private_api_key: Option<&str>) -> Harness {
    let temp_dir = TempDir::new().expect("create temporary test directory");
    let cache: Arc<dyn CacheProvider> = Arc::new(MokaCache::new());

    Harness {
        state: AppState {
            config: Arc::new(ArcSwap::from_pointee(Config {
                public_port: 0,
                admin_port: 0,
                tasks: Default::default(),
                llms: Default::default(),
                api_keys: ApiKeys {
                    public: public_api_key.map(str::to_owned),
                    private: private_api_key.map(str::to_owned),
                },
            })),
            config_store: ConfigStore::Local(temp_dir.path().join("config.yaml")),
            cache,
            client: GroqClient::new().expect("create HTTP client"),
        },
        _temp_dir: temp_dir,
    }
}

#[tokio::test]
async fn public_health_endpoint_is_available() {
    let harness = harness(None, None);
    let response = api_public::router(harness.state.clone())
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["git_hash"], proxygen::GIT_HASH);
}

#[tokio::test]
async fn public_api_accepts_public_or_private_keys() {
    let harness = harness(Some("public-key"), Some("private-key"));
    let app = api_public::router(harness.state);

    let unauthenticated = app
        .clone()
        .oneshot(
            Request::post("/textgen/missing")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("[]"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    for key in ["public-key", "private-key"] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/textgen/missing")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-api-key", key)
                    .body(Body::from("[]"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    let get_response = app
        .clone()
        .oneshot(
            Request::get("/textgen/missing?inputs=%5B%22example%22%5D")
                .header("x-api-key", "public-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_response.status(), StatusCode::NOT_FOUND);

    let invalid_get_response = app
        .oneshot(
            Request::get("/textgen/missing?inputs=not-json")
                .header("x-api-key", "public-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_get_response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn swagger_exposes_api_key_authorization() {
    let harness = harness(Some("public-key"), Some("private-key"));
    let response = api_public::router(harness.state)
        .oneshot(
            Request::get("/api-doc/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let document: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(document["info"]["version"], proxygen::GIT_HASH);
    assert_eq!(
        document["components"]["securitySchemes"]["ApiKey"]["name"],
        "X-API-Key"
    );
    assert_eq!(
        document["paths"]["/textgen/{task}"]["post"]["security"],
        serde_json::json!([{"ApiKey": []}])
    );
    assert_eq!(
        document["paths"]["/textgen/{task}"]["get"]["parameters"][1]["name"],
        "inputs"
    );
}

#[tokio::test]
async fn admin_api_requires_authentication_and_persists_task_changes() {
    let harness = harness(Some("public-key"), Some("private-key"));
    let app = api_admin::router(harness.state.clone());
    let unauthenticated = app
        .clone()
        .oneshot(Request::get("/api/v1/tasks").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let public_key = app
        .clone()
        .oneshot(
            Request::get("/api/v1/tasks")
                .header("x-api-key", "public-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(public_key.status(), StatusCode::UNAUTHORIZED);

    let task = r#"{"system_prompt":"Summarize clearly","llm_id":"groq","cache_ttl_seconds":60}"#;
    let request = Request::post("/api/v1/tasks/summarize")
        .header("x-api-key", "private-key")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(task))
        .unwrap();
    let created = app.clone().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    assert!(
        std::fs::read_to_string(temp_dir_config_path(&harness.state))
            .expect("read persisted configuration")
            .contains("summarize")
    );

    let request = Request::get("/api/v1/tasks")
        .header("x-api-key", "private-key")
        .body(Body::empty())
        .unwrap();
    let tasks = app.oneshot(request).await.unwrap();
    assert_eq!(tasks.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_can_test_an_unsaved_transform() {
    let harness = harness(None, Some("private-key"));
    let app = api_admin::router(harness.state);

    let request = Request::post("/api/v1/tasks/test-transform")
        .header("x-api-key", "private-key")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"rhai_transform":"fn transform(input) { input * 2 }","sample_input":[2,3]}"#,
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body.as_ref(), b"[4,6]");

    let request = Request::post("/api/v1/tasks/test-transform")
        .header("x-api-key", "private-key")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"rhai_transform":"fn transform(input) { nope }","sample_input":[1]}"#,
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn admin_returns_a_limited_task_cache_history() {
    let harness = harness(None, Some("private-key"));
    harness.state.config.rcu(|config| {
        let mut config = (**config).clone();
        config.tasks.insert(
            "summarize".to_owned(),
            proxygen::config::TaskConfig {
                system_prompt: "Summarize".to_owned(),
                llm_id: "groq".to_owned(),
                fallback_llm_ids: vec![],
                rhai_transform: None,
                sample_input: None,
                cache_ttl_seconds: 60,
            },
        );
        Arc::new(config)
    });
    harness
        .state
        .cache
        .set(
            &task_history_key("summarize"),
            serde_json::json!(["missing", "second", "first"]),
            60,
        )
        .await;
    harness
        .state
        .cache
        .set(
            "second",
            serde_json::json!({
                "request": [2],
                "response": {"text": "second"},
                "task": {"system_prompt": "Summarize"}
            }),
            60,
        )
        .await;
    harness
        .state
        .cache
        .set(
            "first",
            serde_json::json!({
                "request": [1],
                "response": {"text": "first"},
                "task": {"system_prompt": "Summarize"}
            }),
            60,
        )
        .await;

    let response = api_admin::router(harness.state)
        .oneshot(
            Request::get("/api/v1/tasks/summarize/history?limit=1")
                .header("x-api-key", "private-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!([{
            "request": [2],
            "response": {"text": "second"},
            "task": {"system_prompt": "Summarize"}
        }])
    );
}

fn temp_dir_config_path(state: &AppState) -> &std::path::Path {
    match &state.config_store {
        ConfigStore::Local(path) => path,
        ConfigStore::S3 { .. } => panic!("test harness uses a local config store"),
    }
}

#[tokio::test]
async fn admin_can_be_mounted_under_the_public_port() {
    let harness = harness(Some("public-key"), Some("private-key"));
    let app = Router::new()
        .merge(api_public::router(harness.state.clone()))
        .route(
            "/admin",
            get(|| async { axum::response::Redirect::permanent("/admin/") }),
        )
        .route("/admin/", get(api_admin::ui::asset))
        .nest("/admin", api_admin::router(harness.state));

    let health = app
        .clone()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    let admin_ui = app
        .clone()
        .oneshot(Request::get("/admin/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(admin_ui.status(), StatusCode::OK);

    let admin_stylesheet = app
        .clone()
        .oneshot(
            Request::get("/admin/style.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_stylesheet.status(), StatusCode::OK);

    let admin_script = app
        .clone()
        .oneshot(Request::get("/admin/app.js").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(admin_script.status(), StatusCode::OK);

    let admin = app
        .oneshot(
            Request::get("/admin/api/v1/tasks")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn standalone_admin_listener_also_exposes_public_api() {
    let harness = harness(Some("public-key"), Some("private-key"));
    let app = api_admin::standalone_router(harness.state);

    let admin_ui = app
        .clone()
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(admin_ui.status(), StatusCode::OK);

    let health = app
        .clone()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    let health_body = to_bytes(health.into_body(), usize::MAX).await.unwrap();
    let health_json: serde_json::Value = serde_json::from_slice(&health_body).unwrap();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["git_hash"], proxygen::GIT_HASH);

    // Admin API still requires the private key and rejects the public key.
    let admin_public_key = app
        .clone()
        .oneshot(
            Request::get("/api/v1/tasks")
                .header("x-api-key", "public-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_public_key.status(), StatusCode::UNAUTHORIZED);

    let admin_private_key = app
        .clone()
        .oneshot(
            Request::get("/api/v1/tasks")
                .header("x-api-key", "private-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_private_key.status(), StatusCode::OK);

    // Public textgen endpoint is served on the admin listener with public API auth.
    let textgen_unauth = app
        .clone()
        .oneshot(
            Request::post("/textgen/missing")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("[]"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(textgen_unauth.status(), StatusCode::UNAUTHORIZED);

    for key in ["public-key", "private-key"] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/textgen/missing")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-api-key", key)
                    .body(Body::from("[]"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(body.as_ref(), b"unknown task");
    }

    let openapi = app
        .oneshot(
            Request::get("/api-doc/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(openapi.status(), StatusCode::OK);
}
