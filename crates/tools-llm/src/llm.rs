//! LLM providers (Anthropic, Gemini, OpenAI, Ollama) and LlmTool for the agent loop.
//! Adapted from visioneer fab-cli; no skill-related code.

use anyhow::Result;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;

use mmm_runtime::ToolError;

/// LLM provider trait for async operations.
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    /// Generate a chat completion.
    async fn chat(&self, system: &str, user: &str, max_tokens: Option<u32>) -> Result<String>;
}

/// Provider type enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderType {
    OpenAI,
    Anthropic,
    Gemini,
    Ollama,
}

impl ProviderType {
    /// Parses provider name (e.g. "anthropic", "openai").
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "anthropic" => ProviderType::Anthropic,
            "gemini" | "google" => ProviderType::Gemini,
            "ollama" => ProviderType::Ollama,
            "openai" => ProviderType::OpenAI,
            _ => ProviderType::OpenAI,
        }
    }
}

/// OpenAI provider implementation.
pub struct OpenAIProvider {
    client: Client,
    api_key: String,
    default_model: String,
}

impl OpenAIProvider {
    /// Creates a new OpenAI provider (API key from env or argument).
    pub fn new(api_key: Option<String>, model: Option<String>) -> Result<Self> {
        let api_key = api_key
            .or_else(|| std::env::var("OPENAI_API_KEY").ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "OPENAI_API_KEY not set. Set OPENAI_API_KEY or use a different provider."
                )
            })?;
        let default_model = model
            .or_else(|| std::env::var("OPENAI_MODEL").ok())
            .unwrap_or_else(|| "gpt-4o".to_string());
        let client = Client::builder().timeout(Duration::from_secs(60)).build()?;
        Ok(Self {
            client,
            api_key,
            default_model,
        })
    }
}

#[async_trait::async_trait]
impl LlmProvider for OpenAIProvider {
    async fn chat(&self, system: &str, user: &str, max_tokens: Option<u32>) -> Result<String> {
        let messages = vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": user }),
        ];
        let request_body = json!({
            "model": self.default_model,
            "messages": messages,
            "temperature": 0.7,
            "max_tokens": max_tokens.unwrap_or(2000),
        });
        let response = self
            .client
            .post("https://api.openai.com/v1/chat/completions")
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&request_body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("OpenAI API request failed: {}", e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("OpenAI API error {}: {}", status, body);
        }
        let json_response: Value = response
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to parse OpenAI response: {}", e))?;
        let content = json_response["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("OpenAI response missing content"))?
            .to_string();
        Ok(content)
    }
}

/// Anthropic provider implementation.
/// See: https://platform.claude.com/docs/en/about-claude/models/overview
pub struct AnthropicProvider {
    client: Client,
    api_key: String,
    default_model: String,
    base_url: String,
}

impl AnthropicProvider {
    /// Creates a new Anthropic provider (API key from env or argument).
    /// `base_url_override`: for tests, pass e.g. `http://127.0.0.1:PORT` to hit a mock server.
    pub fn new(
        api_key: Option<String>,
        model: Option<String>,
        base_url_override: Option<String>,
    ) -> Result<Self> {
        let api_key = api_key
            .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "ANTHROPIC_API_KEY not set. Set ANTHROPIC_API_KEY or use a different provider."
                )
            })?;
        let default_model = model
            .or_else(|| std::env::var("ANTHROPIC_MODEL").ok())
            .unwrap_or_else(|| "claude-sonnet-4-6".to_string());
        let base_url = base_url_override
            .unwrap_or_else(|| "https://api.anthropic.com".to_string());
        let client = Client::builder().timeout(Duration::from_secs(60)).build()?;
        Ok(Self {
            client,
            api_key,
            default_model,
            base_url,
        })
    }
}

