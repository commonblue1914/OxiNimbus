//! The language model behind the built-in assistant, over HTTP.
//!
//! Two exchanges, chosen by the organization's `api_style` and nothing
//! else: chat completions as OpenAI defined them, which Ollama, LM Studio,
//! llama.cpp, vLLM and most hosted services answer, and the Messages
//! exchange of Claude. Neither knows a maker's name or a model's: the
//! address, the model and the key are what the administrator typed.
//!
//! **Which addresses are called.** The address is one an organization's
//! administrator typed, and on a shared server that administrator is not
//! the operator. So, as for partner hosts (`ocm_net_guard`): a public host
//! name over HTTPS, checked on the address it resolves to at the moment of
//! connecting, and nothing else. A model on the server's own network (the
//! usual place for a local one) is called only where the operator listed
//! its address in `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES`; plain HTTP is
//! possible there and nowhere else. No redirect is followed and no proxy
//! from the environment is used.
//!
//! What a service says when it refuses goes to the log as a status and a
//! short code. Its message does not: it can quote the request, which
//! holds what the person asked and text from their files.
//!
//! Design: `docs/architecture/ai-assistant.md`.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::application::ports::ai_assistant_ports::{
    ApiStyle, ChatModelError, ChatModelPort, ChatReply, ChatRequest, ModelAddress, Stop, ToolCall,
    Turn,
};
use crate::infrastructure::services::ocm_net_guard::{
    BodyError, client_builder, read_capped, refusal_in,
};

/// As the partner client: the product, without a version.
const USER_AGENT: &str = "OxiNimbus";
/// The Messages exchange is dated; this is the date it is written for.
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Room for an answer in the Messages exchange, which requires a number.
/// Below what a request without a stream can carry before it times out.
const ANTHROPIC_MAX_TOKENS: u32 = 16_000;
/// An answer is text and a few tool calls.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

// ── The operator's list ─────────────────────────────────────────────────

/// One entry of `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAddress {
    /// The organization the entry is for. `None` (single-organization
    /// servers only): the one there is.
    pub tenant: Option<Uuid>,
    /// `scheme://host[:port]`, as the URL parser writes it.
    pub origin: String,
}

fn origin_of(url: &url::Url) -> Option<String> {
    matches!(url.scheme(), "http" | "https")
        .then(|| url.origin().ascii_serialization())
        .filter(|origin| origin != "null")
}

/// Parse `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES`: entries separated by
/// commas or white space, each `[<organization id>=]http[s]://host[:port]`.
///
/// Strict, and read once at boot: an entry that does not parse stops the
/// server with the entry named, because a typo must not silently become
/// "no exception" or, worse, another one. On a multi-tenant server every
/// entry says which organization it is for; an exception for all of them
/// would let any organization's administrator aim the server at it.
pub fn parse_local_addresses(raw: &str, multi_tenant: bool) -> Result<Vec<LocalAddress>, String> {
    let mut out = Vec::new();
    for entry in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
    {
        let (tenant, rest) = match entry.split_once('=') {
            Some((id, rest)) => {
                let id = Uuid::parse_str(id)
                    .map_err(|_| format!("`{entry}`: `{id}` is not an organization id (a UUID)"))?;
                (Some(id), rest)
            }
            None => (None, entry),
        };
        if multi_tenant && tenant.is_none() {
            return Err(format!(
                "`{entry}`: on a multi-tenant server an entry names its organization, \
                 as `<organization id>={entry}`"
            ));
        }
        let url = url::Url::parse(rest)
            .map_err(|_| format!("`{entry}`: expected http://host:port or https://host"))?;
        let bare = url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        let origin = origin_of(&url).filter(|_| bare).ok_or_else(|| {
            format!("`{entry}`: expected http://host:port or https://host, without a path")
        })?;
        out.push(LocalAddress { tenant, origin });
    }
    Ok(out)
}

// ── Where a request goes ────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// Listed by the operator: straight there.
    Local,
    /// A public host over HTTPS, checked when connecting.
    Public,
}

