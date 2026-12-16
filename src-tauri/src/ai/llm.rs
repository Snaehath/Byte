use crate::ai::manager::ModelTarget;
use crate::ai::providers::CloudProvider;
use crate::tools::ToolCall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Self { role: role.to_string(), content: content.into() }
    }
}

#[derive(Debug, Clone)]
pub struct LlmResult {
    pub content: String,
    pub tool_call: Option<ToolCall>,
}

/// Cloud replies may spend tokens on reasoning before answering, so they get a
/// larger output allowance than the local default.
const CLOUD_MIN_OUTPUT_TOKENS: u32 = 4096;

/// Beta header that enables `fallbacks` on Anthropic's Messages API.
const ANTHROPIC_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// Per-model request settings for cloud APIs. Models differ in which
/// parameters they accept, so these start from a guess and are corrected
/// (and remembered) when the API rejects a parameter.
#[derive(Clone, Debug, PartialEq)]
struct CloudQuirks {
    send_temperature: bool,
    /// Reasoning effort, sent in each provider's own format.
    effort: Option<String>,
    /// Anthropic only: let the API retry a declined request on a fallback model.
    fallbacks: bool,
}

impl CloudQuirks {
    fn guess(provider: CloudProvider, model: &str) -> Self {
        match provider {
            // Reasoning models reject custom temperatures, and only allow function
            // tools on /chat/completions with reasoning off. "none" is also the
            // fastest option, which suits a voice assistant.
            CloudProvider::OpenAi if is_openai_reasoning_model(model) => {
                Self { send_temperature: false, effort: Some("none".into()), fallbacks: false }
            }
            CloudProvider::OpenAi => Self { send_temperature: true, effort: None, fallbacks: false },
            // Gemini 3 and later can't turn thinking off, so keep it low. Google
            // recommends leaving temperature at its default for these models.
            CloudProvider::Gemini => Self { send_temperature: false, effort: Some("low".into()), fallbacks: false },
            // OpenRouter maps `reasoning.effort` onto each model, and ignores it for
            // models that don't reason.
            CloudProvider::OpenRouter => Self { send_temperature: true, effort: Some("low".into()), fallbacks: false },
            // Current Claude models always think; low effort keeps replies quick.
            // Sampling parameters are not accepted by this API version.
            CloudProvider::Anthropic => Self {
                send_temperature: false,
                effort: Some("low".into()),
                fallbacks: supports_anthropic_fallback(model),
            },
        }
    }

    fn apply(&self, provider: CloudProvider, body: &mut serde_json::Value, temperature: f32) {
        if let Some(obj) = body.as_object_mut() {
            for key in ["temperature", "reasoning_effort", "reasoning", "output_config", "fallbacks"] {
                obj.remove(key);
            }
        }
        if self.send_temperature {
            body["temperature"] = temperature.into();
        }
        if let Some(effort) = &self.effort {
            match provider {
                CloudProvider::OpenAi | CloudProvider::Gemini => body["reasoning_effort"] = effort.as_str().into(),
                CloudProvider::OpenRouter => {
                    body["reasoning"] = serde_json::json!({ "effort": effort, "exclude": true });
                }
                CloudProvider::Anthropic => body["output_config"] = serde_json::json!({ "effort": effort }),
            }
        }
        if self.fallbacks {
            body["fallbacks"] = "default".into();
        }
    }

    /// The next settings to try after a 400 error, if the error names a parameter we control.
    fn adjust(&self, provider: CloudProvider, error_body: &str) -> Option<Self> {
        let (param, message) = api_error(error_body);
        let mentions = |word: &str| param == word || message.contains(word);
        let mut next = self.clone();
        if self.fallbacks && mentions("fallback") {
            next.fallbacks = false;
        } else if mentions("reasoning") || mentions("effort") || mentions("output_config") {
            next.effort = match (provider, self.effort.as_deref()) {
                // OpenAI: "none" is required for tools on some models and rejected by others.
                (CloudProvider::OpenAi, Some("none")) => None,
                (CloudProvider::OpenAi, _) => Some("none".into()),
                _ => None,
            };
        } else if mentions("temperature") && self.send_temperature {
            next.send_temperature = false;
        }
        (next != *self).then_some(next)
    }
}

