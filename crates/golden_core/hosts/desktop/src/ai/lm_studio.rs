//! Discovery is confined to the user's local LM Studio server. No cloud credentials are used.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::extensions::CompiledSchema;
pub(crate) use golden_engine::extensions::LocalAiModel as Model;
use golden_engine::extensions::ai::{Request, Usage};
use reqwest::{Client, Response, redirect, retry};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct Sampling {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: i32,
    pub seed: i32,
}

pub(super) struct Options {
    pub skip_reasoning: bool,
    pub retry_invalid: bool,
    pub timeout_seconds: i32,
    pub sampling: Option<Sampling>,
}

impl Options {
    pub(super) fn configure(&self, payload: &mut Value) -> Result<Duration, String> {
        if !(1..=1800).contains(&self.timeout_seconds) {
            return Err("Check the LM Studio timeout in Preferences.".into());
        }
        if let Some(s) = &self.sampling {
            if !(0.0..=2.0).contains(&s.temperature)
                || !(0.01..=1.0).contains(&s.top_p)
                || !(1..=1000).contains(&s.top_k)
                || s.seed < -1
            {
                return Err("Check the LM Studio sampling settings in Preferences.".into());
            }
            payload["temperature"] = json!(s.temperature);
            payload["top_p"] = json!(s.top_p);
            payload["top_k"] = json!(s.top_k);
            if s.seed >= 0 {
                payload["seed"] = json!(s.seed);
            }
        }
        Ok(Duration::from_secs(self.timeout_seconds as u64))
    }
}

pub(super) struct LocalServer {
    client: Client,
    origin: String,
}

impl LocalServer {
    pub(super) fn new(port: u16) -> Result<Self, String> {
        if port == 0 {
            return Err("Enter the LM Studio server port.".into());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|_| "Could not initialize the local connection.")?;
        Ok(Self {
            client,
            origin: format!("http://127.0.0.1:{port}"),
        })
    }

    pub(super) async fn list(&self) -> Result<Vec<Model>, String> {
        let response = self
            .client
            .get(format!("{}/api/v1/models", self.origin))
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .map_err(|_| "Start the LM Studio local server and check the port.")?;
        if !response.status().is_success() {
            return Err(format!(
                "LM Studio model discovery returned HTTP {}.",
                response.status().as_u16()
            ));
        }
        parse(&body(response).await?)
    }

    pub(super) async fn generate(
        &self,
        key: &str,
        max_tokens: u32,
        options: &Options,
        request: Request,
        images: &[Vec<u8>],
        schema: Option<CompiledSchema>,
    ) -> Result<(String, Usage), String> {
        let models = self.list().await?;
        let model = models
            .iter()
            .find(|item| item.key == key)
            .ok_or("Select an available language model in LM Studio preferences.")?;
        let mut payload = completion(model, max_tokens, options.skip_reasoning, request, images)?;
        let timeout = options.configure(&mut payload)?;
        let first = self.send(&payload, timeout).await?;
        // A review authorizes one attachment transport. Never resend images,
        // retry refusals or change the selected model or sampling settings.
        if options.retry_invalid
            && images.is_empty()
            && let Some(hint) = repair_hint(&first, schema.as_ref())
        {
            let instructions = payload["messages"][0]["content"].as_str().unwrap_or_default();
            payload["messages"][0]["content"] = json!(format!("{instructions}\n{hint}"));
            let second = self.send(&payload, timeout).await?;
            let (answer, mut usage) = result(&second)?;
            let previous = usage_of(&first);
            usage.input_tokens = usage.input_tokens.saturating_add(previous.input_tokens);
            usage.output_tokens = usage.output_tokens.saturating_add(previous.output_tokens);
            return Ok((answer, usage));
        }
        result(&first)
    }

    async fn send(&self, payload: &Value, timeout: Duration) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/chat/completions", self.origin))
            .timeout(timeout)
            .json(payload)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "Local generation timed out."
                } else {
                    "Could not reach LM Studio."
                }
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "LM Studio returned HTTP {}. Check the model, context size and structured output support.",
                response.status().as_u16()
            ));
        }
        serde_json::from_slice(&body(response).await?).map_err(|_| "Invalid response from the local model.".into())
    }
}

