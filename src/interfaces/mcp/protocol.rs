//! The Model Context Protocol, as much of it as a server with a few
//! read-only tools speaks: one JSON-RPC message per HTTP POST, answered
//! with one JSON object. Reading and writing messages only.
//!
//! Two generations share the address. *Modern* (`2026-07-28`): every
//! request stands alone and says its version in `_meta` and in headers,
//! which have to agree. *Legacy* (`2025-11-25`, `2025-06-18`): an
//! `initialize` handshake first. A server may keep a session for those; we
//! have nothing to keep, so an older app is served without one, which the
//! older versions allow too.
//!
//! Specification: <https://modelcontextprotocol.io/specification/2026-07-28>.

use std::borrow::Cow;

use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

/// Newest first.
const VERSIONS: [&str; 3] = [MODERN, "2025-11-25", "2025-06-18"];
const MODERN: &str = "2026-07-28";
const NEWEST_LEGACY: &str = VERSIONS[1];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const HEADER_MISMATCH: i32 = -32020;
const UNSUPPORTED_VERSION: i32 = -32022;

/// How long an app may keep the tool list. It changes with a new server
/// version only.
const LIST_TTL_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    Modern,
    Legacy,
}

/// What an app asks.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Discover,
    /// The version to go on with.
    Initialize(&'static str),
    Ping,
    ListTools,
    Tool {
        name: String,
        arguments: Map<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    id: Value,
    era: Era,
    pub call: Call,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request(Request),
    /// Nothing is answered to it, and none means anything to us.
    Notification,
}

/// A JSON-RPC answer and the HTTP status that goes with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: StatusCode,
    pub body: Value,
}

fn error(status: StatusCode, id: Option<&Value>, code: i32, message: impl Into<String>) -> Reply {
    let mut body = json!({
        "jsonrpc": "2.0",
        "error": { "code": code, "message": message.into() },
    });
    if let Some(id) = id {
        body["id"] = id.clone();
    }
    Reply { status, body }
}

/// Read one POST.
pub fn read(headers: &HeaderMap, body: &[u8]) -> Result<Message, Reply> {
    let bad = |id: Option<&Value>, code, message: &str| {
        Err(error(StatusCode::BAD_REQUEST, id, code, message))
    };
    let mut message = match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(message)) => message,
        Ok(Value::Array(_)) => {
            return bad(None, INVALID_REQUEST, "Send one message per request.");
        }
        Ok(_) => return bad(None, INVALID_REQUEST, "Not a JSON-RPC message."),
        Err(_) => return bad(None, PARSE_ERROR, "The body is not JSON."),
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return bad(None, INVALID_REQUEST, "Not a JSON-RPC 2.0 message.");
    }
    let Some(Value::String(method)) = message.remove("method") else {
        // An older app may answer a question; we never ask one.
        return if message.contains_key("result") || message.contains_key("error") {
            Ok(Message::Notification)
        } else {
            bad(None, INVALID_REQUEST, "The message has no method.")
        };
    };
    let id = match message.remove("id") {
        None => return Ok(Message::Notification),
        Some(id) if id.is_string() || id.is_i64() || id.is_u64() => id,
        Some(_) => return bad(None, INVALID_REQUEST, "An id is a string or an integer."),
    };
    let params = match message.remove("params") {
        None => Map::new(),
        Some(Value::Object(params)) => params,
        Some(_) => return bad(Some(&id), INVALID_PARAMS, "params is an object."),
    };

    let era = era(headers, &method, &params, &id)?;
    // To an older app a JSON-RPC error is an ordinary answer.
    let status = |modern| match era {
        Era::Modern => modern,
        Era::Legacy => StatusCode::OK,
    };
    let call = match (method.as_str(), era) {
        ("server/discover", Era::Modern) => Call::Discover,
        ("initialize", Era::Legacy) => Call::Initialize(legacy_version(&params)),
        ("ping", Era::Legacy) => Call::Ping,
        ("tools/list", _) => {
            // There is one page.
            if params.get("cursor").is_some_and(|c| !c.is_null()) {
                return Err(error(
                    status(StatusCode::OK),
                    Some(&id),
                    INVALID_PARAMS,
                    "Unknown cursor.",
                ));
            }
            Call::ListTools
        }
        ("tools/call", _) => tool_call(params).map_err(|message| {
            error(
                status(StatusCode::BAD_REQUEST),
                Some(&id),
                INVALID_PARAMS,
                message,
            )
        })?,
        _ => {
            return Err(error(
                status(StatusCode::NOT_FOUND),
                Some(&id),
                METHOD_NOT_FOUND,
                "This server has no such method.",
            ));
        }
    };
    Ok(Message::Request(Request { id, era, call }))
}

