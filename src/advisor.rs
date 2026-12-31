//! Small, opt-in scan advisor backed by OpenAI Responses or a local Ollama server.
//!
//! The caller owns consent/UI and supplies scan measurements as `context`.
//! An image is sent only when `png` is `Some`; credentials are used in-memory
//! for the request and are never persisted here.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::time::Duration;

/// Default inexpensive OpenAI model suitable for image input.
pub const OPENAI_MODEL: &str = "gpt-4.1-nano";
/// Default local Ollama model. The caller may select a vision-capable model.
pub const OLLAMA_MODEL: &str = "llama3.2-vision";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const SYSTEM_TEXT: &str = "You are a careful scan assistant. Explain the supplied scan measurements and answer the user's question in plain language. Treat image observations as uncertain, distinguish visible evidence from inference, and do not claim a medical diagnosis. If the image is not a scan or is unclear, say so. Keep the answer concise.";

/// Ask the selected assistant about provided scan measurements and question.
/// A PNG is sent inline only when explicitly provided. `key` is required for
/// OpenAI and ignored for Ollama. No request or credential is written to disk.
pub fn ask(
    ollama: bool,
    model: &str,
    key: &str,
    context: &str,
    question: &str,
    png: Option<&[u8]>,
) -> Result<String, String> {
    let model = if model.trim().is_empty() {
        if ollama {
            OLLAMA_MODEL
        } else {
            OPENAI_MODEL
        }
    } else {
        model.trim()
    };
    let prompt = format!(
        "Scan measurements and context:\n{}\n\nQuestion:\n{}",
        context.trim(),
        question.trim()
    );
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    if ollama {
        builder = builder.no_proxy();
    }
    let client = builder
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| format!("Could not configure assistant request: {e}"))?;

    if ollama {
        ask_ollama(&client, model, &prompt, png)
    } else {
        if key.trim().is_empty() {
            return Err("OpenAI API key is empty. Add a key to make this request.".into());
        }
        ask_openai(&client, model, key.trim(), &prompt, png)
    }
}

fn ask_openai(
    client: &Client,
    model: &str,
    key: &str,
    prompt: &str,
    png: Option<&[u8]>,
) -> Result<String, String> {
    let mut content = vec![json!({"type":"input_text", "text":prompt})];
    if let Some(bytes) = png {
        if bytes.is_empty() {
            return Err("The supplied PNG is empty.".into());
        }
        content.push(json!({
            "type":"input_image",
            "image_url":format!("data:image/png;base64,{}", BASE64.encode(bytes))
        }));
    }
    let body = json!({
        "model": model,
        "instructions": SYSTEM_TEXT,
        "input": [{"role":"user", "content":content}],
        "store": false, "max_output_tokens": 700
    });
    let response = client
        .post("https://api.openai.com/v1/responses")
        .bearer_auth(key)
        .json(&body)
        .send()
        .map_err(|e| request_error("OpenAI", e))?;
    let status = response.status();
    let value: Value = response
        .json()
        .map_err(|e| format!("OpenAI returned an unreadable response (HTTP {status}): {e}"))?;
    if !status.is_success() {
        return Err(service_error("OpenAI", status.as_u16(), &value));
    }
    let text = value
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .flat_map(|item| {
            item.get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        return Err(api_message(&value).unwrap_or("OpenAI returned no answer text.".into()));
    }
    Ok(text)
}

fn ask_ollama(
    client: &Client,
    model: &str,
    prompt: &str,
    png: Option<&[u8]>,
) -> Result<String, String> {
    let mut message = json!({"role":"user", "content":prompt});
    if let Some(bytes) = png {
        if bytes.is_empty() {
            return Err("The supplied PNG is empty.".into());
        }
        message["images"] = json!([BASE64.encode(bytes)]);
    }
    let body = json!({
        "model": model,
        "stream": false,
        "messages": [
            {"role":"system", "content":SYSTEM_TEXT},
            message
        ],
        "options":{"temperature":0.2}
    });
    let response = client
        .post("http://localhost:11434/api/chat")
        .json(&body)
        .send()
        .map_err(|e| request_error("Ollama", e))?;
    let status = response.status();
    let value: Value = response
        .json()
        .map_err(|e| format!("Ollama returned an unreadable response (HTTP {status}): {e}"))?;
    if !status.is_success() {
        return Err(service_error("Ollama", status.as_u16(), &value));
    }
    value
        .pointer("/message/content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| api_message(&value).unwrap_or("Ollama returned no answer text.".into()))
}

fn request_error(service: &str, error: reqwest::Error) -> String {
    if error.is_timeout() {
        format!(
            "{service} request timed out after {} seconds.",
            REQUEST_TIMEOUT.as_secs()
        )
    } else if service == "Ollama" && error.is_connect() {
        "Could not connect to Ollama at localhost:11434. Start Ollama and check that the selected model is installed.".into()
    } else {
        format!("{service} request failed: {error}")
    }
}

fn api_message(value: &Value) -> Option<String> {
    value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| value.get("error").and_then(Value::as_str))
        .or_else(|| value.get("message").and_then(Value::as_str))
        .map(str::to_owned)
}

fn service_error(service: &str, status: u16, value: &Value) -> String {
    let detail =
        api_message(value).unwrap_or_else(|| "No additional details were provided.".into());
    match status {
        401 | 403 if service == "OpenAI" => {
            format!("OpenAI rejected the API key or access: {detail}")
        }
        404 if service == "Ollama" => {
            format!("Ollama could not find the requested model or API route: {detail}")
        }
        429 => format!("{service} rate limit or quota reached: {detail}"),
        _ => format!("{service} returned HTTP {status}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_defaults_are_nonempty() {
        assert!(!OPENAI_MODEL.is_empty());
        assert!(!OLLAMA_MODEL.is_empty());
    }

    #[test]
    fn errors_surface_api_detail() {
        let value = json!({"error":{"message":"unknown model"}});
        assert_eq!(
            service_error("Ollama", 404, &value),
            "Ollama could not find the requested model or API route: unknown model"
        );
    }

    #[test]
    fn api_error_message_parses_common_shapes() {
        assert_eq!(
            api_message(&json!({"error":"bad key"})).as_deref(),
            Some("bad key")
        );
        assert_eq!(
            api_message(&json!({"message":"stopped"})).as_deref(),
            Some("stopped")
        );
    }
}