/// The `param` and lower-cased `message` of an API error body. Handles the
/// OpenAI/OpenRouter/Anthropic object form and Gemini's single-item array form.
fn api_error(body: &str) -> (String, String) {
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let err = parsed.get(0).unwrap_or(&parsed);
    let param = err.pointer("/error/param").and_then(|p| p.as_str()).unwrap_or_default().to_string();
    let message = err.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or(body).to_lowercase();
    (param, message)
}

/// o-series and gpt-5+ models reason by default.
fn is_openai_reasoning_model(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    if let Some(rest) = m.strip_prefix("gpt-") {
        let major: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return major.parse::<u32>().is_ok_and(|v| v >= 5);
    }
    m.strip_prefix('o').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Claude models that support server-side fallbacks when a safety classifier
/// declines a request.
fn supports_anthropic_fallback(model: &str) -> bool {
    matches!(
        model.trim(),
        "claude-fable-5-2" | "claude-fable-5-1" | "claude-opus-5-5" | "claude-opus-5" | "claude-sonnet-5-5"
    )
}

fn quirks_cache() -> &'static std::sync::Mutex<HashMap<String, CloudQuirks>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, CloudQuirks>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// POST a chat request and return the response JSON. For cloud targets,
/// parameters the model rejects are adjusted and the request retried.
pub async fn post_chat(
    client: &reqwest::Client,
    target: &ModelTarget,
    mut body: serde_json::Value,
    temperature: f32,
    timeout_secs: u64,
) -> Result<serde_json::Value, String> {
    let failed = |e: reqwest::Error| format!("Network request failed to {}: {}", target.url, e);
    let request = || client.post(&target.url).timeout(std::time::Duration::from_secs(timeout_secs));

    let (Some(provider), Some(api_key)) = (target.provider, target.api_key.as_deref()) else {
        body["temperature"] = temperature.into();
        let res = request().json(&body).send().await.map_err(failed)?;
        return read_response(res).await;
    };

    let cache_key = format!("{}:{}", provider.id(), target.model);
    let cached = quirks_cache().lock().ok().and_then(|c| c.get(&cache_key).cloned());
    let mut quirks = cached.unwrap_or_else(|| CloudQuirks::guess(provider, &target.model));
    let mut attempt = 0;
    loop {
        attempt += 1;
        quirks.apply(provider, &mut body, temperature);
        let mut req = provider.authorize(request(), api_key);
        if quirks.fallbacks {
            req = req.header("anthropic-beta", ANTHROPIC_FALLBACK_BETA);
        }
        let res = req.json(&body).send().await.map_err(failed)?;
        if res.status().as_u16() == 400 {
            let text = res.text().await.unwrap_or_default();
            match quirks.adjust(provider, &text) {
                Some(next) if attempt < 4 => {
                    log::warn!("{} rejected {:?}; retrying with {:?}", target.model, quirks, next);
                    quirks = next;
                    continue;
                }
                _ => return Err(format!("Chat completion error (status 400 Bad Request): {text}")),
            }
        }
        let result = read_response(res).await;
        if result.is_ok() {
            if let Ok(mut cache) = quirks_cache().lock() {
                cache.insert(cache_key, quirks);
            }
        }
        return result;
    }
}

async fn read_response(res: reqwest::Response) -> Result<serde_json::Value, String> {
    let status = res.status();
    if status.is_success() {
        res.json().await.map_err(|e| format!("Failed to parse response JSON: {e}"))
    } else {
        let text = res.text().await.unwrap_or_default();
        Err(format!("Chat completion error (status {status}): {text}"))
    }
}

/// Ask the text model for a reply or a tool call (local Ollama or any cloud provider).
pub async fn chat_completion(
    client: &reqwest::Client,
    target: &ModelTarget,
    messages: &[ChatMessage],
    tools: Option<&[serde_json::Value]>,
    temperature: f32,
    max_tokens: u32,
    reasoning_effort: &str,
) -> Result<LlmResult, String> {
    let tools = tools.filter(|t| !t.is_empty());
    let cloud_tokens = max_tokens.max(CLOUD_MIN_OUTPUT_TOKENS);

    if target.provider == Some(CloudProvider::Anthropic) {
        let body = anthropic::request(&target.model, messages, tools, cloud_tokens);
        let val = post_chat(client, target, body, temperature, 60).await?;
        return anthropic::parse(&val);
    }

    let mut body = serde_json::json!({
        "model": target.model,
        "messages": messages,
    });
    match target.provider {
        None => {
            body["max_tokens"] = max_tokens.into();
            if !reasoning_effort.is_empty() {
                body["reasoning_effort"] = reasoning_effort.into();
            }
        }
        Some(CloudProvider::OpenAi) => body["max_completion_tokens"] = max_tokens.into(),
        Some(_) => body["max_tokens"] = cloud_tokens.into(),
    }
    if let Some(tool_list) = tools {
        body["tools"] = serde_json::Value::Array(tool_list.to_vec());
    }

    let val = post_chat(client, target, body, temperature, 60).await?;
    let message = val
        .pointer("/choices/0/message")
        .ok_or_else(|| "No valid message content found in choices array".to_string())?;

    // 1. Native tool_calls
    if let Some(func) = message.pointer("/tool_calls/0/function") {
        let name = func.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_string();
        let parameters = match func.get("arguments") {
            Some(serde_json::Value::String(args)) => serde_json::from_str(args).unwrap_or_default(),
            Some(serde_json::Value::Object(args)) => args.clone().into_iter().collect(),
            _ => HashMap::new(),
        };
        if !name.is_empty() {
            return Ok(LlmResult { content: String::new(), tool_call: Some(ToolCall { tool: name, parameters }) });
        }
    }

    // 2. Free text, with a fallback parser for models that write tool calls as JSON
    let content = message.get("content").and_then(|c| c.as_str()).unwrap_or_default().to_string();
    let tool_call = crate::tools::parse_tool_call(&content);
    Ok(LlmResult { content, tool_call })
}

/// Ask the vision model about an image given as a `data:` URL.
pub async fn describe_image(
    client: &reqwest::Client,
    target: &ModelTarget,
    instructions: &str,
    query: &str,
    data_url: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    let anthropic = target.provider == Some(CloudProvider::Anthropic);
    let body = if anthropic {
        anthropic::image_request(&target.model, instructions, query, data_url, CLOUD_MIN_OUTPUT_TOKENS)?
    } else {
        serde_json::json!({
            "model": target.model,
            "messages": [
                { "role": "system", "content": instructions },
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": query },
                        { "type": "image_url", "image_url": { "url": data_url } }
                    ]
                }
            ]
        })
    };
    let val = post_chat(client, target, body, 0.2, timeout_secs).await?;
    let text = if anthropic {
        anthropic::parse(&val)?.content
    } else {
        val.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or_default().to_string()
    };
    Some(text.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "The vision model returned an empty answer.".to_string())
}