/// The address as a URL the client may call, and by which client.
fn route(
    local: &[LocalAddress],
    tenant: Uuid,
    base_url: &str,
) -> Result<(url::Url, Route), ChatModelError> {
    let url = url::Url::parse(base_url.trim()).map_err(|_| ChatModelError::AddressNotAllowed)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ChatModelError::AddressNotAllowed);
    }
    let origin = origin_of(&url).ok_or(ChatModelError::AddressNotAllowed)?;
    if local
        .iter()
        .any(|l| l.origin == origin && l.tenant.is_none_or(|t| t == tenant))
    {
        return Ok((url, Route::Local));
    }
    // The resolver that keeps the public client off the server's own
    // network is not asked for an address written as one, in any spelling
    // the parser reads as an address. So only names go that way.
    match url.host() {
        Some(url::Host::Domain(_)) if url.scheme() == "https" => Ok((url, Route::Public)),
        _ => Err(ChatModelError::AddressNotAllowed),
    }
}

/// `base` + `tail`, whatever slashes `base` ends in.
fn endpoint(base: &url::Url, style: ApiStyle) -> String {
    let base = base.as_str().trim_end_matches('/');
    match style {
        ApiStyle::Openai => format!("{base}/chat/completions"),
        // People type the address with and without `/v1`.
        ApiStyle::Anthropic if base.ends_with("/v1") => format!("{base}/messages"),
        ApiStyle::Anthropic => format!("{base}/v1/messages"),
    }
}

// ── Chat completions ────────────────────────────────────────────────────

fn openai_body(model: &str, request: &ChatRequest) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": request.system })];
    for turn in &request.turns {
        match turn {
            Turn::User(text) => messages.push(json!({ "role": "user", "content": text })),
            Turn::Assistant {
                text,
                calls,
                native,
            } => {
                // Written out again from what was understood, not sent
                // back as it came: servers differ in what they add to a
                // message and in what they accept back.
                let mut message = Map::new();
                message.insert("role".into(), "assistant".into());
                message.insert("content".into(), text.as_str().into());
                // The one addition some servers insist on getting back
                // with a tool call.
                if let Some(reasoning) = native
                    .as_ref()
                    .and_then(|n| n.get("reasoning_content"))
                    .filter(|r| r.is_string())
                {
                    message.insert("reasoning_content".into(), reasoning.clone());
                }
                if !calls.is_empty() {
                    let calls: Vec<Value> = calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": Value::Object(call.arguments.clone()).to_string(),
                                },
                            })
                        })
                        .collect();
                    message.insert("tool_calls".into(), calls.into());
                }
                messages.push(Value::Object(message));
            }
            Turn::ToolResults(results) => {
                for result in results {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": result.call_id,
                        "content": result.content,
                    }));
                }
            }
        }
    }
    let mut body = Map::new();
    body.insert("model".into(), model.into());
    body.insert("messages".into(), messages.into());
    body.insert("stream".into(), false.into());
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    },
                })
            })
            .collect();
        body.insert("tools".into(), tools.into());
    }
    Value::Object(body)
}

/// Arguments as a model wrote them: a string of JSON in this exchange, an
/// object from servers that are generous. Anything else is no arguments,
/// and the tool says what it misses.
fn arguments(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

/// `content` is a string, or a list of parts of which some are text.
fn openai_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn openai_reply(answer: &Value) -> Result<ChatReply, ChatModelError> {
    let choice = answer
        .get("choices")
        .and_then(|c| c.get(0))
        .ok_or(ChatModelError::BadAnswer)?;
    let message = choice
        .get("message")
        .filter(|m| m.is_object())
        .ok_or(ChatModelError::BadAnswer)?;
    let text = openai_text(message.get("content"));
    let calls: Vec<ToolCall> = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, call)| {
            let function = call.get("function")?;
            Some(ToolCall {
                // Some local servers leave the id out.
                id: call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map_or_else(|| format!("call_{i}"), str::to_owned),
                name: function.get("name")?.as_str()?.to_owned(),
                arguments: arguments(function.get("arguments")),
            })
        })
        .collect();
    let refused = message
        .get("refusal")
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty());
    let stop = match choice.get("finish_reason").and_then(Value::as_str) {
        Some("content_filter") => Stop::Refused,
        Some("length") => Stop::Length,
        // Some servers say "stop" with calls in the message.
        _ if !calls.is_empty() => Stop::Tools,
        _ if refused && text.is_empty() => Stop::Refused,
        Some("stop") | None => Stop::Done,
        Some(_) => Stop::Other,
    };
    Ok(ChatReply {
        text,
        calls,
        stop,
        native: message.clone(),
    })
}

