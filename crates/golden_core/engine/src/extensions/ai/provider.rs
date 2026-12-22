use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, RequestBuilder, Response, header, redirect, retry};
use serde::Serialize;

const LIMIT: usize = 2 * 1024 * 1024;
mod stream;

/// Fixed, host-owned API routes. Packages cannot override endpoints or authentication.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// OpenAI Responses API.
    OpenAI,
    /// Anthropic Messages API.
    Anthropic,
}

/// A single provider configuration held only by the local host.
pub struct Connection {
    provider: Provider,
    model: String,
    key: header::HeaderValue,
    max_tokens: u32,
    client: Client,
    chatgpt: bool,
    reasoning_effort: Option<&'static str>,
}

impl Connection {
    /// Build a host connection using a key read from the local credential store.
    pub fn new(provider: Provider, model: &str, secret: &str, max_tokens: u32) -> ContractResult<Self> {
        Self::configure(provider, model, secret, max_tokens, false)
    }

    /// Use a validated ChatGPT plan access token. This route requires streamed Responses.
    pub fn chatgpt(model: &str, access: &str, max_tokens: u32) -> ContractResult<Self> {
        Self::configure(Provider::OpenAI, model, access, max_tokens, true)
    }

    /// Set the host's ChatGPT preference. Default leaves model-specific policy to the provider.
    pub fn with_chatgpt_reasoning(mut self, effort: &str) -> ContractResult<Self> {
        self.reasoning_effort = match (self.chatgpt, effort) {
            (true, "default") => None,
            (true, "low") => Some("low"),
            (true, "medium") => Some("medium"),
            (true, "high") => Some("high"),
            _ => {
                return Err(error(
                    DiagnosticCode::InvalidPayload,
                    "Check ChatGPT reasoning effort in Preferences.",
                ));
            }
        };
        Ok(self)
    }

    fn configure(
        provider: Provider,
        model: &str,
        secret: &str,
        max_tokens: u32,
        chatgpt: bool,
    ) -> ContractResult<Self> {
        if model.is_empty()
            || model.len() > 128
            || matches!(model, "." | "..")
            || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:".contains(&b))
        {
            return Err(error(DiagnosticCode::InvalidPayload, "Enter a valid model ID."));
        }
        if !(1..=65536).contains(&max_tokens) {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "Set an output limit between 1 and 65536 tokens.",
            ));
        }
        let invalid_key = || {
            error(
                DiagnosticCode::PermissionDenied,
                if chatgpt {
                    "Reconnect ChatGPT in AI Providers."
                } else {
                    "Check the API key in AI Providers."
                },
            )
        };
        if secret.is_empty()
            || secret.len() > (if chatgpt { 16384 } else { 4096 })
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid_key());
        }
        let mut key = match provider {
            Provider::OpenAI => header::HeaderValue::from_str(&format!("Bearer {secret}")),
            Provider::Anthropic => header::HeaderValue::from_str(secret),
        }
        .map_err(|_| invalid_key())?;
        key.set_sensitive(true);
        let client = Client::builder()
            .tls_backend_rustls()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(transport)?;
        Ok(Self {
            provider,
            model: model.to_owned(),
            key,
            max_tokens,
            client,
            chatgpt,
            reasoning_effort: None,
        })
    }

    fn authenticate(&self, request: RequestBuilder) -> RequestBuilder {
        match self.provider {
            Provider::OpenAI => request.header(header::AUTHORIZATION, self.key.clone()),
            Provider::Anthropic => request
                .header("x-api-key", self.key.clone())
                .header("anthropic-version", "2023-06-01"),
        }
    }

    /// Check model access without sending a generation request or project data.
    pub async fn test_model(&self) -> ContractResult<()> {
        if self.chatgpt {
            return Err(error(
                DiagnosticCode::Rejected,
                "Use the ChatGPT account's model list to check availability.",
            ));
        }
        let endpoint = match self.provider {
            Provider::OpenAI => "https://api.openai.com/v1/models/",
            Provider::Anthropic => "https://api.anthropic.com/v1/models/",
        };
        let request = self
            .client
            .get(format!("{endpoint}{}", self.model))
            .timeout(Duration::from_secs(15));
        let result = read(self.authenticate(request).send().await.map_err(transport)?).await?;
        result["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|_| ())
            .ok_or_else(malformed)
    }

    fn build(&self, request: Request, images: &[Vec<u8>]) -> ContractResult<RequestBuilder> {
        let Prompt { instructions, input } = request.prompt;
        let content = if self.chatgpt && images.is_empty() {
            json!([{"role":"user","content":[{"type":"input_text","text":input}]}])
        } else {
            image_prompt(self.provider, &input, images)?
        };
        let (endpoint, mut body) = match self.provider {
            Provider::OpenAI => (
                "https://api.openai.com/v1/responses",
                json!({
                    "model":self.model,"store":false,"stream":self.chatgpt,"instructions":instructions,"input":content,
                    "max_output_tokens":self.max_tokens,
                    "text":{"format":{"type":"json_schema","name":"result","strict":true,"schema":request.schema}}
                }),
            ),
            Provider::Anthropic => (
                "https://api.anthropic.com/v1/messages",
                json!({
                    "model":self.model,"system":instructions,"messages":[{"role":"user","content":content}],
                    "max_tokens":self.max_tokens,
                    "output_config":{"format":{"type":"json_schema","schema":request.schema}}
                }),
            ),
        };
        if let Some(effort) = self.reasoning_effort {
            body["reasoning"] = json!({"effort": effort});
        }
        Ok(self
            .authenticate(self.client.post(endpoint))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string()))
    }

    /// Send a checked package request with optional user-approved JPEGs supplied by the host.
    pub async fn send(&self, request: Request, images: &[Vec<u8>]) -> ContractResult<(String, Usage)> {
        let response = self.build(request, images)?.send().await.map_err(transport)?;
        if self.chatgpt {
            return stream::read_stream(response).await;
        }
        parse(self.provider, &read(response).await?)
    }
}

