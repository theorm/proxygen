use crate::cache::CacheProvider;
use crate::client::openai_v1::OpenAiV1Client;
use arc_swap::ArcSwap;
use aws_sdk_s3::{Client as S3Client, primitives::ByteStream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc, time::Duration};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ArcSwap<Config>>,
    pub config_store: ConfigStore,
    pub cache: Arc<dyn CacheProvider>,
    pub client: OpenAiV1Client,
}

/// Where the mutable YAML configuration is stored.
///
/// Local files remain the default. Set `CONFIG_S3_URI=s3://bucket/key` to use S3.
#[derive(Clone)]
pub enum ConfigStore {
    Local(PathBuf),
    S3 {
        client: S3Client,
        bucket: String,
        key: String,
    },
}

impl ConfigStore {
    pub async fn from_environment(local_path: PathBuf) -> Result<Self, String> {
        let Ok(uri) = std::env::var("CONFIG_S3_URI") else {
            return Ok(Self::Local(local_path));
        };
        let (bucket, key) = parse_s3_uri(&uri)?;
        let sdk_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        Ok(Self::S3 {
            client: S3Client::new(&sdk_config),
            bucket,
            key,
        })
    }

    async fn read(&self) -> Result<String, String> {
        match self {
            Self::Local(path) => fs::read_to_string(path).map_err(|e| e.to_string()),
            Self::S3 {
                client,
                bucket,
                key,
            } => {
                let object = client
                    .get_object()
                    .bucket(bucket)
                    .key(key)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let bytes = object
                    .body
                    .collect()
                    .await
                    .map_err(|e| e.to_string())?
                    .into_bytes();
                String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())
            }
        }
    }

    async fn write(&self, yaml: String) -> Result<(), String> {
        match self {
            Self::Local(path) => fs::write(path, yaml).map_err(|e| e.to_string()),
            Self::S3 {
                client,
                bucket,
                key,
            } => client
                .put_object()
                .bucket(bucket)
                .key(key)
                .content_type("application/x-yaml")
                .body(ByteStream::from(yaml.into_bytes()))
                .send()
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
        }
    }
}

fn parse_s3_uri(uri: &str) -> Result<(String, String), String> {
    let path = uri
        .strip_prefix("s3://")
        .ok_or_else(|| "CONFIG_S3_URI must use the s3://bucket/key format".to_owned())?;
    let (bucket, key) = path
        .split_once('/')
        .ok_or_else(|| "CONFIG_S3_URI must include both a bucket and object key".to_owned())?;
    if bucket.is_empty() || key.is_empty() {
        return Err("CONFIG_S3_URI must include both a bucket and object key".to_owned());
    }
    Ok((bucket.to_owned(), key.to_owned()))
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "public_port")]
    pub public_port: u16,
    #[serde(default = "admin_port")]
    pub admin_port: u16,
    #[serde(default)]
    pub tasks: BTreeMap<String, TaskConfig>,
    #[serde(default)]
    pub llms: BTreeMap<String, LlmConfig>,
    #[serde(default)]
    pub api_keys: ApiKeys,
}

/// API keys are stored with the mutable configuration so administrator edits retain them.
/// When a value is absent, its corresponding environment variable remains a fallback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeys {
    pub public: Option<String>,
    pub private: Option<String>,
}

impl ApiKeys {
    fn fill_from_environment(&mut self) {
        fill_from_environment(&mut self.public, "PUBLIC_API_KEY");
        fill_from_environment(&mut self.private, "PRIVATE_API_KEY");
    }
}

fn fill_from_environment(value: &mut Option<String>, variable: &str) {
    if value.is_none() {
        *value = std::env::var(variable).ok();
    }
}
fn public_port() -> u16 {
    8080
}
fn admin_port() -> u16 {
    9090
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredOutputConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_structured_output_strict")]
    pub strict: bool,
    pub schema: Value,
}

impl StructuredOutputConfig {
    pub fn validate(&self, task_id: &str) -> Result<(), String> {
        if !self.schema.is_object() {
            return Err(format!(
                "task {task_id} structured_output.schema must be a JSON object"
            ));
        }
        if let Some(name) = self.name.as_deref()
            && !is_valid_schema_name(name)
        {
            return Err(format!(
                "task {task_id} structured_output.name must be 1-64 ASCII alphanumeric, '_' or '-' characters"
            ));
        }
        Ok(())
    }