// ── Messages ────────────────────────────────────────────────────────────

fn anthropic_body(model: &str, request: &ChatRequest) -> Value {
    let mut messages = Vec::new();
    for turn in &request.turns {
        match turn {
            Turn::User(text) => messages.push(json!({ "role": "user", "content": text })),
            // As it came, when it came from the model in this run: its
            // reasoning is in there and has to come back unchanged.
            Turn::Assistant {
                native: Some(content),
                ..
            } => messages.push(json!({ "role": "assistant", "content": content })),
            Turn::Assistant { text, .. } => {
                messages.push(json!({ "role": "assistant", "content": text }));
            }
            Turn::ToolResults(results) => {
                let blocks: Vec<Value> = results
                    .iter()
                    .map(|result| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": result.call_id,
                            "content": result.content,
                            "is_error": result.failed,
                        })
                    })
                    .collect();
                messages.push(json!({ "role": "user", "content": blocks }));
            }
        }
    }
    let mut body = Map::new();
    body.insert("model".into(), model.into());
    body.insert("max_tokens".into(), ANTHROPIC_MAX_TOKENS.into());
    body.insert("system".into(), request.system.as_str().into());
    body.insert("messages".into(), messages.into());
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                })
            })
            .collect();
        body.insert("tools".into(), tools.into());
    }
    Value::Object(body)
}

fn anthropic_reply(answer: &Value) -> Result<ChatReply, ChatModelError> {
    let blocks = answer
        .get("content")
        .and_then(Value::as_array)
        .ok_or(ChatModelError::BadAnswer)?;
    let kind = |block: &Value| block.get("type").and_then(Value::as_str).map(str::to_owned);
    let text = blocks
        .iter()
        .filter(|b| kind(b).as_deref() == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    let calls: Vec<ToolCall> = blocks
        .iter()
        .filter(|b| kind(b).as_deref() == Some("tool_use"))
        .filter_map(|b| {
            Some(ToolCall {
                id: b.get("id")?.as_str()?.to_owned(),
                name: b.get("name")?.as_str()?.to_owned(),
                arguments: arguments(b.get("input")),
            })
        })
        .collect();
    let stop = match answer.get("stop_reason").and_then(Value::as_str) {
        Some("end_turn" | "stop_sequence") => Stop::Done,
        Some("tool_use") => Stop::Tools,
        Some("max_tokens") => Stop::Length,
        Some("refusal") => Stop::Refused,
        _ => Stop::Other,
    };
    // An empty text block is not accepted back.
    let native: Vec<Value> = blocks
        .iter()
        .filter(|b| {
            kind(b).as_deref() != Some("text")
                || b.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.is_empty())
        })
        .cloned()
        .collect();
    Ok(ChatReply {
        text,
        calls,
        stop,
        native: native.into(),
    })
}

// ── The client ──────────────────────────────────────────────────────────

fn secret(value: &str) -> Result<HeaderValue, ChatModelError> {
    // A key with a line break in it is not a key any service made.
    let mut value = HeaderValue::from_str(value).map_err(|_| ChatModelError::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

fn headers(address: &ModelAddress) -> Result<HeaderMap, ChatModelError> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    match address.api_style {
        ApiStyle::Openai => {
            if let Some(key) = &address.api_key {
                headers.insert(AUTHORIZATION, secret(&format!("Bearer {key}"))?);
            }
        }
        ApiStyle::Anthropic => {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static(ANTHROPIC_VERSION),
            );
            if let Some(key) = &address.api_key {
                headers.insert(HeaderName::from_static("x-api-key"), secret(key)?);
            }
        }
    }
    Ok(headers)
}

