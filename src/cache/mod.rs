use async_trait::async_trait;
use serde_json::Value;
pub mod moka;
#[async_trait]
pub trait CacheProvider: Send + Sync {
    async fn get(&self, key: &str) -> Option<Value>;
    async fn set(&self, key: &str, value: Value, ttl_seconds: u64);
}