async fn body(mut response: Response) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the local response.")?
    {
        if chunk.len() > 2 * 1024 * 1024 - bytes.len() {
            return Err("LM Studio response is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) fn completion(
    model: &Model,
    max_tokens: u32,
    skip_reasoning: bool,
    request: Request,
    images: &[Vec<u8>],
) -> Result<Value, String> {
    if !(1..=65536).contains(&max_tokens) {
        return Err("Check the maximum output tokens in Preferences.".into());
    }
    let input = if images.is_empty() {
        Value::String(request.prompt.input)
    } else {
        if !model.vision {
            return Err("Visual review needs an LM Studio model with vision support.".into());
        }
        if images.len() > 8
            || images
                .iter()
                .any(|b| b.len() > 512 * 1024 || !b.starts_with(&[255, 216, 255]))
        {
            return Err("Invalid review image or image budget exceeded.".into());
        }
        let mut content = images
            .iter()
            .map(|bytes| {
                json!({"type":"image_url","image_url":{
                    "url":format!("data:image/jpeg;base64,{}",STANDARD.encode(bytes))
                }})
            })
            .collect::<Vec<_>>();
        content.push(json!({"type":"text","text":request.prompt.input}));
        Value::Array(content)
    };
    let mut payload = json!({
        "model":model.key,
        "messages":[{"role":"system","content":request.prompt.instructions},{"role":"user","content":input}],
        "max_tokens":max_tokens, "stream":false,
        "response_format":{"type":"json_schema","json_schema":{"name":"result","strict":true,"schema":request.schema}}
    });
    if skip_reasoning && model.can_skip_reasoning {
        payload["reasoning_effort"] = json!("none");
    }
    Ok(payload)
}

fn usage_of(result: &Value) -> Usage {
    Usage {
        input_tokens: result["usage"]["prompt_tokens"].as_u64().unwrap_or_default(),
        output_tokens: result["usage"]["completion_tokens"].as_u64().unwrap_or_default(),
    }
}

// Reuse the same input without echoing untrusted or truncated output.
pub(super) fn repair_hint(result: &Value, schema: Option<&CompiledSchema>) -> Option<String> {
    let choice = &result["choices"][0];
    if !choice["message"]["refusal"].is_null() {
        return None;
    }
    match choice["finish_reason"].as_str()? {
        "length" => Some("The previous response was truncated. Start over with a much shorter solution, minimal reasoning and complete JSON. Preserve all requested details.".into()),
        "stop" => {
            let text = choice["message"]["content"].as_str().unwrap_or_default();
            let error = schema?.decode(text.as_bytes()).err()?;
            let path: String = error.details.path.chars().take(96).filter(|c| c.is_ascii_alphanumeric() || "/_-".contains(*c)).collect();
            Some(format!("The previous JSON failed validation at {path}. Return a complete corrected result matching the schema. Check field types, required fields and array lengths."))
        }
        _ => None,
    }
}

pub(super) fn result(result: &Value) -> Result<(String, Usage), String> {
    let invalid = "Invalid response from the local model.";
    let choice = &result["choices"][0];
    if choice["finish_reason"] != "stop" || !choice["message"]["refusal"].is_null() {
        return Err("The local generation was incomplete. Check the context and output token limits.".into());
    }
    let text = choice["message"]["content"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(invalid)?;
    Ok((text.to_owned(), usage_of(result)))
}

pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Model>, String> {
    let invalid = "Invalid LM Studio model list.";
    let result: Value = serde_json::from_slice(bytes).map_err(|_| invalid)?;
    let mut models = Vec::new();
    for row in result["models"]
        .as_array()
        .ok_or(invalid)?
        .iter()
        .filter(|row| row["type"] == "llm")
    {
        let key = row["key"]
            .as_str()
            .filter(|key| !key.is_empty() && key.len() <= 512)
            .ok_or(invalid)?;
        models.push(Model {
            key: key.into(),
            name: row["display_name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(key)
                .into(),
            vision: row["capabilities"]["vision"].as_bool().unwrap_or(false),
            can_skip_reasoning: row["capabilities"]["reasoning"]["allowed_options"]
                .as_array()
                .is_some_and(|options| options.iter().any(|option| option == "off")),
            loaded: row["loaded_instances"]
                .as_array()
                .is_some_and(|instances| !instances.is_empty()),
        });
    }
    models.sort_by(|a, b| {
        b.loaded
            .cmp(&a.loaded)
            .then(a.name.cmp(&b.name))
            .then(a.key.cmp(&b.key))
    });
    Ok(models)
}
