use super::CacheProvider;
use async_trait::async_trait;
use aws_sdk_dynamodb::{Client, types::AttributeValue};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CACHE_KEY_ATTRIBUTE: &str = "cache_key";
const VALUE_ATTRIBUTE: &str = "value";
const EXPIRES_AT_ATTRIBUTE: &str = "expires_at";

/// A DynamoDB-backed cache.
///
/// The table must use `cache_key` as its partition key. Items have a string JSON `value`
/// and numeric Unix `expires_at`; configure DynamoDB TTL on `expires_at` for cleanup.
pub struct DynamoDbCache {
    client: Client,
    table_name: String,
    key_prefix: String,
}

impl DynamoDbCache {
    pub fn new(client: Client, table_name: String, key_prefix: String) -> Self {
        Self {
            client,
            table_name,
            key_prefix,
        }
    }

    fn cache_key(key_prefix: &str, key: &str) -> String {
        format!("{key_prefix}{key}")
    }
}

#[async_trait]
impl CacheProvider for DynamoDbCache {
    async fn get(&self, key: &str) -> Option<Value> {
        let cache_key = Self::cache_key(&self.key_prefix, key);
        let item = match self
            .client
            .get_item()
            .table_name(&self.table_name)
            .key(CACHE_KEY_ATTRIBUTE, AttributeValue::S(cache_key))
            .send()
            .await
        {
            Ok(response) => response.item,
            Err(error) => {
                // Display for AWS SDK errors is often only "service error". Debug output
                // retains the DynamoDB error code, message, HTTP status, and request ID.
                tracing::warn!(
                    error = ?error,
                    table_name = %self.table_name,
                    partition_key = CACHE_KEY_ATTRIBUTE,
                    "DynamoDB cache read failed"
                );
                return None;
            }
        }?;

        let expires_at = item
            .get(EXPIRES_AT_ATTRIBUTE)?
            .as_n()
            .ok()?
            .parse::<u64>()
            .ok()?;
        if expires_at <= unix_timestamp() {
            return None;
        }
        let value = item.get(VALUE_ATTRIBUTE)?.as_s().ok()?;
        match serde_json::from_str(value) {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, "DynamoDB cache item contained invalid JSON");
                None
            }
        }
    }

    async fn set(&self, key: &str, value: Value, ttl_seconds: u64) {
        let expires_at = unix_timestamp().saturating_add(ttl_seconds);
        if let Err(error) = self
            .client
            .put_item()
            .table_name(&self.table_name)
            .item(
                CACHE_KEY_ATTRIBUTE,
                AttributeValue::S(Self::cache_key(&self.key_prefix, key)),
            )
            .item(VALUE_ATTRIBUTE, AttributeValue::S(value.to_string()))
            .item(
                EXPIRES_AT_ATTRIBUTE,
                AttributeValue::N(expires_at.to_string()),
            )
            .send()
            .await
        {
            // See the read error log for why this is debug-formatted rather than displayed.
            tracing::warn!(
                error = ?error,
                table_name = %self.table_name,
                partition_key = CACHE_KEY_ATTRIBUTE,
                "DynamoDB cache write failed"
            );
        }
    }
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::DynamoDbCache;

    #[test]
    fn prefixes_cache_keys() {
        assert_eq!(
            DynamoDbCache::cache_key("production:", "abc123"),
            "production:abc123"
        );
    }
}
