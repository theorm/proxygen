use super::CacheProvider;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

/// A two-level cache that favours the local cache before consulting its shared backend.
pub struct LayeredCache {
    memory: Arc<dyn CacheProvider>,
    backend: Arc<dyn CacheProvider>,
}

impl LayeredCache {
    pub fn new(memory: Arc<dyn CacheProvider>, backend: Arc<dyn CacheProvider>) -> Self {
        Self { memory, backend }
    }
}

#[async_trait]
impl CacheProvider for LayeredCache {
    async fn get(&self, key: &str) -> Option<Value> {
        if let Some(value) = self.memory.get(key).await {
            Some(value)
        } else {
            self.backend.get(key).await
        }
    }

    async fn set(&self, key: &str, value: Value, ttl_seconds: u64) {
        self.memory.set(key, value.clone(), ttl_seconds).await;
        self.backend.set(key, value, ttl_seconds).await;
    }
}

#[cfg(test)]
mod tests {
    use super::LayeredCache;
    use crate::cache::CacheProvider;
    use async_trait::async_trait;
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Mutex;

    struct TestCache {
        value: Mutex<Option<Value>>,
        gets: AtomicUsize,
    }

    #[async_trait]
    impl CacheProvider for TestCache {
        async fn get(&self, _key: &str) -> Option<Value> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            self.value.lock().await.clone()
        }

        async fn set(&self, _key: &str, value: Value, _ttl_seconds: u64) {
            *self.value.lock().await = Some(value);
        }
    }

    #[tokio::test]
    async fn reads_memory_before_the_shared_backend() {
        let memory = Arc::new(TestCache {
            value: Mutex::new(Some(json!("memory"))),
            gets: AtomicUsize::new(0),
        });
        let backend = Arc::new(TestCache {
            value: Mutex::new(Some(json!("dynamodb"))),
            gets: AtomicUsize::new(0),
        });
        let cache = LayeredCache::new(memory.clone(), backend.clone());

        assert_eq!(cache.get("key").await, Some(json!("memory")));
        assert_eq!(memory.gets.load(Ordering::SeqCst), 1);
        assert_eq!(backend.gets.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn reads_the_shared_backend_after_a_memory_miss() {
        let memory = Arc::new(TestCache {
            value: Mutex::new(None),
            gets: AtomicUsize::new(0),
        });
        let backend = Arc::new(TestCache {
            value: Mutex::new(Some(json!("dynamodb"))),
            gets: AtomicUsize::new(0),
        });
        let cache = LayeredCache::new(memory.clone(), backend.clone());

        assert_eq!(cache.get("key").await, Some(json!("dynamodb")));
        assert_eq!(memory.gets.load(Ordering::SeqCst), 1);
        assert_eq!(backend.gets.load(Ordering::SeqCst), 1);
    }
}
