use arc_swap::ArcSwap;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    routing::{get, post},
};
use proxygen::{
    api_admin,
    api_public::{
        self,
        textgen::{LLM_DURATION_HEADER, task_history_key},
    },
    cache::{CacheProvider, moka::MokaCache},
    client::openai_v1::OpenAiV1Client,
    config::{
        ApiKeys, AppState, Config, ConfigStore, LlmConfig, ReasoningEffort, StructuredOutputConfig,
        TaskConfig,
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::net::TcpListener;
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
            api_key_secrets: Default::default(),
            cache,
            client: OpenAiV1Client::new().expect("create HTTP client"),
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
                structured_output: None,
                temperature: Some(0.0),
                reasoning_effort: None,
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

#[tokio::test]
async fn admin_persists_and_validates_structured_output_config() {
    let harness = harness(None, Some("private-key"));
    let app = api_admin::router(harness.state.clone());

    let llm_payload = json!({
        "base_url": "https://api.example.test/openai/v1",
        "api_key": "secret",
        "model": "legacy-model",
        "timeout_seconds": 15,
        "supports_structured_output": false
    });
    let llm_response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/llms/legacy")
                .header("x-api-key", "private-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(llm_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(llm_response.status(), StatusCode::CREATED);

    let llms_response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/llms")
                .header("x-api-key", "private-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let llms_body = to_bytes(llms_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let llms: Value = serde_json::from_slice(&llms_body).unwrap();
    assert_eq!(llms["legacy"]["supports_structured_output"], json!(false));

    let invalid_schema_task = json!({
        "system_prompt": "Extract",
        "llm_id": "legacy",
        "structured_output": {
            "schema": ["not", "an", "object"]
        }
    });
    let invalid_schema_response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/tasks/bad-schema")
                .header("x-api-key", "private-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(invalid_schema_task.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_schema_response.status(), StatusCode::BAD_REQUEST);

    let invalid_name_task = json!({
        "system_prompt": "Extract",
        "llm_id": "legacy",
        "structured_output": {
            "name": "bad name!",
            "schema": { "type": "object" }
        }
    });
    let invalid_name_response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/tasks/bad-name")
                .header("x-api-key", "private-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(invalid_name_task.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_name_response.status(), StatusCode::BAD_REQUEST);

    let invalid_temp_task = json!({
        "system_prompt": "Extract",
        "llm_id": "legacy",
        "temperature": 2.5
    });
    let invalid_temp_response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/tasks/bad-temp")
                .header("x-api-key", "private-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(invalid_temp_task.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_temp_response.status(), StatusCode::BAD_REQUEST);

    let valid_task = json!({
        "system_prompt": "Extract person",
        "llm_id": "legacy",
        "temperature": 0.6,
        "reasoning_effort": "high",
        "structured_output": {
            "name": "  ",
            "strict": false,
            "schema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        }
    });
    let created = app
        .clone()
        .oneshot(
            Request::post("/api/v1/tasks/extract")
                .header("x-api-key", "private-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(valid_task.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);

    let tasks_response = app
        .oneshot(
            Request::get("/api/v1/tasks")
                .header("x-api-key", "private-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let tasks_body = to_bytes(tasks_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let tasks: Value = serde_json::from_slice(&tasks_body).unwrap();
    assert_eq!(tasks["extract"]["temperature"], json!(0.6));
    assert_eq!(tasks["extract"]["reasoning_effort"], json!("high"));
    assert_eq!(
        tasks["extract"]["structured_output"]["strict"],
        json!(false)
    );
    assert!(tasks["extract"]["structured_output"].get("name").is_none());
    assert_eq!(
        tasks["extract"]["structured_output"]["schema"]["type"],
        json!("object")
    );
}

#[tokio::test]
async fn textgen_sends_structured_output_schema_and_falls_back_when_llm_lacks_support() {
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured_for_handler = captured.clone();

    let mock_provider = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |Json(payload): Json<Value>| {
            let captured = captured_for_handler.clone();
            async move {
                captured.lock().unwrap().push(payload.clone());
                let reply = if payload.get("response_format").is_some() {
                    r#"{"summary":"structured ok","count":1}"#
                } else {
                    "plain response"
                };
                Json(json!({
                    "choices": [{
                        "message": { "content": reply }
                    }]
                }))
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, mock_provider).await.unwrap();
    });

    let base_url = format!("http://{addr}/openai/v1");
    let schema = json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string" },
            "count": { "type": "integer" }
        },
        "required": ["summary", "count"],
        "additionalProperties": false
    });

    let harness = harness(None, None);
    harness.state.config.rcu(|config| {
        let mut config = (**config).clone();
        config.llms.insert(
            "no-schema".to_owned(),
            LlmConfig {
                base_url: base_url.clone(),
                api_key: Some("mock-key".to_owned()),
                api_key_env: None,
                model: "legacy-model".to_owned(),
                timeout_seconds: 10,
                supports_structured_output: false,
            },
        );
        config.llms.insert(
            "with-schema".to_owned(),
            LlmConfig {
                base_url: base_url.clone(),
                api_key: Some("mock-key".to_owned()),
                api_key_env: None,
                model: "structured-model".to_owned(),
                timeout_seconds: 10,
                supports_structured_output: true,
            },
        );
        config.tasks.insert(
            "extract".to_owned(),
            TaskConfig {
                system_prompt: "Extract summary".to_owned(),
                llm_id: "no-schema".to_owned(),
                fallback_llm_ids: vec!["with-schema".to_owned()],
                rhai_transform: None,
                sample_input: None,
                structured_output: Some(StructuredOutputConfig {
                    name: None,
                    strict: true,
                    schema: schema.clone(),
                }),
                temperature: Some(0.3),
                reasoning_effort: Some(ReasoningEffort::Medium),
                cache_ttl_seconds: 0,
            },
        );
        config.tasks.insert(
            "unsupported-only".to_owned(),
            TaskConfig {
                system_prompt: "Extract summary".to_owned(),
                llm_id: "no-schema".to_owned(),
                fallback_llm_ids: vec![],
                rhai_transform: None,
                sample_input: None,
                structured_output: Some(StructuredOutputConfig {
                    name: Some("custom_name".to_owned()),
                    strict: true,
                    schema: schema.clone(),
                }),
                temperature: Some(0.0),
                reasoning_effort: None,
                cache_ttl_seconds: 0,
            },
        );
        config.tasks.insert(
            "plain".to_owned(),
            TaskConfig {
                system_prompt: "Just respond".to_owned(),
                llm_id: "no-schema".to_owned(),
                fallback_llm_ids: vec![],
                rhai_transform: None,
                sample_input: None,
                structured_output: None,
                temperature: None,
                reasoning_effort: None,
                cache_ttl_seconds: 60,
            },
        );
        Arc::new(config)
    });

    let app = api_public::router(harness.state);

    // 1. Primary LLM lacks structured output support -> skips it and falls back to `with-schema`.
    let response = app
        .clone()
        .oneshot(
            Request::post("/textgen/extract")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"["hello"]"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let llm_duration = response
        .headers()
        .get(LLM_DURATION_HEADER)
        .expect("x-llm-duration-ms header on cache miss")
        .to_str()
        .unwrap();
    assert!(llm_duration.parse::<u128>().is_ok());
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"content": {"summary": "structured ok", "count": 1}})
    );

    {
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], json!("structured-model"));
        assert_eq!(requests[0]["temperature"], json!(0.3));
        assert_eq!(requests[0]["reasoning_effort"], json!("medium"));
        assert_eq!(
            requests[0]["response_format"],
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "extract",
                    "strict": true,
                    "schema": schema
                }
            })
        );
    }

    // 2. Only LLM configured does not support structured output -> 502 without calling provider.
    let unsupported = app
        .clone()
        .oneshot(
            Request::post("/textgen/unsupported-only")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"["hello"]"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsupported.status(), StatusCode::BAD_GATEWAY);
    let err_body = to_bytes(unsupported.into_body(), usize::MAX).await.unwrap();
    assert!(
        std::str::from_utf8(&err_body)
            .unwrap()
            .contains("llm does not support structured output")
    );
    assert_eq!(captured.lock().unwrap().len(), 1);

    // 3. Plain task without structured output works on `no-schema` and omits `response_format`.
    let plain = app
        .clone()
        .oneshot(
            Request::post("/textgen/plain")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"["hello"]"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain.status(), StatusCode::OK);
    assert_eq!(plain.headers().get("x-cache").unwrap(), "MISS");
    assert!(plain.headers().get(LLM_DURATION_HEADER).is_some());
    let plain_body = to_bytes(plain.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&plain_body).unwrap(),
        json!({"content": "plain response"})
    );

    // 4. Subsequent identical cached request returns HIT without `x-llm-duration-ms`.
    let cached = app
        .oneshot(
            Request::post("/textgen/plain")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"["hello"]"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cached.status(), StatusCode::OK);
    assert_eq!(cached.headers().get("x-cache").unwrap(), "HIT");
    assert!(cached.headers().get(LLM_DURATION_HEADER).is_none());
    {
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["model"], json!("legacy-model"));
        assert!(requests[1].get("temperature").is_none());
        assert!(requests[1].get("reasoning_effort").is_none());
        assert!(requests[1].get("response_format").is_none());
    }

    server.abort();
}
