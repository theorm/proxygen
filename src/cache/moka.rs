use super::CacheProvider;
use async_trait::async_trait;
use moka::future::Cache;
use serde_json::Value;
use std::time::{Duration, Instant};
const MAX_CACHE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
struct Entry {
    value: Value,
    expires_at: Instant,
    weight: u32,
}
pub struct MokaCache {
    cache: Cache<String, Entry>,
}

impl Default for MokaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MokaCache {
    pub fn new() -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(MAX_CACHE_BYTES)
                .weigher(|key: &String, entry: &Entry| {
                    key.len()
                        .saturating_add(entry.weight as usize)
                        .min(u32::MAX as usize) as u32
                })
                .build(),
        }
    }
}
#[async_trait]
impl CacheProvider for MokaCache {
    async fn get(&self, key: &str) -> Option<Value> {
        let entry = self.cache.get(key).await?;
        if entry.expires_at > Instant::now() {
            Some(entry.value)
        } else {
            self.cache.invalidate(key).await;
            None
        }
    }
    async fn set(&self, key: &str, value: Value, ttl_seconds: u64) {
        let weight = value_weight(&value);
        self.cache
            .insert(
                key.to_owned(),
                Entry {
                    value,
                    expires_at: Instant::now() + Duration::from_secs(ttl_seconds),
                    weight,
                },
            )
            .await;
    }
}

// A bounded-by-entry cache can retain gigabytes of JSON. Estimate value bytes without a
// second JSON serialization so the 512 MB Lambda process has a predictable cache budget.
fn value_weight(value: &Value) -> u32 {
    match value {
        Value::Null | Value::Bool(_) => 1,
        Value::Number(_) => 8,
        Value::String(value) => value.len().min(u32::MAX as usize) as u32,
        Value::Array(values) => values.iter().fold(2_u32, |size, value| {
            size.saturating_add(value_weight(value))
        }),
        Value::Object(values) => values.iter().fold(2_u32, |size, (key, value)| {
            size.saturating_add(key.len().min(u32::MAX as usize) as u32)
                .saturating_add(value_weight(value))
        }),
    }
}