/// Anthropic Messages API: request building and response parsing.
mod anthropic {
    use super::{ChatMessage, LlmResult};
    use crate::tools::ToolCall;
    use serde_json::{json, Value};

    /// Build a Messages API request. System messages (including tool-result
    /// instructions added mid-conversation) go into the top-level `system`
    /// field, and consecutive turns from the same role are merged so user and
    /// assistant turns alternate.
    pub fn request(model: &str, messages: &[ChatMessage], tools: Option<&[Value]>, max_tokens: u32) -> Value {
        let mut system: Vec<&str> = Vec::new();
        let mut turns: Vec<(&str, String)> = Vec::new();
        for m in messages {
            let role = match m.role.as_str() {
                "system" => {
                    system.push(&m.content);
                    continue;
                }
                "assistant" => "assistant",
                _ => "user",
            };
            if turns.is_empty() && role == "assistant" {
                continue; // a conversation must start with the user
            }
            match turns.last_mut() {
                Some((last, text)) if *last == role => {
                    text.push_str("\n\n");
                    text.push_str(&m.content);
                }
                _ => turns.push((role, m.content.clone())),
            }
        }

        let mut body = json!({
            "model": model,
            "max_tokens": max_tokens,
            "messages": turns.iter().map(|(role, text)| json!({ "role": role, "content": text })).collect::<Vec<_>>(),
        });
        if !system.is_empty() {
            body["system"] = system.join("\n\n").into();
        }
        if let Some(tools) = tools {
            body["tools"] = tools.iter().filter_map(tool).collect::<Vec<_>>().into();
        }
        body
    }