fn refused_by_status(status: u16) -> ChatModelError {
    match status {
        401 | 403 => ChatModelError::Unauthorized,
        404 => ChatModelError::NotFound,
        429 => ChatModelError::RateLimited,
        400..=499 => ChatModelError::Rejected,
        _ => ChatModelError::Failed,
    }
}

/// The short code a service gives with an error (`error.type`,
/// `error.code`), for the log. Never its message.
fn error_code(body: &[u8]) -> String {
    let code = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
        let error = v.get("error")?;
        ["code", "type"]
            .iter()
            .find_map(|k| error.get(*k).and_then(Value::as_str).map(str::to_owned))
    });
    code.unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(60)
        .collect()
}

pub struct HttpChatModel {
    public: reqwest::Client,
    direct: reqwest::Client,
    local: Vec<LocalAddress>,
}

impl HttpChatModel {
    /// `timeout`: for one request to the model, all of it. A model on a
    /// small machine takes minutes for a long text.
    pub fn new(local: Vec<LocalAddress>, timeout: Duration) -> Result<Self, reqwest::Error> {
        let build = |guarded: bool| {
            client_builder(guarded)
                .user_agent(USER_AGENT)
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(timeout)
                .build()
        };
        Ok(Self {
            public: build(true)?,
            direct: build(false)?,
            local,
        })
    }
}

