use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

use self::dynamodb::DynamoDbCache;
use self::layered::LayeredCache;
use self::moka::MokaCache;

pub mod dynamodb;
pub mod layered;
pub mod moka;

pub const DEFAULT_DYNAMODB_CACHE_KEY_PREFIX: &str = "proxygen:";

#[async_trait]
pub trait CacheProvider: Send + Sync {
    async fn get(&self, key: &str) -> Option<Value>;
    async fn set(&self, key: &str, value: Value, ttl_seconds: u64);
}

/// Builds an in-process Moka cache, optionally layered over DynamoDB when
/// `DYNAMODB_CACHE_TABLE` is configured. `DYNAMODB_CACHE_KEY_PREFIX` defaults to `proxygen:`.
pub async fn from_environment() -> Result<Arc<dyn CacheProvider>, String> {
    let memory: Arc<dyn CacheProvider> = Arc::new(MokaCache::new());
    let Ok(table_name) = std::env::var("DYNAMODB_CACHE_TABLE") else {
        return Ok(memory);
    };
    if table_name.is_empty() {
        return Err("DYNAMODB_CACHE_TABLE must not be empty".to_owned());
    }

    let key_prefix = std::env::var("DYNAMODB_CACHE_KEY_PREFIX")
        .ok()
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or_else(|| DEFAULT_DYNAMODB_CACHE_KEY_PREFIX.to_owned());
    let sdk_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let region = sdk_config
        .region()
        .map_or("<not configured>", |region| region.as_ref());
    tracing::info!(
        table_name = %table_name,
        region,
        partition_key = "cache_key",
        "DynamoDB response cache enabled"
    );
    let backend: Arc<dyn CacheProvider> = Arc::new(DynamoDbCache::new(
        aws_sdk_dynamodb::Client::new(&sdk_config),
        table_name,
        key_prefix,
    ));
    Ok(Arc::new(LayeredCache::new(memory, backend)))
}