#[async_trait::async_trait]
impl LlmProvider for AnthropicProvider {
    async fn chat(&self, system: &str, user: &str, max_tokens: Option<u32>) -> Result<String> {
        let request_body = json!({
            "model": self.default_model,
            "max_tokens": max_tokens.unwrap_or(2000),
            "system": system,
            "messages": [{ "role": "user", "content": user }]
        });
        let url = format!("{}/v1/messages", self.base_url);
        let response = self
            .client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("Content-Type", "application/json")
            .json(&request_body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Anthropic API request failed: {}", e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("Anthropic API error {}: {}", status, body);
        }
        let json_response: Value = response
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to parse Anthropic response: {}", e))?;
        let content = json_response["content"][0]["text"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Anthropic response missing content"))?
            .to_string();
        Ok(content)
    }
}

/// Google Gemini provider implementation.
pub struct GeminiProvider {
    client: Client,
    api_key: String,
    default_model: String,
}

impl GeminiProvider {
    /// Creates a new Gemini provider (API key from env or argument).
    pub fn new(api_key: Option<String>, model: Option<String>) -> Result<Self> {
        let api_key = api_key
            .or_else(|| std::env::var("GEMINI_API_KEY").ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "GEMINI_API_KEY not set. Set GEMINI_API_KEY or use a different provider."
                )
            })?;
        let default_model = model
            .or_else(|| std::env::var("GEMINI_MODEL").ok())
            .unwrap_or_else(|| "gemini-pro-latest".to_string());
        let client = Client::builder().timeout(Duration::from_secs(60)).build()?;
        Ok(Self {
            client,
            api_key,
            default_model,
        })
    }
}

#[async_trait::async_trait]
impl LlmProvider for GeminiProvider {
    async fn chat(&self, system: &str, user: &str, max_tokens: Option<u32>) -> Result<String> {
        let combined_text = if !system.is_empty() {
            format!("System: {}\n\nUser: {}", system, user)
        } else {
            user.to_string()
        };
        let request_body = json!({
            "contents": [{ "parts": [{ "text": combined_text }] }],
            "generationConfig": {
                "maxOutputTokens": max_tokens.unwrap_or(2000),
                "temperature": 0.7
            }
        });
        let mut url = format!(
            "https://generativelanguage.googleapis.com/v1/models/{}:generateContent?key={}",
            self.default_model, self.api_key
        );
        let response = self
            .client
            .post(&url)
            .header("Content-Type", "application/json")
            .json(&request_body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Gemini API request failed: {}", e))?;
        let response = if response.status() == 404 {
            url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
                self.default_model, self.api_key
            );
            self.client
                .post(&url)
                .header("Content-Type", "application/json")
                .json(&request_body)
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("Gemini API request failed: {}", e))?
        } else {
            response
        };
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("Gemini API error {}: {}", status, body);
        }
        let json_response: Value = response
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to parse Gemini response: {}", e))?;
        if let Some(error) = json_response.get("error") {
            anyhow::bail!("Gemini API error: {}", error);
        }
        let candidates = json_response
            .get("candidates")
            .and_then(|c| c.as_array())
            .ok_or_else(|| anyhow::anyhow!("Gemini response missing candidates"))?;
        if candidates.is_empty() {
            anyhow::bail!("Gemini response has no candidates");
        }
        let content = candidates[0]
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.as_array())
            .and_then(|p| p.first())
            .and_then(|p| p.get("text"))
            .and_then(|t| t.as_str())
            .ok_or_else(|| anyhow::anyhow!("Gemini response missing content text"))?
            .to_string();
        Ok(content)
    }
}

/// Ollama provider implementation.
pub struct OllamaProvider {
    client: Client,
    base_url: String,
    default_model: String,
}

impl OllamaProvider {
    /// Creates a new Ollama provider (base_url from env or argument).
    pub fn new(base_url: Option<String>, model: Option<String>) -> Result<Self> {
        let base_url = base_url
            .or_else(|| std::env::var("OLLAMA_API_URL").ok())
            .unwrap_or_else(|| "http://localhost:11434".to_string());
        let default_model = model
            .or_else(|| std::env::var("OLLAMA_MODEL").ok())
            .unwrap_or_else(|| "llama3.1".to_string());
        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            client,
            base_url,
            default_model,
        })
    }
}