#[async_trait]
impl ChatModelPort for HttpChatModel {
    async fn complete(
        &self,
        address: &ModelAddress,
        request: &ChatRequest,
    ) -> Result<ChatReply, ChatModelError> {
        let (base, route) = route(&self.local, address.tenant, &address.base_url)?;
        let client = match route {
            Route::Local => &self.direct,
            Route::Public => &self.public,
        };
        let body = match address.api_style {
            ApiStyle::Openai => openai_body(&address.model, request),
            ApiStyle::Anthropic => anthropic_body(&address.model, request),
        };
        let host = base.host_str().unwrap_or_default().to_owned();
        let failed = |reason: &ChatModelError, status: Option<u16>, code: &str| {
            tracing::warn!(
                target: "oxicloud::ai_assistant",
                reason = reason.reason(),
                host = %host,
                status,
                code,
                "the assistant's model gave no answer",
            );
        };
        let response = client
            .post(endpoint(&base, address.api_style))
            .headers(headers(address)?)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let reason = if refusal_in(&e).is_some() {
                    ChatModelError::AddressNotAllowed
                } else if e.is_timeout() {
                    ChatModelError::TimedOut
                } else {
                    ChatModelError::Unreachable
                };
                failed(&reason, None, "");
                reason
            })?;
        let status = response.status();
        let bytes = read_capped(response, MAX_ANSWER_BYTES).await.map_err(|e| {
            let reason = match e {
                BodyError::TooLarge => ChatModelError::BadAnswer,
                BodyError::Transport(e) if e.is_timeout() => ChatModelError::TimedOut,
                BodyError::Transport(_) => ChatModelError::Unreachable,
            };
            failed(&reason, Some(status.as_u16()), "");
            reason
        })?;
        if !status.is_success() {
            let reason = refused_by_status(status.as_u16());
            failed(&reason, Some(status.as_u16()), &error_code(&bytes));
            return Err(reason);
        }
        let answer: Value = serde_json::from_slice(&bytes).map_err(|_| {
            failed(&ChatModelError::BadAnswer, Some(status.as_u16()), "");
            ChatModelError::BadAnswer
        })?;
        match address.api_style {
            ApiStyle::Openai => openai_reply(&answer),
            ApiStyle::Anthropic => anthropic_reply(&answer),
        }
        .inspect_err(|e| failed(e, Some(status.as_u16()), ""))
    }

    fn may_call(&self, tenant: Uuid, base_url: &str) -> bool {
        route(&self.local, tenant, base_url).is_ok()
    }

    fn local_addresses(&self, tenant: Uuid) -> Vec<String> {
        self.local
            .iter()
            .filter(|l| l.tenant.is_none_or(|t| t == tenant))
            .map(|l| l.origin.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::ai_assistant_ports::{ToolResult, ToolSpec};

    const ORG: Uuid = Uuid::from_u128(7);
    const OTHER: Uuid = Uuid::from_u128(8);

    fn local(raw: &str) -> Vec<LocalAddress> {
        parse_local_addresses(raw, false).unwrap()
    }

    #[test]
    fn the_operators_list_is_read_strictly() {
        assert_eq!(
            local("http://ollama:11434, https://ai.internal"),
            vec![
                LocalAddress {
                    tenant: None,
                    origin: "http://ollama:11434".into()
                },
                LocalAddress {
                    tenant: None,
                    origin: "https://ai.internal".into()
                },
            ]
        );
        assert!(local("").is_empty());
        for bad in [
            "ollama:11434",
            "http://ollama:11434/v1",
            "ftp://ollama",
            "http://user@ollama",
            "http://ollama?x=1",
            "not-an-id=http://ollama",
        ] {
            assert!(parse_local_addresses(bad, false).is_err(), "{bad}");
        }
        // On a shared server an entry is somebody's.
        assert!(parse_local_addresses("http://ollama:11434", true).is_err());
        let named = parse_local_addresses(&format!("{ORG}=http://ollama:11434"), true).unwrap();
        assert_eq!(named[0].tenant, Some(ORG));
    }

    #[test]
    fn only_listed_addresses_on_the_servers_own_network_are_called() {
        let list = parse_local_addresses(&format!("{ORG}=http://ollama:11434"), true).unwrap();
        let go = |tenant, url: &str| route(&list, tenant, url).map(|(_, r)| r);

        assert_eq!(go(ORG, "http://ollama:11434/v1"), Ok(Route::Local));
        // Somebody else's exception is not this organization's.
        assert_eq!(
            go(OTHER, "http://ollama:11434/v1"),
            Err(ChatModelError::AddressNotAllowed)
        );
        // Another port is another address.
        assert_eq!(
            go(ORG, "http://ollama:8080/v1"),
            Err(ChatModelError::AddressNotAllowed)
        );
        assert_eq!(go(ORG, "https://api.example.com/v1"), Ok(Route::Public));
        // Regression guard: an address written as an address never takes
        // the public way, because the resolver that would refuse it is not
        // asked. Every spelling the parser reads as one counts.
        for address in [
            "https://127.0.0.1/v1",
            "https://2130706433/v1",
            "https://0x7f000001/v1",
            "https://127.1/v1",
            "https://[::1]/v1",
            "https://169.254.169.254/latest",
            "https://10.0.0.5:8443/v1",
        ] {
            assert_eq!(
                go(ORG, address),
                Err(ChatModelError::AddressNotAllowed),
                "{address}"
            );
        }
        // Plain HTTP only where the operator listed it.
        for address in [
            "http://api.example.com/v1",
            "https://user:pw@api.example.com/v1",
            "https://api.example.com/v1?key=1",
            "file:///etc/passwd",
            "ollama:11434",
            "",
        ] {
            assert_eq!(
                go(ORG, address),
                Err(ChatModelError::AddressNotAllowed),
                "{address}"
            );
        }
    }

    #[test]
    fn the_address_is_completed_for_each_exchange() {
        let at = |base: &str, style| endpoint(&url::Url::parse(base).unwrap(), style);
        assert_eq!(
            at("http://ollama:11434/v1/", ApiStyle::Openai),
            "http://ollama:11434/v1/chat/completions"
        );
        assert_eq!(
            at("https://api.anthropic.com", ApiStyle::Anthropic),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            at("https://api.anthropic.com/v1", ApiStyle::Anthropic),
            "https://api.anthropic.com/v1/messages"
        );
    }

    fn conversation() -> ChatRequest {
        ChatRequest {
            system: "Be brief.".into(),
            turns: vec![
                Turn::User("Where is the budget?".into()),
                Turn::Assistant {
                    text: String::new(),
                    calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "search".into(),
                        arguments: json!({ "query": "budget" }).as_object().unwrap().clone(),
                    }],
                    native: Some(json!([
                        { "type": "thinking", "thinking": "", "signature": "s" },
                        { "type": "tool_use", "id": "c1", "name": "search",
                          "input": { "query": "budget" } },
                    ])),
                },
                Turn::ToolResults(vec![ToolResult {
                    call_id: "c1".into(),
                    content: "{\"results\":[]}".into(),
                    failed: false,
                }]),
            ],
            tools: vec![ToolSpec {
                name: "search".into(),
                description: "Search files".into(),
                parameters: json!({ "type": "object" }),
            }],
        }
    }

    #[test]
    fn chat_completions_are_asked_in_their_own_words() {
        let body = openai_body("llama3", &conversation());
        assert_eq!(body["model"], "llama3");
        assert_eq!(body["stream"], false);
        assert_eq!(
            body["messages"][0],
            json!({ "role": "system", "content": "Be brief." })
        );
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["name"],
            "search"
        );
        // Arguments travel as a string of JSON in this exchange.
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"],
            "{\"query\":\"budget\"}"
        );
        assert_eq!(
            body["messages"][3],
            json!({ "role": "tool", "tool_call_id": "c1", "content": "{\"results\":[]}" })
        );
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            json!({ "type": "object" })
        );
        // Nothing a server could reject for being of another maker.
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn messages_are_asked_in_their_own_words() {
        let body = anthropic_body("claude-opus-5-6", &conversation());
        assert_eq!(body["system"], "Be brief.");
        assert_eq!(body["max_tokens"], ANTHROPIC_MAX_TOKENS);
        assert_eq!(
            body["messages"][0],
            json!({ "role": "user", "content": "Where is the budget?" })
        );
        // The model's own blocks go back as they came, reasoning included.
        assert_eq!(body["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(body["messages"][1]["content"][0]["signature"], "s");
        assert_eq!(
            body["messages"][2]["content"][0],
            json!({ "type": "tool_result", "tool_use_id": "c1",
                    "content": "{\"results\":[]}", "is_error": false })
        );
        assert_eq!(
            body["tools"][0]["input_schema"],
            json!({ "type": "object" })
        );
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn a_chat_completions_answer_is_understood_also_from_sloppy_servers() {
        let done = openai_reply(&json!({
            "choices": [{ "finish_reason": "stop",
                          "message": { "role": "assistant", "content": "Here." } }]
        }))
        .unwrap();
        assert_eq!((done.text.as_str(), done.stop), ("Here.", Stop::Done));

        // "stop" with a call, the id missing, the arguments an object.
        let call = openai_reply(&json!({
            "choices": [{ "finish_reason": "stop", "message": {
                "role": "assistant", "content": null,
                "tool_calls": [{ "function": { "name": "fetch", "arguments": { "id": "x" } } }],
            } }]
        }))
        .unwrap();
        assert_eq!(call.stop, Stop::Tools);
        assert_eq!(call.calls[0].id, "call_0");
        assert_eq!(call.calls[0].arguments["id"], "x");

        // Arguments that are not JSON are no arguments; the tool says so.
        let broken = openai_reply(&json!({
            "choices": [{ "finish_reason": "tool_calls", "message": {
                "tool_calls": [{ "id": "a", "function": { "name": "fetch", "arguments": "{" } }],
            } }]
        }))
        .unwrap();
        assert!(broken.calls[0].arguments.is_empty());

        let filtered = openai_reply(&json!({
            "choices": [{ "finish_reason": "content_filter", "message": { "content": "" } }]
        }))
        .unwrap();
        assert_eq!(filtered.stop, Stop::Refused);
        let cut = openai_reply(&json!({
            "choices": [{ "finish_reason": "length", "message": { "content": "Half a" } }]
        }))
        .unwrap();
        assert_eq!(cut.stop, Stop::Length);

        assert_eq!(
            openai_reply(&json!({ "choices": [] })),
            Err(ChatModelError::BadAnswer)
        );
        // The other exchange's answer is not this one's.
        assert_eq!(
            openai_reply(&json!({ "content": [], "stop_reason": "end_turn" })),
            Err(ChatModelError::BadAnswer)
        );
    }

    #[test]
    fn a_messages_answer_is_understood() {
        let reply = anthropic_reply(&json!({
            "stop_reason": "tool_use",
            "content": [
                { "type": "thinking", "thinking": "", "signature": "s" },
                { "type": "text", "text": "" },
                { "type": "text", "text": "Let me look." },
                { "type": "tool_use", "id": "t1", "name": "search", "input": { "query": "q" } },
            ],
        }))
        .unwrap();
        assert_eq!(reply.stop, Stop::Tools);
        assert_eq!(reply.text, "Let me look.");
        assert_eq!(reply.calls[0].arguments["query"], "q");
        // Kept for the way back, without the empty text block.
        assert_eq!(reply.native.as_array().unwrap().len(), 3);

        let refused = anthropic_reply(&json!({ "stop_reason": "refusal", "content": [] })).unwrap();
        assert_eq!(refused.stop, Stop::Refused);
        let cut = anthropic_reply(&json!({ "stop_reason": "max_tokens", "content": [] })).unwrap();
        assert_eq!(cut.stop, Stop::Length);
        assert_eq!(
            anthropic_reply(&json!({ "choices": [] })),
            Err(ChatModelError::BadAnswer)
        );
    }

    #[test]
    fn a_refusal_of_the_service_is_told_apart_by_its_status() {
        assert_eq!(refused_by_status(401), ChatModelError::Unauthorized);
        assert_eq!(refused_by_status(403), ChatModelError::Unauthorized);
        assert_eq!(refused_by_status(404), ChatModelError::NotFound);
        assert_eq!(refused_by_status(429), ChatModelError::RateLimited);
        assert_eq!(refused_by_status(400), ChatModelError::Rejected);
        assert_eq!(refused_by_status(529), ChatModelError::Failed);
    }

    #[test]
    fn only_a_services_short_code_reaches_the_log() {
        let body = br#"{"error":{"type":"invalid_request_error",
            "message":"prompt: 'the salary list says ...' is too long"}}"#;
        assert_eq!(error_code(body), "invalid_request_error");
        assert_eq!(error_code(b"<html>the salary list</html>"), "");
        // A code is a word, whatever a service puts there.
        assert_eq!(error_code(br#"{"error":{"code":"a b\nc"}}"#), "abc");
    }

    #[test]
    fn the_key_goes_where_each_exchange_wants_it() {
        let address = |api_style, api_key: Option<&str>| ModelAddress {
            api_style,
            base_url: String::new(),
            model: String::new(),
            api_key: api_key.map(str::to_owned),
            tenant: ORG,
        };
        let open = headers(&address(ApiStyle::Openai, Some("k"))).unwrap();
        assert_eq!(open[AUTHORIZATION], "Bearer k");
        assert!(open[AUTHORIZATION].is_sensitive());
        let claude = headers(&address(ApiStyle::Anthropic, Some("k"))).unwrap();
        assert_eq!(claude["x-api-key"], "k");
        assert_eq!(claude["anthropic-version"], ANTHROPIC_VERSION);
        // No key, no header: a model on the own network wants none.
        let none = headers(&address(ApiStyle::Openai, None)).unwrap();
        assert!(none.get(AUTHORIZATION).is_none());
        assert!(headers(&address(ApiStyle::Openai, Some("a\nb"))).is_err());
    }
}
