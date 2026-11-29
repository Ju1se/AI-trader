//! A chat model behind the OpenAI-compatible API: Ollama, vLLM or llama.cpp running next to
//! the server, or a hosted endpoint. The model only proposes; this client carries text in
//! both directions and decides nothing.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self::new("system", content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::new("user", content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new("assistant", content)
    }

    fn new(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub content: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Clone)]
pub struct ChatModel {
    http: reqwest::Client,
    endpoint: String,
    model: String,
    api_key: Option<String>,
    max_tokens: u32,
    /// The shape a reply must take: any JSON object, unless a schema is set.
    response_format: Value,
}

impl ChatModel {
    /// `base_url` is the API root, for example `http://127.0.0.1:11434/v1` for Ollama.
    pub fn new(base_url: &str, model: &str, api_key: Option<String>) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            // A local model on a small GPU can take minutes for a long prompt.
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            endpoint: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            model: model.into(),
            api_key,
            // Reasoning models think before they answer: leave room for both.
            max_tokens: 4096,
            response_format: json!({"type": "json_object"}),
        })
    }

    /// The same model with room for longer replies.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// The same model with its replies held to `schema` by the server, not only asked for in
    /// the prompt. Told only "JSON", qwen3:8b on Ollama answered `{}` for half the readings
    /// where it found nothing to report.
    pub fn with_json_schema(mut self, name: &str, schema: Value) -> Self {
        self.response_format = json!({
            "type": "json_schema",
            "json_schema": {"name": name, "schema": schema, "strict": true},
        });
        self
    }

    pub fn name(&self) -> &str {
        &self.model
    }

    /// The most tokens a reply may take, thinking included.
    pub fn max_tokens(&self) -> u32 {
        self.max_tokens
    }

    /// The reply format sent with every request: part of what a reply depends on.
    pub fn response_format(&self) -> &Value {
        &self.response_format
    }

    /// One reply, requested as a single JSON object (held to the schema, if one is set) at
    /// temperature 0.
    pub async fn complete_json(&self, messages: &[ChatMessage]) -> Result<Reply, String> {
        let body = json!({
            "model": self.model,
            "messages": messages,
            "temperature": 0,
            "max_tokens": self.max_tokens,
            "response_format": self.response_format,
        });
        let mut request = self.http.post(&self.endpoint).json(&body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("model_unreachable:{e}"))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .map_err(|e| format!("model_bad_response:{e}"))?;
        if !status.is_success() {
            return Err(format!("model_error:{status}:{value}"));
        }
        let content = value["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| format!("model_bad_response:{value}"))?
            .to_string();
        let tokens = |key: &str| value["usage"][key].as_u64().unwrap_or(0);
        Ok(Reply {
            content,
            prompt_tokens: tokens("prompt_tokens"),
            completion_tokens: tokens("completion_tokens"),
        })
    }
}
