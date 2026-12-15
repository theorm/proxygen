use crate::cache::CacheProvider;
use crate::client::openai_v1::OpenAiV1Client;
use arc_swap::ArcSwap;
use aws_sdk_s3::{Client as S3Client, primitives::ByteStream};
use aws_sdk_ssm::Client as SsmClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc, time::Duration};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ArcSwap<Config>>,
    pub config_store: ConfigStore,
    pub api_key_secrets: ApiKeySecrets,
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
    pub fn description(&self) -> String {
        match self {
            Self::Local(path) => format!("local file {}", path.display()),
            Self::S3 { bucket, key, .. } => format!("s3://{bucket}/{key}"),
        }
    }

    pub async fn from_environment(local_path: PathBuf) -> Result<Self, String> {
        let Ok(uri) = std::env::var("CONFIG_S3_URI") else {
            return Ok(Self::Local(local_path));
        };
        let (bucket, key) = parse_s3_uri(&uri)?;
        Ok(Self::S3 {
            client: S3Client::new(&load_aws_sdk_config().await),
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

    async fn read_config(&self) -> Result<Config, String> {
        let yaml = self.read().await?;
        serde_yaml::from_str(&yaml).map_err(|e| e.to_string())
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
/// Loads the default AWS SDK configuration shared by every AWS client.
async fn load_aws_sdk_config() -> aws_config::SdkConfig {
    aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await
}

/// Static description of one API key slot: which environment variables name its SSM
/// parameter and its plain fallback. One table drives resolution, persistence
/// filtering, and startup logging.
struct ApiKeySlot {
    index: usize,
    label: &'static str,
    parameter_variable: &'static str,
    fallback_variable: &'static str,
}

const API_KEY_SLOTS: [ApiKeySlot; 2] = [
    ApiKeySlot {
        index: 0,
        label: "public",
        parameter_variable: "PUBLIC_API_KEY_SSM_PARAMETER",
        fallback_variable: "PUBLIC_API_KEY",
    },
    ApiKeySlot {
        index: 1,
        label: "private",
        parameter_variable: "PRIVATE_API_KEY_SSM_PARAMETER",
        fallback_variable: "PRIVATE_API_KEY",
    },
];

impl ApiKeys {
    fn slot(&self, slot: &ApiKeySlot) -> &Option<String> {
        [&self.public, &self.private][slot.index]
    }

    fn slot_mut(&mut self, slot: &ApiKeySlot) -> &mut Option<String> {
        [&mut self.public, &mut self.private]
            .into_iter()
            .nth(slot.index)
            .expect("API key slot index is valid")
    }
}

/// API key values resolved from independent AWS SSM Parameter Store parameters at startup.
///
/// Set `PUBLIC_API_KEY_SSM_PARAMETER` and/or `PRIVATE_API_KEY_SSM_PARAMETER` to an SSM
/// parameter name (or ARN). A configured parameter replaces the corresponding value from
/// the configuration store or the plain environment variable fallback.
#[derive(Clone, Default)]
pub struct ApiKeySecrets {
    pub public: Option<SsmSecret>,
    pub private: Option<SsmSecret>,
}

#[derive(Clone)]
pub struct SsmSecret {
    pub parameter: String,
    pub value: String,
}

impl ApiKeySecrets {
    fn secret(&self, slot: &ApiKeySlot) -> Option<&SsmSecret> {
        [self.public.as_ref(), self.private.as_ref()][slot.index]
    }

    fn slot_mut(&mut self, slot: &ApiKeySlot) -> &mut Option<SsmSecret> {
        [&mut self.public, &mut self.private]
            .into_iter()
            .nth(slot.index)
            .expect("API key slot index is valid")
    }

    pub async fn from_environment() -> Result<Self, String> {
        let configured: Vec<(&ApiKeySlot, String)> = API_KEY_SLOTS
            .iter()
            .filter_map(|slot| Some((slot, ssm_parameter_name(slot.parameter_variable)?)))
            .collect();
        if configured.is_empty() {
            return Ok(Self::default());
        }
        let client = SsmClient::new(&load_aws_sdk_config().await);
        let mut secrets = Self::default();
        for (slot, parameter) in configured {
            let value = fetch_ssm_parameter(&client, slot.parameter_variable, &parameter).await?;
            *secrets.slot_mut(slot) = Some(SsmSecret { parameter, value });
        }
        Ok(secrets)
    }

    /// True when at least one API key slot is managed by an SSM parameter.
    fn manages_any(&self) -> bool {
        API_KEY_SLOTS.iter().any(|slot| self.secret(slot).is_some())
    }

    /// Copies the store's current value over each SSM-managed slot so that persisting
    /// never writes SSM secrets back and never erases stored values.
    fn restore_stored_values(&self, stored: &ApiKeys, resolved: &mut ApiKeys) {
        for slot in &API_KEY_SLOTS {
            if self.secret(slot).is_some() {
                *resolved.slot_mut(slot) = stored.slot(slot).clone();
            }
        }
    }
}

/// Resolves each API key with the documented precedence: SSM parameter, then stored
/// configuration value, then the plain environment variable.
fn resolve_api_keys(
    mut api_keys: ApiKeys,
    environment: impl Fn(&str) -> Option<String>,
    secrets: &ApiKeySecrets,
) -> ApiKeys {
    for slot in &API_KEY_SLOTS {
        let resolved = match secrets.secret(slot) {
            Some(secret) => Some(secret.value.clone()),
            None => api_keys
                .slot(slot)
                .clone()
                .or_else(|| environment(slot.fallback_variable)),
        };
        *api_keys.slot_mut(slot) = resolved;
    }
    api_keys
}

fn ssm_parameter_name(variable: &str) -> Option<String> {
    ssm_parameter_name_from(|name| std::env::var(name).ok(), variable)
}

fn ssm_parameter_name_from(
    environment: impl Fn(&str) -> Option<String>,
    variable: &str,
) -> Option<String> {
    environment(variable)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

async fn fetch_ssm_parameter(
    client: &SsmClient,
    variable: &str,
    parameter: &str,
) -> Result<String, String> {
    let response = client
        .get_parameter()
        .name(parameter)
        .with_decryption(true)
        .send()
        .await
        .map_err(|error| {
            format!("failed to read {variable} from AWS SSM parameter {parameter}: {error}")
        })?;
    let value = response
        .parameter()
        .and_then(|parameter| parameter.value())
        .ok_or_else(|| format!("AWS SSM parameter {parameter} ({variable}) has no value"))?;
    if value.is_empty() {
        return Err(format!(
            "AWS SSM parameter {parameter} ({variable}) is empty"
        ));
    }
    Ok(value.to_owned())
}

/// Logs where each API key was sourced from at startup without logging secret values.
pub fn log_api_key_sources(config: &Config, store: &ConfigStore, secrets: &ApiKeySecrets) {
    for slot in &API_KEY_SLOTS {
        match secrets.secret(slot) {
            Some(secret) => tracing::info!(
                api_key = slot.label,
                source = "aws-ssm",
                parameter = %secret.parameter,
                "API key loaded from AWS SSM Parameter Store"
            ),
            None if config.api_keys.slot(slot).is_some() => tracing::info!(
                api_key = slot.label,
                source = "config-or-environment",
                config_store = %store.description(),
                env_fallback = slot.fallback_variable,
                "API key loaded from configuration or environment"
            ),
            None => tracing::info!(
                api_key = slot.label,
                source = "none",
                "API key is not configured"
            ),
        }
    }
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
pub async fn load_config(
    store: &ConfigStore,
    api_key_secrets: &ApiKeySecrets,
) -> Result<Config, String> {
    let mut config = store.read_config().await?;
    config.api_keys = resolve_api_keys(
        config.api_keys,
        |variable| std::env::var(variable).ok(),
        api_key_secrets,
    );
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
    let config = load_config(&state.config_store, &state.api_key_secrets).await?;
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
    let mut config_to_write = config.clone();
    // Only SSM-managed slots need special handling: their live values are secrets that
    // must never be written back, so the store's current values are copied over them.
    // Deployments without SSM keys keep persisting the configuration unchanged.
    if state.api_key_secrets.manages_any() {
        let previous = state
            .config_store
            .read_config()
            .await
            .map_err(|e| format!("invalid stored configuration: {e}"))?;
        state
            .api_key_secrets
            .restore_stored_values(&previous.api_keys, &mut config_to_write.api_keys);
    }
    let yaml = serde_yaml::to_string(&config_to_write).map_err(|e| e.to_string())?;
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
        ApiKeySecrets, ApiKeys, AppState, Config, ConfigStore, ReasoningEffort, SsmSecret,
        StructuredOutputConfig, TaskConfig, default_schema_name, load_config,
        normalize_transform_scripts, parse_s3_uri, persist, reload_if_changed, resolve_api_keys,
        ssm_parameter_name_from,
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
            api_key_secrets: Default::default(),
            cache: Arc::new(crate::cache::moka::MokaCache::new()),
            client: crate::client::openai_v1::OpenAiV1Client::new().unwrap(),
        };
        assert!(!reload_if_changed(&state).await.unwrap());

        fs::write(&path, "public_port: 8081\ntasks: {}\nllms: {}\n").unwrap();
        assert!(reload_if_changed(&state).await.unwrap());
        assert_eq!(state.config.load().public_port, 8081);
    }

    #[tokio::test]
    async fn ssm_api_keys_override_config_and_are_not_persisted() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.yaml");
        fs::write(
            &path,
            "api_keys:\n  public: config-public\n  private: config-private\ntasks: {}\nllms: {}\n",
        )
        .unwrap();
        let store = ConfigStore::Local(path.clone());
        let secrets = ApiKeySecrets {
            public: Some(SsmSecret {
                parameter: "/proxygen/public".into(),
                value: "ssm-public".into(),
            }),
            private: Some(SsmSecret {
                parameter: "/proxygen/private".into(),
                value: "ssm-private".into(),
            }),
        };
        let config = load_config(&store, &secrets).await.unwrap();
        assert_eq!(config.api_keys.public.as_deref(), Some("ssm-public"));
        assert_eq!(config.api_keys.private.as_deref(), Some("ssm-private"));

        let state = AppState {
            config: Arc::new(ArcSwap::from_pointee(config.clone())),
            config_store: store,
            api_key_secrets: secrets,
            cache: Arc::new(crate::cache::moka::MokaCache::new()),
            client: crate::client::openai_v1::OpenAiV1Client::new().unwrap(),
        };
        persist(&state, config).await.unwrap();

        let stored: Config = serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        // Stored values survive the mutation; the SSM secrets are never written back.
        assert_eq!(stored.api_keys.public.as_deref(), Some("config-public"));
        assert_eq!(stored.api_keys.private.as_deref(), Some("config-private"));
        assert_eq!(
            state.config.load().api_keys.public.as_deref(),
            Some("ssm-public")
        );
        assert_eq!(
            state.config.load().api_keys.private.as_deref(),
            Some("ssm-private")
        );
    }

    #[tokio::test]
    async fn ssm_api_keys_are_not_persisted_when_the_store_has_none() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.yaml");
        fs::write(&path, "tasks: {}\nllms: {}\n").unwrap();
        let store = ConfigStore::Local(path.clone());
        let secrets = ApiKeySecrets {
            public: Some(SsmSecret {
                parameter: "/proxygen/public".into(),
                value: "ssm-public".into(),
            }),
            private: None,
        };
        let config = load_config(&store, &secrets).await.unwrap();
        assert_eq!(config.api_keys.public.as_deref(), Some("ssm-public"));
        assert_eq!(config.api_keys.private, None);

        let state = AppState {
            config: Arc::new(ArcSwap::from_pointee(config.clone())),
            config_store: store,
            api_key_secrets: secrets,
            cache: Arc::new(crate::cache::moka::MokaCache::new()),
            client: crate::client::openai_v1::OpenAiV1Client::new().unwrap(),
        };
        persist(&state, config).await.unwrap();

        let stored: Config = serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(stored.api_keys.public, None);
        assert_eq!(stored.api_keys.private, None);
    }

    #[test]
    fn api_key_resolution_prefers_ssm_then_config_then_environment_per_key() {
        let environment = |variable: &str| match variable {
            "PUBLIC_API_KEY" => Some("env-public".to_owned()),
            "PRIVATE_API_KEY" => Some("env-private".to_owned()),
            _ => None,
        };
        let raw = |public: &str, private: &str| ApiKeys {
            public: Some(public.to_owned()),
            private: Some(private.to_owned()),
        };
        let secrets = |public: bool, private: bool| ApiKeySecrets {
            public: public.then(|| SsmSecret {
                parameter: "/proxygen/public".into(),
                value: "ssm-public".into(),
            }),
            private: private.then(|| SsmSecret {
                parameter: "/proxygen/private".into(),
                value: "ssm-private".into(),
            }),
        };

        // SSM parameters win over stored config values and environment variables.
        let resolved = resolve_api_keys(
            raw("config-public", "config-private"),
            environment,
            &secrets(true, true),
        );
        assert_eq!(resolved.public.as_deref(), Some("ssm-public"));
        assert_eq!(resolved.private.as_deref(), Some("ssm-private"));

        // Slots are independent: only the public slot has an SSM parameter here.
        let resolved = resolve_api_keys(
            raw("config-public", "config-private"),
            environment,
            &secrets(true, false),
        );
        assert_eq!(resolved.public.as_deref(), Some("ssm-public"));
        assert_eq!(resolved.private.as_deref(), Some("config-private"));

        // Without SSM, stored config values win over the environment fallback.
        let resolved = resolve_api_keys(
            raw("config-public", "config-private"),
            environment,
            &secrets(false, false),
        );
        assert_eq!(resolved.public.as_deref(), Some("config-public"));
        assert_eq!(resolved.private.as_deref(), Some("config-private"));

        // Absent stored values fall back to the environment.
        let resolved = resolve_api_keys(ApiKeys::default(), environment, &secrets(false, false));
        assert_eq!(resolved.public.as_deref(), Some("env-public"));
        assert_eq!(resolved.private.as_deref(), Some("env-private"));
    }

    #[test]
    fn ssm_parameter_names_are_trimmed_and_blank_ignored() {
        let environment = |value: Option<&str>| {
            let value = value.map(str::to_owned);
            move |_: &str| value.clone()
        };

        assert_eq!(
            ssm_parameter_name_from(environment(Some("  /proxygen/public \n")), "VAR").as_deref(),
            Some("/proxygen/public")
        );
        assert_eq!(
            ssm_parameter_name_from(environment(Some("   ")), "VAR"),
            None
        );
        assert_eq!(ssm_parameter_name_from(environment(None), "VAR"), None);
    }
}