    pub fn resolved_name(&self, task_id: &str) -> String {
        if let Some(name) = self.name.as_deref().filter(|name| !name.is_empty()) {
            return name.to_owned();
        }
        default_schema_name(task_id)
    }

    fn normalize(&mut self) {
        self.name = self
            .name
            .take()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
    }
}

fn default_structured_output_strict() -> bool {
    true
}

pub fn is_valid_schema_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

pub fn default_schema_name(task_id: &str) -> String {
    let sanitized: String = task_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if sanitized.is_empty() {
        "response".to_owned()
    } else {
        sanitized
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
}

fn default_temperature() -> Option<f64> {
    Some(0.0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskConfig {
    pub system_prompt: String,
    pub llm_id: String,
    #[serde(default)]
    pub fallback_llm_ids: Vec<String>,
    #[serde(default)]
    pub rhai_transform: Option<String>,
    #[serde(default)]
    pub sample_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<StructuredOutputConfig>,
    #[serde(default = "default_temperature")]
    pub temperature: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "thinking_effort"
    )]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub cache_ttl_seconds: u64,
}

impl TaskConfig {
    fn normalize(&mut self) {
        if self.temperature == Some(0.0) {
            self.temperature = Some(0.0);
        }
        if let Some(structured_output) = self.structured_output.as_mut() {
            structured_output.normalize();
        }
    }

    fn validate(&self, id: &str) -> Result<(), String> {
        if let Some(temperature) = self.temperature
            && (!temperature.is_finite() || !(0.0..=2.0).contains(&temperature))
        {
            return Err(format!("task {id} temperature must be between 0.0 and 2.0"));
        }
        if let Some(structured_output) = self.structured_output.as_ref() {
            structured_output.validate(id)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub model: String,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "default_supports_structured_output")]
    pub supports_structured_output: bool,
}

fn default_supports_structured_output() -> bool {
    true
}

impl LlmConfig {
    fn resolve_api_key(&mut self, id: &str) -> Result<(), String> {
        if self.api_key.is_none() {
            self.api_key = self
                .api_key_env
                .as_deref()
                .and_then(|variable| std::env::var(variable).ok());
        }
        self.validate_api_key(id)
    }

    fn validate_api_key(&self, id: &str) -> Result<(), String> {
        (self.api_key.is_some() || self.api_key_env.is_some())
            .then_some(())
            .ok_or_else(|| format!("LLM {id} must specify either api_key or api_key_env"))
    }
}

fn default_timeout() -> u64 {
    20
}
pub async fn load_config(store: &ConfigStore) -> Result<Config, String> {
    let mut config: Config =
        serde_yaml::from_str(&store.read().await?).map_err(|e| e.to_string())?;
    config.api_keys.fill_from_environment();
    normalize_tasks(&mut config);
    config
        .llms
        .iter_mut()
        .try_for_each(|(id, llm)| llm.resolve_api_key(id))?;
    config
        .tasks
        .iter()
        .try_for_each(|(id, task)| task.validate(id))?;
    Ok(config)
}

/// Loads the backing store and atomically swaps the live configuration when it changed.
///
/// This works for both local files and S3 objects because each invocation reads the store
/// afresh. Invalid or unavailable updates leave the last known-good configuration in place.
pub async fn reload_if_changed(state: &AppState) -> Result<bool, String> {
    let config = load_config(&state.config_store).await?;
    if state.config.load_full().as_ref() == &config {
        return Ok(false);
    }
    state.config.store(Arc::new(config));
    Ok(true)
}

/// Starts periodic configuration refreshes for the configured backing store.
///
/// Local files are checked every five seconds, while S3 is checked every minute to avoid
/// unnecessary object requests.
pub fn start_hot_reload(state: AppState) {
    let interval = match &state.config_store {
        ConfigStore::Local(_) => Duration::from_secs(5),
        ConfigStore::S3 { .. } => Duration::from_secs(60),
    };
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            match reload_if_changed(&state).await {
                Ok(true) => tracing::info!("configuration hot reloaded"),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, "configuration hot reload failed; retaining current configuration")
                }
            }
        }
    });
}
pub async fn persist(state: &AppState, mut config: Config) -> Result<(), String> {
    normalize_tasks(&mut config);
    config
        .llms
        .iter()
        .try_for_each(|(id, llm)| llm.validate_api_key(id))?;
    config
        .tasks
        .iter()
        .try_for_each(|(id, task)| task.validate(id))?;
    normalize_transform_scripts(&mut config);
    let yaml = serde_yaml::to_string(&config).map_err(|e| e.to_string())?;
    state.config_store.write(yaml).await?;
    // Private admin mutations use this path, so their successful changes are live now
    // instead of waiting for the next store poll.
    state.config.store(Arc::new(config));
    Ok(())
}

