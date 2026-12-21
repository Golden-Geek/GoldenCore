//! Read the final Responses event only. Partial deltas never reach the package.
use super::*;

const TOTAL_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
    received: usize,
}

fn interrupted() -> Box<Diagnostic> {
    error(
        DiagnosticCode::Unavailable,
        "The ChatGPT stream ended before generation completed.",
    )
}

fn failure(code: Option<&str>) -> Box<Diagnostic> {
    match code {
        Some("subscription_sharing_usage_limit_exceeded") => error(
            DiagnosticCode::Busy,
            "ChatGPT usage limit reached. Manage usage in Preferences or select another provider.",
        ),
        Some("subscription_sharing_usage_unavailable") => error(
            DiagnosticCode::PermissionDenied,
            "This account cannot use ChatGPT plan sharing. Check your plan in ChatGPT settings.",
        ),
        _ => error(
            DiagnosticCode::Rejected,
            "ChatGPT could not complete generation. Check the model and plan in Preferences.",
        ),
    }
}

impl Events {
    pub(super) fn push(&mut self, bytes: &[u8]) -> ContractResult<Option<(String, Usage)>> {
        self.received = self.received.saturating_add(bytes.len());
        if self.received > TOTAL_LIMIT {
            return Err(malformed());
        }
        for &byte in bytes {
            if byte != b'\n' {
                if self.line.len() >= LIMIT {
                    return Err(malformed());
                }
                self.line.push(byte);
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.line.is_empty() && !self.data.is_empty() {
                let message = self.dispatch()?;
                self.data.clear();
                if message.is_some() {
                    return Ok(message);
                }
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                if self.data.len() + data.len() + 1 > LIMIT {
                    return Err(malformed());
                }
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            }
            self.line.clear();
        }
        Ok(None)
    }

    fn dispatch(&self) -> ContractResult<Option<(String, Usage)>> {
        if self.data == b"[DONE]" {
            return Err(interrupted());
        }
        let event: Value = serde_json::from_slice(&self.data).map_err(|_| malformed())?;
        let response = &event["response"];
        match event["type"].as_str().ok_or_else(malformed)? {
            "response.completed" => parse(Provider::OpenAI, response).map(Some),
            "response.failed" | "error" => Err(failure(
                response["error"]["code"]
                    .as_str()
                    .or_else(|| event["code"].as_str())
                    .or_else(|| event["error"]["code"].as_str()),
            )),
            "response.incomplete" => Err(error(
                DiagnosticCode::Rejected,
                "ChatGPT generation was incomplete. Check your output limit.",
            )),
            _ => Ok(None),
        }
    }
}

pub(super) async fn read_stream(mut response: Response) -> ContractResult<(String, Usage)> {
    match response.status().as_u16() {
        401 | 403 => {
            return Err(error(
                DiagnosticCode::PermissionDenied,
                "Check your ChatGPT account and model access in Preferences.",
            ));
        }
        429 => return Err(failure(Some("subscription_sharing_usage_limit_exceeded"))),
        code => status(code)?,
    }
    let mut events = Events::default();
    while let Some(bytes) = response.chunk().await.map_err(transport)? {
        if let Some(result) = events.push(&bytes)? {
            return Ok(result);
        }
    }
    Err(interrupted())
}
