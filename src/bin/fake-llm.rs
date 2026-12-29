//! A stand-in for a language model server, for the test suites.
//!
//! The built-in AI assistant (`docs/architecture/ai-assistant.md`) talks
//! to whatever model an organization's administrator names. The tests
//! must show what no real model can show reliably: exactly what was SENT
//! to it (a protected file's text must never be), and that the assistant
//! runs the tools the model asks for as the person who asked.
//!
//! It speaks both exchanges the server knows:
//! * `POST /v1/chat/completions` (chat completions);
//! * `POST /v1/messages` (the Messages exchange).
//!
//! It is scripted by the person's last message, so that a test decides
//! what the "model" does:
//! * `search: <words>`  → asks for the `search` tool;
//! * `fetch: <id>`      → asks for the `fetch` tool;
//! * `list`             → asks for the `list_folder` tool;
//! * `loop`             → asks for `list_folder` again and again, until
//!   the instructions say it is the last step; then it answers `LAST`;
//! * `stubborn`         → asks for `list_folder` whatever it is told;
//! * anything else      → answers `ECHO: <the message>`.
//!
//! Once the conversation ends with what a tool gave, it answers
//! `RESULT: <that>`, so the test reads the tool's output in the answer.
//! A model named `refuse` gets the Messages `refusal` stop. With
//! `FAKE_LLM_KEY` set, the Messages exchange wants exactly that key (401
//! otherwise); chat completions also takes no key at all.
//!
//! Each request appends one line to the log file: the path, the key that
//! came with it and the whole body.
//!
//! Usage: `FAKE_LLM_PORT=19997 FAKE_LLM_LOG=/tmp/llm.log fake-llm`

use std::io::Write;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use serde_json::{Value, json};

struct Fake {
    log: String,
    key: Option<String>,
}

enum Step {
    Say(String),
    Call(&'static str, Value),
}

/// What the script says to do after `last_user`, or with `tool_output`.
fn step(system: &str, last_user: &str, tool_output: Option<&str>) -> Step {
    let said = last_user.trim();
    if said == "stubborn" {
        return Step::Call("list_folder", json!({}));
    }
    if said == "loop" {
        if system.contains("last step") {
            return Step::Say("LAST".into());
        }
        return Step::Call("list_folder", json!({}));
    }
    if let Some(output) = tool_output {
        return Step::Say(format!("RESULT: {output}"));
    }
    if let Some(words) = said.strip_prefix("search:") {
        Step::Call("search", json!({ "query": words.trim() }))
    } else if let Some(id) = said.strip_prefix("fetch:") {
        Step::Call("fetch", json!({ "id": id.trim() }))
    } else if said == "list" {
        Step::Call("list_folder", json!({}))
    } else {
        Step::Say(format!("ECHO: {said}"))
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn note(fake: &Fake, path: &str, key: &str, body: &Value) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&fake.log)
    {
        let _ = writeln!(f, "{path} key={key} {body}");
    }
}

fn wrong_key(fake: &Fake, key: &str) -> bool {
    fake.key.as_deref().is_some_and(|wanted| wanted != key)
}

async fn chat_completions(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    note(&fake, "/v1/chat/completions", key, &body);
    // A model on the own network usually wants no key: none is fine here,
    // a wrong one is not.
    if !key.is_empty() && wrong_key(&fake, key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "bad key", "code": "invalid_api_key"}})),
        );
    }
    let empty = Vec::new();
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let tool_output = messages
        .last()
        .filter(|m| m["role"] == "tool")
        .map(|m| text_of(&m["content"]));
    let system = messages
        .iter()
        .find(|m| m["role"] == "system")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let (message, finish) = match step(&system, &last_user, tool_output.as_deref()) {
        Step::Say(text) => (json!({"role": "assistant", "content": text}), "stop"),
        Step::Call(name, arguments) => (
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": format!("call_{}", messages.len()),
                    "type": "function",
                    "function": {"name": name, "arguments": arguments.to_string()},
                }],
            }),
            "tool_calls",
        ),
    };
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-fake",
            "object": "chat.completion",
            "model": body["model"],
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        })),
    )
}

async fn messages(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    note(&fake, "/v1/messages", key, &body);
    if wrong_key(&fake, key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                json!({"type": "error", "error": {"type": "authentication_error", "message": "bad key"}}),
            ),
        );
    }
    if headers.get("anthropic-version").is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({"type": "error", "error": {"type": "invalid_request_error", "message": "anthropic-version is missing"}}),
            ),
        );
    }
    if body["model"] == "refuse" {
        return (
            StatusCode::OK,
            Json(json!({
                "id": "msg_fake", "type": "message", "role": "assistant", "model": "refuse",
                "content": [], "stop_reason": "refusal",
            })),
        );
    }
    let empty = Vec::new();
    let turns = body
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    // A person's turn is plain text, or text blocks; a turn of tool
    // results is `user` too, and is told apart by its blocks.
    let results_of = |m: &Value| -> Option<String> {
        let blocks = m["content"].as_array()?;
        let outputs: Vec<String> = blocks
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| text_of(&b["content"]))
            .collect();
        (!outputs.is_empty()).then(|| outputs.join("\n"))
    };
    let last_user = turns
        .iter()
        .rev()
        .find(|m| m["role"] == "user" && results_of(m).is_none())
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let tool_output = turns.last().and_then(results_of);
    let system = text_of(&body["system"]);
    let (content, stop) = match step(&system, &last_user, tool_output.as_deref()) {
        Step::Say(text) => (json!([{"type": "text", "text": text}]), "end_turn"),
        Step::Call(name, input) => (
            json!([
                {"type": "thinking", "thinking": "", "signature": "fake-signature"},
                {"type": "tool_use", "id": format!("toolu_{}", turns.len()), "name": name, "input": input},
            ]),
            "tool_use",
        ),
    };
    (
        StatusCode::OK,
        Json(json!({
            "id": "msg_fake", "type": "message", "role": "assistant",
            "model": body["model"], "content": content, "stop_reason": stop,
        })),
    )
}

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("FAKE_LLM_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(19997);
    let fake = Arc::new(Fake {
        log: std::env::var("FAKE_LLM_LOG").unwrap_or_else(|_| "fake-llm.log".into()),
        key: std::env::var("FAKE_LLM_KEY").ok().filter(|k| !k.is_empty()),
    });
    let app = Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/messages", post(messages))
        .with_state(fake);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap_or_else(|e| panic!("fake-llm: cannot listen on 127.0.0.1:{port}: {e}"));
    axum::serve(listener, app).await.expect("fake-llm: server");
}