#[async_trait::async_trait]
impl LlmProvider for OllamaProvider {
    async fn chat(&self, system: &str, user: &str, max_tokens: Option<u32>) -> Result<String> {
        let messages = vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": user }),
        ];
        let request_body = json!({
            "model": self.default_model,
            "messages": messages,
            "stream": false,
            "options": { "num_predict": max_tokens.unwrap_or(2000) }
        });
        let url = format!("{}/api/chat", self.base_url);
        let response = self
            .client
            .post(&url)
            .header("Content-Type", "application/json")
            .json(&request_body)
            .send()
            .await
            .map_err(|e| {
                let msg = format!("Ollama API request failed: {}", e);
                if e.is_connect() || e.is_timeout() {
                    anyhow::anyhow!(
                        "{}. Ollama not available at {}. Run `ollama serve`.",
                        msg, self.base_url
                    )
                } else {
                    anyhow::anyhow!("{}", msg)
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("Ollama API error {} at {}: {}", status, url, body);
        }
        let json_response: Value = response
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to parse Ollama response: {}", e))?;
        let content = json_response["message"]["content"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Ollama response missing content"))?
            .to_string();
        Ok(content)
    }
}

/// Create a provider based on type.
/// `base_url_override` is only used for Anthropic (tests); others ignore it.
pub fn create_provider(
    provider_type: ProviderType,
    api_key: Option<String>,
    model: Option<String>,
    base_url_override: Option<String>,
) -> Result<Box<dyn LlmProvider>> {
    match provider_type {
        ProviderType::OpenAI => Ok(Box::new(OpenAIProvider::new(api_key, model)?)),
        ProviderType::Anthropic => Ok(Box::new(AnthropicProvider::new(
            api_key,
            model,
            base_url_override,
        )?)),
        ProviderType::Gemini => Ok(Box::new(GeminiProvider::new(api_key, model)?)),
        ProviderType::Ollama => Ok(Box::new(OllamaProvider::new(api_key, model)?)),
    }
}

// -----------------------------------------------------------------------------
// LlmTool: implements mmm_runtime::Tool for the agent loop
// -----------------------------------------------------------------------------

/// LLM tool that invokes a provider with system + user prompt; implements `mmm_runtime::Tool`.
pub struct LlmTool {
    provider: Box<dyn LlmProvider>,
    system_prompt: String,
    max_tokens: Option<u32>,
}

impl LlmTool {
    /// Builds an LLM tool from provider type and optional config.
    ///
    /// API keys and model come from env (e.g. ANTHROPIC_API_KEY, ANTHROPIC_MODEL) when not provided.
    pub fn new(
        provider_type: ProviderType,
        api_key: Option<String>,
        model: Option<String>,
        system_prompt: Option<String>,
        base_url_override: Option<String>,
    ) -> Result<Self> {
        let provider = create_provider(provider_type, api_key, model, base_url_override)?;
        Ok(Self {
            provider,
            system_prompt: system_prompt.unwrap_or_default(),
            max_tokens: None,
        })
    }

    /// Same as `new` but accepts provider name string (e.g. "anthropic", "openai").
    pub fn with_provider_name(
        provider_name: &str,
        api_key: Option<String>,
        model: Option<String>,
        system_prompt: Option<String>,
        base_url_override: Option<String>,
    ) -> Result<Self> {
        Self::new(
            ProviderType::from_str(provider_name),
            api_key,
            model,
            system_prompt,
            base_url_override,
        )
    }
}

#[async_trait::async_trait]
impl mmm_runtime::Tool for LlmTool {
    async fn run(&self, input: &str) -> Result<String, ToolError> {
        self.provider
            .chat(&self.system_prompt, input, self.max_tokens)
            .await
            .map_err(|e| ToolError(e.to_string()))
    }
}