fn normalize_tasks(config: &mut Config) {
    for task in config.tasks.values_mut() {
        task.normalize();
    }
}

fn normalize_transform_scripts(config: &mut Config) {
    for script in config
        .tasks
        .values_mut()
        .filter_map(|task| task.rhai_transform.as_mut())
    {
        if script.contains("\\n") {
            *script = script.replace("\\n", "\n");
        }
        // Trailing whitespace on a line, or a leading/trailing blank line, makes
        // serde_yaml/libyaml fall back to a quoted flow scalar instead of a
        // multiline literal block (`|-`), which is what produces one-liner output.
        *script = script
            .lines()
            .map(|line| line.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
            .trim_matches('\n')
            .to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AppState, Config, ConfigStore, ReasoningEffort, StructuredOutputConfig, TaskConfig,
        default_schema_name, normalize_transform_scripts, parse_s3_uri, reload_if_changed,
    };
    use arc_swap::ArcSwap;
    use serde_json::json;
    use std::{fs, sync::Arc};
    use tempfile::tempdir;

    #[test]
    fn parses_s3_uri() {
        assert_eq!(
            parse_s3_uri("s3://configs/prod/config.yaml").unwrap(),
            ("configs".to_owned(), "prod/config.yaml".to_owned())
        );
    }

    #[test]
    fn serializes_multiline_transforms_as_yaml_blocks() {
        let config = Config {
            public_port: 8080,
            admin_port: 9090,
            tasks: [(
                "task".to_owned(),
                TaskConfig {
                    system_prompt: "system".into(),
                    llm_id: "llm".into(),
                    fallback_llm_ids: vec![],
                    rhai_transform: Some("fn transform(item) {\\n  item\\n}".into()),
                    sample_input: None,
                    structured_output: None,
                    temperature: Some(0.0),
                    reasoning_effort: None,
                    cache_ttl_seconds: 0,
                },
            )]
            .into(),
            llms: Default::default(),
            api_keys: Default::default(),
        };

        let mut config = config;
        normalize_transform_scripts(&mut config);
        let yaml = serde_yaml::to_string(&config).expect("serialize config");
        assert!(
            yaml.contains("rhai_transform: |-\n      fn transform(item) {\n        item\n      }")
        );
        assert_eq!(serde_yaml::from_str::<Config>(&yaml).unwrap(), config);
    }

    #[test]
    fn serializes_transforms_with_leading_blank_line_and_trailing_whitespace_as_yaml_blocks() {
        let config = Config {
            public_port: 8080,
            admin_port: 9090,
            tasks: [(
                "task".to_owned(),
                TaskConfig {
                    system_prompt: "system".into(),
                    llm_id: "llm".into(),
                    fallback_llm_ids: vec![],
                    rhai_transform: Some("\nfn transform(item) {   \n  item\n}\n".into()),
                    sample_input: None,
                    structured_output: None,
                    temperature: Some(0.0),
                    reasoning_effort: None,
                    cache_ttl_seconds: 0,
                },
            )]
            .into(),
            llms: Default::default(),
            api_keys: Default::default(),
        };

        let mut config = config;
        normalize_transform_scripts(&mut config);
        let yaml = serde_yaml::to_string(&config).expect("serialize config");
        assert!(
            yaml.contains("rhai_transform: |-\n      fn transform(item) {\n        item\n      }")
        );
        assert_eq!(serde_yaml::from_str::<Config>(&yaml).unwrap(), config);
    }

    #[test]
    fn rejects_incomplete_s3_uri() {
        assert!(parse_s3_uri("s3://configs").is_err());
        assert!(parse_s3_uri("https://configs/key").is_err());
    }

    #[test]
    fn structured_output_defaults_and_validation() {
        let yaml = r#"
tasks:
  extract:
    system_prompt: Extract fields
    llm_id: primary
    structured_output:
      schema:
        type: object
        properties:
          name:
            type: string
        required: [name]
        additionalProperties: false
llms:
  primary:
    base_url: https://api.example.test/v1
    api_key: secret
    model: gpt-4o-mini
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert!(config.llms["primary"].supports_structured_output);
        let structured = config.tasks["extract"]
            .structured_output
            .as_ref()
            .expect("structured output");
        assert!(structured.strict);
        assert_eq!(structured.name, None);
        assert_eq!(structured.resolved_name("extract"), "extract");
        assert!(structured.validate("extract").is_ok());

        let invalid_schema = StructuredOutputConfig {
            name: None,
            strict: true,
            schema: json!(["not", "an", "object"]),
        };
        assert!(invalid_schema.validate("extract").is_err());

        let invalid_name = StructuredOutputConfig {
            name: Some("bad name!".into()),
            strict: true,
            schema: json!({"type": "object"}),
        };
        assert!(invalid_name.validate("extract").is_err());

        assert_eq!(default_schema_name("my.task/v1"), "my_task_v1");
        assert_eq!(default_schema_name(""), "response");
        assert_eq!(default_schema_name(&"a".repeat(80)).len(), 64);
    }

    #[test]
    fn temperature_and_reasoning_effort_defaults_and_validation() {
        let yaml = r#"
tasks:
  default_task:
    system_prompt: Default
    llm_id: primary
  tuned_task:
    system_prompt: Tuned
    llm_id: primary
    temperature: 0.7
    thinking_effort: high
  omitted_temp:
    system_prompt: Reasoning model
    llm_id: primary
    temperature: null
    reasoning_effort: medium
llms: {}
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.tasks["default_task"].temperature, Some(0.0));
        assert_eq!(config.tasks["default_task"].reasoning_effort, None);
        assert_eq!(config.tasks["tuned_task"].temperature, Some(0.7));
        assert_eq!(
            config.tasks["tuned_task"].reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert_eq!(config.tasks["omitted_temp"].temperature, None);
        assert_eq!(
            config.tasks["omitted_temp"].reasoning_effort,
            Some(ReasoningEffort::Medium)
        );

        let mut invalid = config.tasks["default_task"].clone();
        invalid.temperature = Some(2.5);
        assert!(invalid.validate("default_task").is_err());
        invalid.temperature = Some(-0.1);
        assert!(invalid.validate("default_task").is_err());
        invalid.temperature = Some(f64::NAN);
        assert!(invalid.validate("default_task").is_err());

        // Round-tripping null temperature preserves None rather than falling back to 0.0.
        let serialized = serde_yaml::to_string(&config).unwrap();
        let reparsed: Config = serde_yaml::from_str(&serialized).unwrap();
        assert_eq!(reparsed.tasks["omitted_temp"].temperature, None);
        assert_eq!(reparsed.tasks["default_task"].temperature, Some(0.0));
    }

    #[tokio::test]
    async fn reloads_changed_local_configuration() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.yaml");
        fs::write(&path, "tasks: {}\nllms: {}\n").unwrap();
        let state = AppState {
            config: Arc::new(ArcSwap::from_pointee(Config {
                public_port: 8080,
                admin_port: 9090,
                tasks: Default::default(),
                llms: Default::default(),
                api_keys: Default::default(),
            })),
            config_store: ConfigStore::Local(path.clone()),
            cache: Arc::new(crate::cache::moka::MokaCache::new()),
            client: crate::client::openai_v1::OpenAiV1Client::new().unwrap(),
        };
        assert!(!reload_if_changed(&state).await.unwrap());

        fs::write(&path, "public_port: 8081\ntasks: {}\nllms: {}\n").unwrap();
        assert!(reload_if_changed(&state).await.unwrap());
        assert_eq!(state.config.load().public_port, 8081);
    }
}