    /// Convert an OpenAI-style function tool to an Anthropic tool definition.
    fn tool(openai: &Value) -> Option<Value> {
        let f = openai.get("function")?;
        Some(json!({
            "name": f.get("name")?,
            "description": f.get("description").cloned().unwrap_or_else(|| "".into()),
            "input_schema": f.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
        }))
    }

    /// Image question: the image goes before the text, as Anthropic recommends.
    pub fn image_request(model: &str, system: &str, query: &str, data_url: &str, max_tokens: u32) -> Result<Value, String> {
        let (media_type, data) = data_url
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .ok_or_else(|| "Screenshot is not a base64 data URL.".to_string())?;
        Ok(json!({
            "model": model,
            "max_tokens": max_tokens,
            "system": system,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image", "source": { "type": "base64", "media_type": media_type, "data": data } },
                    { "type": "text", "text": query }
                ]
            }]
        }))
    }

    /// Read text and the first tool call from a Messages API response.
    pub fn parse(val: &Value) -> Result<LlmResult, String> {
        let stop_reason = val.get("stop_reason").and_then(|s| s.as_str()).unwrap_or_default();
        if stop_reason == "refusal" {
            log::warn!("Claude declined the request: {}", val.get("stop_details").unwrap_or(&Value::Null));
            return Ok(LlmResult { content: "Sorry, I can't help with that one.".to_string(), tool_call: None });
        }
        let blocks = val
            .get("content")
            .and_then(|c| c.as_array())
            .ok_or_else(|| "No content found in Claude's response".to_string())?;

        let tool_call = blocks.iter().find(|b| b["type"] == "tool_use").and_then(|b| {
            let name = b.get("name")?.as_str()?.to_string();
            let parameters = b.get("input").and_then(|i| i.as_object()).cloned().unwrap_or_default().into_iter().collect();
            Some(ToolCall { tool: name, parameters })
        });
        if tool_call.is_some() {
            return Ok(LlmResult { content: String::new(), tool_call });
        }
        if stop_reason == "max_tokens" {
            log::warn!("Claude's reply was cut off at max_tokens");
        }
        let content = blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("");
        Ok(LlmResult { content, tool_call: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reasoning_model_detection() {
        for m in ["gpt-5", "gpt-5-mini", "gpt-6.1-terra", "o3", "o4-mini"] {
            assert!(is_openai_reasoning_model(m), "{m}");
        }
        for m in ["gpt-4.1-mini", "gpt-4o", "gpt-3.5-turbo", "omni-moderation"] {
            assert!(!is_openai_reasoning_model(m), "{m}");
        }
    }

    #[test]
    fn test_quirks_adjust_from_api_errors() {
        let openai = CloudProvider::OpenAi;
        let tools_error = r#"{"error":{"message":"Function tools with reasoning_effort are not supported for gpt-6.1-terra in /v1/chat/completions. To use function tools, use /v1/responses or set reasoning_effort to 'none'.","param":"reasoning_effort"}}"#;
        let start = CloudQuirks { send_temperature: false, effort: None, fallbacks: false };
        assert_eq!(start.adjust(openai, tools_error).unwrap().effort.as_deref(), Some("none"));

        let temp_error = r#"{"error":{"message":"Unsupported value: 'temperature' does not support 0.2","param":"temperature"}}"#;
        assert!(!CloudQuirks::guess(openai, "gpt-4.1").adjust(openai, temp_error).unwrap().send_temperature);

        let other = r#"{"error":{"message":"other","param":"messages"}}"#;
        assert!(CloudQuirks::guess(openai, "gpt-4.1").adjust(openai, other).is_none());
    }

    #[test]
    fn test_quirks_for_other_providers() {
        // Gemini wraps errors in a one-item array.
        let gemini_error = r#"[{"error":{"code":400,"message":"Invalid reasoning_effort for this model","status":"INVALID_ARGUMENT"}}]"#;
        let gemini = CloudQuirks::guess(CloudProvider::Gemini, "gemini-4-hydrogen");
        assert_eq!(gemini.adjust(CloudProvider::Gemini, gemini_error).unwrap().effort, None);

        let claude = CloudQuirks::guess(CloudProvider::Anthropic, "claude-opus-5-5");
        assert!(claude.fallbacks);
        let fallback_error = r#"{"type":"error","error":{"type":"invalid_request_error","message":"fallbacks: not supported"}}"#;
        assert!(!claude.adjust(CloudProvider::Anthropic, fallback_error).unwrap().fallbacks);
        let effort_error = r#"{"type":"error","error":{"type":"invalid_request_error","message":"output_config.effort: not supported on this model"}}"#;
        let no_fallback = CloudQuirks { fallbacks: false, ..claude };
        assert_eq!(no_fallback.adjust(CloudProvider::Anthropic, effort_error).unwrap().effort, None);
        assert!(!CloudQuirks::guess(CloudProvider::Anthropic, "claude-haiku-5-5").fallbacks);
    }

    #[test]
    fn test_apply_uses_each_providers_format() {
        let mut body = serde_json::json!({ "model": "gpt-6.1-terra" });
        CloudQuirks::guess(CloudProvider::OpenAi, "gpt-6.1-terra").apply(CloudProvider::OpenAi, &mut body, 0.2);
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("temperature").is_none());

        let mut body = serde_json::json!({});
        CloudQuirks::guess(CloudProvider::OpenRouter, "openai/gpt-4.1-mini").apply(CloudProvider::OpenRouter, &mut body, 0.2);
        assert_eq!(body["reasoning"]["effort"], "low");

        let mut body = serde_json::json!({});
        CloudQuirks::guess(CloudProvider::Anthropic, "claude-opus-5-5").apply(CloudProvider::Anthropic, &mut body, 0.2);
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["fallbacks"], "default");
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn test_anthropic_request_shape() {
        let messages = [
            ChatMessage::new("system", "You are Byte."),
            ChatMessage::new("user", "hi"),
            ChatMessage::new("assistant", "hello"),
            ChatMessage::new("user", "what's the weather?"),
            ChatMessage::new("system", "Tool result: sunny"),
        ];
        let tools = [serde_json::json!({
            "type": "function",
            "function": { "name": "web_search", "description": "Search", "parameters": { "type": "object", "properties": { "q": { "type": "string" } } } }
        })];
        let body = anthropic::request("claude-opus-5-5", &messages, Some(&tools), 4096);
        assert_eq!(body["system"], "You are Byte.\n\nTool result: sunny");
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["tools"][0]["name"], "web_search");
        assert_eq!(body["tools"][0]["input_schema"]["properties"]["q"]["type"], "string");
    }

    #[test]
    fn test_anthropic_parse() {
        let tool = serde_json::json!({
            "stop_reason": "tool_use",
            "content": [
                { "type": "text", "text": "Opening it." },
                { "type": "tool_use", "id": "toolu_1", "name": "open_url", "input": { "url": "youtube.com" } }
            ]
        });
        let r = anthropic::parse(&tool).unwrap();
        let call = r.tool_call.unwrap();
        assert_eq!(call.tool, "open_url");
        assert_eq!(call.parameters["url"], "youtube.com");

        let text = serde_json::json!({ "stop_reason": "end_turn", "content": [{ "type": "thinking", "thinking": "" }, { "type": "text", "text": "Hi!" }] });
        assert_eq!(anthropic::parse(&text).unwrap().content, "Hi!");

        let refusal = serde_json::json!({ "stop_reason": "refusal", "content": [] });
        assert!(anthropic::parse(&refusal).unwrap().tool_call.is_none());
    }

    #[test]
    fn test_anthropic_image_request() {
        let body = anthropic::image_request("claude-opus-5-5", "sys", "what's this?", "data:image/jpeg;base64,AAAA", 1024).unwrap();
        assert_eq!(body["messages"][0]["content"][0]["source"]["media_type"], "image/jpeg");
        assert_eq!(body["messages"][0]["content"][0]["source"]["data"], "AAAA");
        assert!(anthropic::image_request("m", "s", "q", "not-a-data-url", 1).is_err());
    }
}
