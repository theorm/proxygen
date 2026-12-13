use crate::config::{LlmConfig, ReasoningEffort, StructuredOutputConfig, TaskConfig};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;
const MAX_OUTBOUND_REQUESTS: usize = 256;
const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 64;
const MAX_PROVIDER_ERROR_CHARS: usize = 300;
#[derive(Clone)]
pub struct OpenAiV1Client {
    client: Client,
    permits: Arc<Semaphore>,
}
#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat<'a>>,
}
#[derive(Serialize)]
struct ResponseFormat<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    json_schema: JsonSchemaFormat<'a>,
}
#[derive(Serialize)]
struct JsonSchemaFormat<'a> {
    name: &'a str,
    strict: bool,
    schema: &'a Value,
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
    content: Option<String>,
    refusal: Option<String>,
}

fn parse_llm_response(content: String) -> Value {
    serde_json::from_str(&content).unwrap_or(Value::String(content))
}

fn build_chat_request<'a>(
    model: &'a str,
    system: &'a str,
    user: &'a str,
    temperature: Option<f64>,
    reasoning_effort: Option<ReasoningEffort>,
    structured_output: Option<(&'a str, &'a StructuredOutputConfig)>,
) -> ChatRequest<'a> {
    let response_format = structured_output.map(|(schema_name, config)| ResponseFormat {
        kind: "json_schema",
        json_schema: JsonSchemaFormat {
            name: schema_name,
            strict: config.strict,
            schema: &config.schema,
        },
    });
    ChatRequest {
        model,
        messages: vec![
            Message {
                role: "system",
                content: system,
            },
            Message {
                role: "user",
                content: user,
            },
        ],
        temperature,
        reasoning_effort,
        response_format,
    }
}

fn extract_response_content(message: ResponseMessage, require_json: bool) -> Result<Value, String> {
    let content = match (message.content, message.refusal) {
        (Some(content), _) => content,
        (None, Some(refusal)) => return Err(format!("provider refused request: {refusal}")),
        (None, None) => return Err("provider returned empty message content".into()),
    };
    if require_json {
        serde_json::from_str(&content)
            .map_err(|e| format!("provider returned invalid JSON for structured output: {e}"))
    } else {
        Ok(parse_llm_response(content))
    }
}

fn truncate_error(detail: &str, max_chars: usize) -> String {
    let mut chars = detail.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

impl OpenAiV1Client {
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
        task_id: &str,
        task: &TaskConfig,
        inputs: &Value,
    ) -> Result<Value, String> {
        let structured_output = task.structured_output.as_ref();
        if structured_output.is_some() && !llm.supports_structured_output {
            return Err("llm does not support structured output".to_owned());
        }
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
        let resolved_name = structured_output.map(|config| config.resolved_name(task_id));
        let schema_spec = resolved_name.as_deref().zip(structured_output);
        let body = build_chat_request(
            &llm.model,
            &task.system_prompt,
            &user,
            task.temperature,
            task.reasoning_effort,
            schema_spec,
        );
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
            let status = response.status();
            let detail = response
                .text()
                .await
                .ok()
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            return Err(match detail {
                Some(detail) => format!(
                    "provider returned {status}: {}",
                    truncate_error(&detail, MAX_PROVIDER_ERROR_CHARS)
                ),
                None => format!("provider returned {status}"),
            });
        }
        let result: ChatResponse = response.json().await.map_err(|e| e.to_string())?;
        let choice = result
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| "provider returned no choices".to_owned())?;
        let content = extract_response_content(choice.message, structured_output.is_some())?;
        Ok(serde_json::json!({"content": content}))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ResponseMessage, build_chat_request, extract_response_content, parse_llm_response,
    };
    use crate::config::{ReasoningEffort, StructuredOutputConfig};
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

    #[test]
    fn omits_optional_parameters_when_unset() {
        let request = build_chat_request("gpt-4o-mini", "sys", "[\"hi\"]", Some(0.0), None, None);
        let serialized = serde_json::to_value(request).unwrap();
        assert_eq!(serialized["temperature"], json!(0.0));
        assert!(serialized.get("reasoning_effort").is_none());
        assert!(serialized.get("response_format").is_none());

        let no_temp = build_chat_request(
            "o3-mini",
            "sys",
            "[\"hi\"]",
            None,
            Some(ReasoningEffort::High),
            None,
        );
        let serialized_no_temp = serde_json::to_value(no_temp).unwrap();
        assert!(serialized_no_temp.get("temperature").is_none());
        assert_eq!(serialized_no_temp["reasoning_effort"], json!("high"));
    }

    #[test]
    fn serializes_openai_compatible_json_schema_response_format() {
        let structured = StructuredOutputConfig {
            name: Some("summary_result".into()),
            strict: true,
            schema: json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } },
                "required": ["summary"],
                "additionalProperties": false
            }),
        };
        let request = build_chat_request(
            "gpt-4o-mini",
            "sys",
            "[\"hi\"]",
            Some(0.4),
            Some(ReasoningEffort::Medium),
            Some(("summary_result", &structured)),
        );
        let serialized = serde_json::to_value(request).unwrap();
        assert_eq!(serialized["temperature"], json!(0.4));
        assert_eq!(serialized["reasoning_effort"], json!("medium"));
        assert_eq!(
            serialized["response_format"],
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "summary_result",
                    "strict": true,
                    "schema": {
                        "type": "object",
                        "properties": { "summary": { "type": "string" } },
                        "required": ["summary"],
                        "additionalProperties": false
                    }
                }
            })
        );
    }

    #[test]
    fn validates_structured_output_responses_and_refusals() {
        assert_eq!(
            extract_response_content(
                ResponseMessage {
                    content: Some(r#"{"ok":true}"#.into()),
                    refusal: None,
                },
                true,
            )
            .unwrap(),
            json!({"ok": true})
        );

        let non_json_err = extract_response_content(
            ResponseMessage {
                content: Some("not json".into()),
                refusal: None,
            },
            true,
        )
        .unwrap_err();
        assert!(non_json_err.contains("invalid JSON"));

        let refusal_err = extract_response_content(
            ResponseMessage {
                content: None,
                refusal: Some("policy violation".into()),
            },
            true,
        )
        .unwrap_err();
        assert!(refusal_err.contains("policy violation"));
    }
}
