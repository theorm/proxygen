use crate::config::LlmConfig;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;
const MAX_OUTBOUND_REQUESTS: usize = 256;
const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 64;
#[derive(Clone)]
pub struct GroqClient {
    client: Client,
    permits: Arc<Semaphore>,
}
#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    temperature: f32,
}
#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}
#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}
#[derive(Deserialize)]
struct ResponseMessage {
    content: String,
}

fn parse_llm_response(content: String) -> Value {
    serde_json::from_str(&content).unwrap_or(Value::String(content))
}

impl GroqClient {
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            client: Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .pool_idle_timeout(Duration::from_secs(90))
                .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
                .tcp_keepalive(Duration::from_secs(60))
                .tcp_nodelay(true)
                .build()?,
            permits: Arc::new(Semaphore::new(MAX_OUTBOUND_REQUESTS)),
        })
    }
    pub async fn complete(
        &self,
        llm: &LlmConfig,
        system: &str,
        inputs: &Value,
    ) -> Result<Value, String> {
        // Keep bursts below Lambda's file-descriptor ceiling; queued callers yield their task.
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "HTTP client shut down".to_string())?;
        let key = llm
            .api_key
            .as_deref()
            .ok_or_else(|| "LLM is missing api_key and api_key_env".to_owned())?;
        let user = serde_json::to_string(inputs).map_err(|e| e.to_string())?;
        let url = format!("{}/chat/completions", llm.base_url.trim_end_matches('/'));
        let body = ChatRequest {
            model: &llm.model,
            messages: vec![
                Message {
                    role: "system",
                    content: system,
                },
                Message {
                    role: "user",
                    content: &user,
                },
            ],
            temperature: 0.0,
        };
        let response = self
            .client
            .post(url)
            .bearer_auth(key)
            .timeout(Duration::from_secs(llm.timeout_seconds))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("provider returned {}", response.status()));
        }
        let result: ChatResponse = response.json().await.map_err(|e| e.to_string())?;
        result
            .choices
            .into_iter()
            .next()
            .map(|c| serde_json::json!({"content": parse_llm_response(c.message.content)}))
            .ok_or_else(|| "provider returned no choices".into())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_llm_response;
    use serde_json::json;

    #[test]
    fn parses_json_llm_responses() {
        assert_eq!(
            parse_llm_response(r#"{"answer":42}"#.into()),
            json!({"answer": 42})
        );
    }

    #[test]
    fn preserves_non_json_llm_responses_as_strings() {
        assert_eq!(parse_llm_response("plain text".into()), json!("plain text"));
    }
}