fn tool_call(mut params: Map<String, Value>) -> Result<Call, &'static str> {
    let Some(Value::String(name)) = params.remove("name") else {
        return Err("Name the tool.");
    };
    let arguments = match params.remove("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err("arguments is an object."),
    };
    Ok(Call::Tool { name, arguments })
}

/// Which generation a request belongs to; for a modern one, checked that
/// everything it must say about itself is there and agrees.
fn era(
    headers: &HeaderMap,
    method: &str,
    params: &Map<String, Value>,
    id: &Value,
) -> Result<Era, Reply> {
    let bad = |code, message: &str| Err(error(StatusCode::BAD_REQUEST, Some(id), code, message));
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    // Whoever stands in between and reads the other one of the two would
    // believe something else was asked.
    if ["mcp-protocol-version", "mcp-method", "mcp-name"]
        .iter()
        .any(|name| headers.get_all(*name).iter().count() > 1)
    {
        return bad(
            HEADER_MISMATCH,
            "Header mismatch: an MCP header was sent twice.",
        );
    }
    let unsupported = |requested: &str| {
        let mut reply = error(
            StatusCode::BAD_REQUEST,
            Some(id),
            UNSUPPORTED_VERSION,
            "Unsupported protocol version",
        );
        reply.body["error"]["data"] = json!({ "supported": VERSIONS, "requested": requested });
        Err(reply)
    };

    let meta = params.get("_meta").and_then(Value::as_object);
    let in_body = meta.and_then(|m| m.get(META_VERSION));
    let in_header = header("mcp-protocol-version");
    let Some(in_body) = in_body else {
        return match in_header {
            // Asked for by its own `protocolVersion`, whatever else is said.
            _ if method == "initialize" => Ok(Era::Legacy),
            Some(MODERN) => bad(INVALID_PARAMS, "_meta names no protocol version."),
            _ if method == "server/discover" => {
                bad(INVALID_PARAMS, "_meta names no protocol version.")
            }
            Some(version) if !VERSIONS.contains(&version) => unsupported(version),
            _ => Ok(Era::Legacy),
        };
    };
    let Some(version) = in_body.as_str() else {
        return bad(INVALID_PARAMS, "The protocol version is a string.");
    };
    if in_header != Some(version) {
        return bad(
            HEADER_MISMATCH,
            "Header mismatch: MCP-Protocol-Version is not the version in the body.",
        );
    }
    if version != MODERN {
        return if VERSIONS.contains(&version) {
            // Said the new way, but it is the older one that is meant.
            Ok(Era::Legacy)
        } else {
            unsupported(version)
        };
    }
    if !meta
        .and_then(|m| m.get(META_CAPABILITIES))
        .is_some_and(Value::is_object)
    {
        return bad(INVALID_PARAMS, "_meta names no client capabilities.");
    }
    if header("mcp-method") != Some(method) {
        return bad(
            HEADER_MISMATCH,
            "Header mismatch: Mcp-Method is not the method in the body.",
        );
    }
    if method == "tools/call" {
        let name = header("mcp-name").and_then(plain);
        if name.is_none() || name.as_deref() != params.get("name").and_then(Value::as_str) {
            return bad(
                HEADER_MISMATCH,
                "Header mismatch: Mcp-Name is not the name in the body.",
            );
        }
    }
    Ok(Era::Modern)
}

/// A header value as it was before it was made fit for a header.
fn plain(value: &str) -> Option<Cow<'_, str>> {
    match value
        .strip_prefix("=?base64?")
        .and_then(|v| v.strip_suffix("?="))
    {
        None => Some(Cow::Borrowed(value)),
        Some(encoded) => String::from_utf8(STANDARD.decode(encoded).ok()?)
            .ok()
            .map(Cow::Owned),
    }
}

/// The version to answer an `initialize` with: the one asked for if we
/// speak it, otherwise the newest that has the handshake.
fn legacy_version(params: &Map<String, Value>) -> &'static str {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    VERSIONS
        .into_iter()
        .find(|v| *v != MODERN && Some(*v) == asked)
        .unwrap_or(NEWEST_LEGACY)
}

fn server_info() -> Value {
    json!({
        "name": "oxinimbus",
        "title": "OxiNimbus",
        "version": env!("OXICLOUD_VERSION"),
    })
}

impl Request {
    fn result(&self, mut result: Value) -> Reply {
        if self.era == Era::Modern {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({ META_SERVER: server_info() });
        }
        Reply {
            status: StatusCode::OK,
            body: json!({ "jsonrpc": "2.0", "id": self.id, "result": result }),
        }
    }

    pub fn discovered(&self, instructions: &str) -> Reply {
        self.result(json!({
            "supportedVersions": VERSIONS,
            "capabilities": { "tools": {} },
            "instructions": instructions,
            "ttlMs": LIST_TTL_MS,
            "cacheScope": "public",
        }))
    }

