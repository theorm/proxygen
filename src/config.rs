use crate::cache::CacheProvider;
use crate::client::groq::GroqClient;
use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ArcSwap<Config>>,
    pub config_path: PathBuf,
    pub cache: Arc<dyn CacheProvider>,
    pub client: GroqClient,
    pub public_api_key: Option<String>,
    pub private_api_key: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "public_port")]
    pub public_port: u16,
    #[serde(default = "admin_port")]
    pub admin_port: u16,
    #[serde(default)]
    pub tasks: BTreeMap<String, TaskConfig>,
    #[serde(default)]
    pub llms: BTreeMap<String, LlmConfig>,
}
fn public_port() -> u16 {
    8080
}
fn admin_port() -> u16 {
    9090
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskConfig {
    pub system_prompt: String,
    pub llm_id: String,
    #[serde(default)]
    pub fallback_llm_ids: Vec<String>,
    #[serde(default)]
    pub rhai_transform: Option<String>,
    #[serde(default)]
    pub cache_ttl_seconds: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key_env: String,
    pub model: String,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}
fn default_timeout() -> u64 {
    20
}
pub fn load_config(path: &Path) -> Result<Config, String> {
    serde_yaml::from_str(&fs::read_to_string(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}
pub fn persist(state: &AppState, config: Config) -> Result<(), String> {
    let yaml = serde_yaml::to_string(&config).map_err(|e| e.to_string())?;
    fs::write(&state.config_path, yaml).map_err(|e| e.to_string())?;
    state.config.store(Arc::new(config));
    Ok(())
}