fn image_prompt(provider: Provider, text: &str, images: &[Vec<u8>]) -> ContractResult<Value> {
    if images.is_empty() {
        return Ok(json!(text));
    }
    if images.len() > 8
        || images
            .iter()
            .any(|bytes| !bytes.starts_with(&[0xff, 0xd8, 0xff]) || bytes.len() > 512 * 1024)
    {
        return Err(error(
            DiagnosticCode::InvalidPayload,
            "Supply up to eight review JPEGs of at most 512 KiB each.",
        ));
    }
    let mut parts = Vec::new();
    for image in images {
        let data = STANDARD.encode(image);
        parts.push(match provider {
            Provider::OpenAI => json!({"type":"input_image","image_url":format!("data:image/jpeg;base64,{data}")}),
            Provider::Anthropic => {
                json!({"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":data}})
            }
        });
    }
    Ok(match provider {
        Provider::OpenAI => {
            parts.push(json!({"type":"input_text","text":text}));
            json!([{"role":"user","content":parts}])
        }
        Provider::Anthropic => {
            parts.push(json!({"type":"text","text":text}));
            Value::Array(parts)
        }
    })
}

fn transport(e: reqwest::Error) -> Box<Diagnostic> {
    if e.is_timeout() {
        error(DiagnosticCode::Timeout, "The AI provider timed out.")
    } else {
        error(DiagnosticCode::Unavailable, "Could not connect to the AI provider.")
    }
}

fn malformed() -> Box<Diagnostic> {
    error(
        DiagnosticCode::InvalidPayload,
        "The provider returned an invalid response.",
    )
}

fn status(code: u16) -> ContractResult<()> {
    Err(match code {
        200..=299 => return Ok(()),
        401 | 403 => error(DiagnosticCode::PermissionDenied, "Check your API key and model access."),
        404 => error(DiagnosticCode::Unavailable, "The selected model is unavailable."),
        429 => error(DiagnosticCode::Busy, "The provider's rate or usage limit was reached."),
        500..=599 => error(DiagnosticCode::Unavailable, "The provider is temporarily unavailable."),
        _ => error(
            DiagnosticCode::Rejected,
            "The provider rejected the request. Check model, schema and token limits.",
        ),
    })
}

async fn read(mut response: Response) -> ContractResult<Value> {
    status(response.status().as_u16())?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport)? {
        if chunk.len() > LIMIT - body.len() {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "The provider response exceeded 2 MiB.",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| malformed())
}

fn parse(provider: Provider, result: &Value) -> ContractResult<(String, Usage)> {
    let refused = || error(DiagnosticCode::Rejected, "The provider declined this generation.");
    let incomplete = || {
        error(
            DiagnosticCode::Rejected,
            "Generation was incomplete. Check the output token limit.",
        )
    };
    let (content, kind) = match provider {
        Provider::OpenAI => {
            if result["status"] != "completed" {
                return Err(incomplete());
            }
            let mut messages = result["output"]
                .as_array()
                .ok_or_else(malformed)?
                .iter()
                .filter(|m| m["type"] == "message");
            let message = messages.next().ok_or_else(malformed)?;
            if messages.next().is_some() {
                return Err(malformed());
            }
            (&message["content"], "output_text")
        }
        Provider::Anthropic => {
            match result["stop_reason"].as_str() {
                Some("end_turn") => (),
                Some("refusal") => return Err(refused()),
                _ => return Err(incomplete()),
            }
            (&result["content"], "text")
        }
    };
    let mut text = None;
    for block in content.as_array().ok_or_else(malformed)? {
        if block["type"] == "refusal" {
            return Err(refused());
        }
        if block["type"] == kind && text.replace(block["text"].as_str().ok_or_else(malformed)?).is_some() {
            return Err(malformed());
        }
    }
    let tokens = |id: &str| result["usage"][id].as_u64().unwrap_or_default();
    let usage = Usage {
        input_tokens: tokens("input_tokens")
            .saturating_add(tokens("cache_read_input_tokens"))
            .saturating_add(tokens("cache_creation_input_tokens")),
        output_tokens: tokens("output_tokens"),
    };
    Ok((
        text.filter(|s| !s.trim().is_empty()).ok_or_else(malformed)?.to_owned(),
        usage,
    ))
}

#[cfg(test)]
#[path = "tests/provider.rs"]
mod tests;