    pub fn initialized(&self, version: &str, instructions: &str) -> Reply {
        self.result(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": server_info(),
            "instructions": instructions,
        }))
    }

    pub fn pong(&self) -> Reply {
        self.result(json!({}))
    }

    pub fn tools(&self, tools: &Value) -> Reply {
        let mut result = json!({ "tools": tools });
        if self.era == Era::Modern {
            result["ttlMs"] = json!(LIST_TTL_MS);
            result["cacheScope"] = json!("public");
        }
        self.result(result)
    }

    /// What a tool found. As an object for programs, and the same as text
    /// for apps that show a model nothing else.
    pub fn found(&self, answer: &Value) -> Reply {
        self.result(json!({
            "content": [{ "type": "text", "text": answer.to_string() }],
            "structuredContent": answer,
            "isError": false,
        }))
    }

    /// Why a tool found nothing, in words the assistant can act on.
    pub fn failed(&self, why: &str) -> Reply {
        self.result(json!({
            "content": [{ "type": "text", "text": why }],
            "isError": true,
        }))
    }

    pub fn unknown_tool(&self) -> Reply {
        error(
            StatusCode::OK,
            Some(&self.id),
            INVALID_PARAMS,
            "This server has no such tool.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    axum::http::HeaderName::from_static(name),
                    value.parse().unwrap(),
                )
            })
            .collect()
    }

    fn modern_headers(method: &str, name: Option<&str>) -> HeaderMap {
        let mut h = headers(&[("mcp-protocol-version", MODERN), ("mcp-method", method)]);
        if let Some(name) = name {
            h.insert("mcp-name", name.parse().unwrap());
        }
        h
    }

    fn modern(method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({ META_VERSION: MODERN, META_CAPABILITIES: {} });
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    fn parse(headers: &HeaderMap, body: &Value) -> Result<Message, Reply> {
        read(headers, body.to_string().as_bytes())
    }

    fn request(headers: &HeaderMap, body: &Value) -> Request {
        match parse(headers, body) {
            Ok(Message::Request(request)) => request,
            other => panic!("not a request: {other:?}"),
        }
    }

    fn refused(headers: &HeaderMap, body: &Value) -> (u16, i64) {
        let reply = parse(headers, body).expect_err("should be refused");
        (
            reply.status.as_u16(),
            reply.body["error"]["code"].as_i64().unwrap(),
        )
    }

    #[test]
    fn a_modern_request_stands_alone() {
        let found = request(
            &modern_headers("server/discover", None),
            &modern("server/discover", json!({})),
        );
        assert_eq!(found.call, Call::Discover);
        let body = found.discovered("Hello.").body;
        assert_eq!(body["id"], 7);
        assert_eq!(body["result"]["resultType"], "complete");
        assert_eq!(body["result"]["supportedVersions"][0], MODERN);
        assert_eq!(body["result"]["cacheScope"], "public");
        assert_eq!(body["result"]["_meta"][META_SERVER]["title"], "OxiNimbus");

        let call = request(
            &modern_headers("tools/call", Some("search")),
            &modern(
                "tools/call",
                json!({ "name": "search", "arguments": { "query": "x" } }),
            ),
        );
        assert!(matches!(&call.call, Call::Tool { name, arguments }
                if name == "search" && arguments["query"] == "x"));
        // `arguments` is optional, and a name may come encoded.
        let call = request(
            &modern_headers("tools/call", Some("=?base64?c2VhcmNo?=")),
            &modern("tools/call", json!({ "name": "search" })),
        );
        assert!(matches!(&call.call, Call::Tool { arguments, .. } if arguments.is_empty()));
    }

    #[test]
    fn headers_and_body_of_a_modern_request_must_agree() {
        let list = modern("tools/list", json!({}));
        let mismatch = (400, i64::from(HEADER_MISMATCH));
        assert_eq!(refused(&HeaderMap::new(), &list), mismatch);
        assert_eq!(
            refused(&headers(&[("mcp-protocol-version", MODERN)]), &list),
            mismatch
        );
        assert_eq!(
            refused(&modern_headers("tools/call", None), &list),
            mismatch
        );
        let mut older = modern_headers("tools/list", None);
        older.insert("mcp-protocol-version", "2025-11-25".parse().unwrap());
        assert_eq!(refused(&older, &list), mismatch);

        // Twice, whatever it says: a proxy in front might go by the other.
        for name in ["mcp-protocol-version", "mcp-method", "mcp-name"] {
            let mut twice = modern_headers("tools/list", Some("x"));
            let same = twice[name].clone();
            twice.append(name, same);
            assert_eq!(refused(&twice, &list), mismatch, "{name}");
        }

        let call = modern("tools/call", json!({ "name": "fetch", "arguments": {} }));
        for name in [None, Some("search"), Some("=?base64?!?=")] {
            assert_eq!(
                refused(&modern_headers("tools/call", name), &call),
                mismatch
            );
        }
    }

    #[test]
    fn a_modern_request_says_version_and_capabilities() {
        let mut body = modern("tools/list", json!({}));
        body["params"]["_meta"] = json!({ META_VERSION: MODERN });
        let h = modern_headers("tools/list", None);
        assert_eq!(refused(&h, &body), (400, -32602));
        body["params"] = json!({});
        assert_eq!(refused(&h, &body), (400, -32602));
        body["method"] = json!("server/discover");
        assert_eq!(refused(&HeaderMap::new(), &body), (400, -32602));

        let mut body = modern("tools/list", json!({}));
        body["params"]["_meta"][META_VERSION] = json!("1900-01-01");
        let mut h = h.clone();
        h.insert("mcp-protocol-version", "1900-01-01".parse().unwrap());
        let reply = parse(&h, &body).unwrap_err();
        assert_eq!(reply.status, 400);
        assert_eq!(reply.body["error"]["code"], UNSUPPORTED_VERSION);
        assert_eq!(reply.body["error"]["data"]["requested"], "1900-01-01");
        assert_eq!(reply.body["error"]["data"]["supported"], json!(VERSIONS));
    }

    #[test]
    fn a_modern_app_finds_no_handshake() {
        for method in ["initialize", "ping", "resources/list", "tools/lists"] {
            assert_eq!(
                refused(&modern_headers(method, None), &modern(method, json!({}))),
                (404, -32601),
                "{method}"
            );
        }
    }

    #[test]
    fn an_older_app_shakes_hands_and_goes_on_without_a_session() {
        let hello = |version: &str| {
            json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize",
                    "params": { "protocolVersion": version, "capabilities": {},
                                "clientInfo": { "name": "x", "version": "1" } } })
        };
        for (asked, answered) in [
            ("2025-06-18", "2025-06-18"),
            ("2025-11-25", "2025-11-25"),
            ("2024-11-05", "2025-11-25"),
            // Never the version that has no handshake.
            (MODERN, "2025-11-25"),
        ] {
            let found = request(&HeaderMap::new(), &hello(asked));
            assert_eq!(found.call, Call::Initialize(answered), "{asked}");
            let body = found.initialized(answered, "Hello.").body;
            assert_eq!(body["id"], "a");
            assert_eq!(body["result"]["protocolVersion"], answered);
            assert!(body["result"].get("resultType").is_none());
        }

        let h = headers(&[("mcp-protocol-version", "2025-06-18")]);
        let plain = |method| json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        for h in [&h, &HeaderMap::new()] {
            assert_eq!(request(h, &plain("ping")).call, Call::Ping);
            let list = request(h, &plain("tools/list"));
            assert_eq!(list.call, Call::ListTools);
            assert!(list.tools(&json!([])).body["result"].get("ttlMs").is_none());
            // An error is an answer: HTTP says it went well.
            assert_eq!(refused(h, &plain("resources/list")), (200, -32601));
        }
        let h = headers(&[("mcp-protocol-version", "2023-01-01")]);
        assert_eq!(refused(&h, &plain("tools/list")), (400, -32022));
    }

    #[test]
    fn what_needs_no_answer_gets_none() {
        for body in [
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": {} }),
        ] {
            assert_eq!(parse(&HeaderMap::new(), &body), Ok(Message::Notification));
        }
    }

    #[test]
    fn what_is_no_message_is_refused_without_an_id() {
        for (body, code) in [
            ("{", PARSE_ERROR),
            ("[]", INVALID_REQUEST),
            ("7", INVALID_REQUEST),
            (r#"{"id":1,"method":"ping"}"#, INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":1}"#, INVALID_REQUEST),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
                INVALID_REQUEST,
            ),
            (
                r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
                INVALID_REQUEST,
            ),
        ] {
            let reply = read(&HeaderMap::new(), body.as_bytes()).unwrap_err();
            assert_eq!(reply.status, 400, "{body}");
            assert_eq!(reply.body["error"]["code"], code, "{body}");
            assert!(reply.body.get("id").is_none(), "{body}");
        }
    }

    #[test]
    fn an_answer_is_there_twice() {
        let call = request(
            &HeaderMap::new(),
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": { "name": "search", "arguments": null } }),
        );
        let answer = json!({ "results": [] });
        let body = call.found(&answer).body;
        assert_eq!(body["result"]["structuredContent"], answer);
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), answer);
        assert_eq!(call.failed("No.").body["result"]["isError"], true);
        assert_eq!(call.unknown_tool().status, 200);
    }
}
