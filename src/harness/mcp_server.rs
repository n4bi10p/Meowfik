use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL_VERSION: &str = "2025-06-18";
const MAX_LINE_BYTES: usize = 65_536;
const MAX_RESULT_BYTES: usize = 65_536;

fn tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "meowfik_threads",
                "description": "List gateway threads and latest run state (read-only).",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            },
            {
                "name": "meowfik_thread_events",
                "description": "Read up to 128 durable events from a thread starting after a sequence number (read-only).",
                "inputSchema": {
                    "type": "object",
                    "required": ["thread"],
                    "additionalProperties": false,
                    "properties": {
                        "thread": { "type": "string" },
                        "after": { "type": "integer", "minimum": 0 }
                    }
                }
            },
            {
                "name": "meowfik_goals",
                "description": "List goals and checkpoint state for a thread (read-only).",
                "inputSchema": {
                    "type": "object",
                    "required": ["thread"],
                    "additionalProperties": false,
                    "properties": {
                        "thread": { "type": "string" },
                        "before": { "type": "integer", "minimum": 1 }
                    }
                }
            },
            {
                "name": "meowfik_sensors",
                "description": "List configured gateway sensor metadata without host paths (read-only).",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            }
        ]
    })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn rpc_err(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": clean(message) }],
        "isError": true
    })
}

fn tool_json(value: &Value) -> Result<Value> {
    let text = serde_json::to_string(value)?;
    ensure!(
        text.len() <= MAX_RESULT_BYTES,
        "MCP result exceeds 64 KiB; request a narrower page using the tool's cursor"
    );
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    }))
}

fn resolve_get_path(name: &str, arguments: &Value) -> Result<String> {
    let obj = arguments
        .as_object()
        .context("tool arguments must be a JSON object")?;
    match name {
        "meowfik_threads" => {
            ensure!(obj.is_empty(), "meowfik_threads takes no arguments");
            Ok("threads".into())
        }
        "meowfik_sensors" => {
            ensure!(obj.is_empty(), "meowfik_sensors takes no arguments");
            Ok("sensors".into())
        }
        "meowfik_thread_events" => {
            ensure!(
                obj.keys().all(|k| matches!(k.as_str(), "thread" | "after")),
                "unexpected argument for meowfik_thread_events"
            );
            let thread = obj
                .get("thread")
                .and_then(Value::as_str)
                .context("thread is required")?;
            ensure!(valid(thread), "invalid thread");
            let after = match obj.get("after") {
                None => 0,
                Some(v) => v.as_u64().context("after must be a non-negative integer")?,
            };
            Ok(format!("threads/{thread}/events?after={after}"))
        }
        "meowfik_goals" => {
            ensure!(
                obj.keys()
                    .all(|k| matches!(k.as_str(), "thread" | "before")),
                "unexpected argument for meowfik_goals"
            );
            let thread = obj
                .get("thread")
                .and_then(Value::as_str)
                .context("thread is required")?;
            ensure!(valid(thread), "invalid thread");
            match obj.get("before") {
                None => Ok(format!("threads/{thread}/goals")),
                Some(v) => {
                    let before = v.as_u64().context("before must be a positive integer")?;
                    ensure!(before > 0, "before must be a positive integer");
                    Ok(format!("threads/{thread}/goals?before={before}"))
                }
            }
        }
        _ => bail!("tool is not exposed by the read-only Meowfik MCP server"),
    }
}

#[derive(Default)]
struct Session {
    negotiated: bool,
    ready: bool,
}

async fn handle_request(
    client: &client::Client,
    session: &mut Session,
    req: &Value,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str);
    if !req.is_object()
        || req["jsonrpc"] != "2.0"
        || method.is_none()
        || id
            .as_ref()
            .is_some_and(|id| !(id.is_string() || id.is_i64() || id.is_u64()))
    {
        return Some(rpc_err(Value::Null, -32600, "invalid MCP JSON-RPC request"));
    }
    let method = method?;
    if id.is_none() {
        if method == "notifications/initialized" && session.negotiated {
            session.ready = true;
        }
        return None;
    }
    let id = id?;
    if req.get("params").is_some_and(|params| !params.is_object()) {
        return Some(rpc_err(id, -32602, "params must be an object"));
    }
    if method != "initialize" && method != "ping" && !session.ready {
        return Some(rpc_err(
            id,
            -32002,
            "initialize the MCP session before calling tools",
        ));
    }
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    let response = match method {
        "initialize" => {
            if session.negotiated {
                return Some(rpc_err(id, -32600, "MCP session is already initialized"));
            }
            if !params.get("protocolVersion").is_some_and(Value::is_string) {
                return Some(rpc_err(id, -32602, "protocolVersion is required"));
            }
            session.negotiated = true;
            rpc_ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "meowfik",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, tool_definitions()),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_err(id, -32602, "missing tool name"));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let path = match resolve_get_path(name, &args) {
                Ok(path) => path,
                Err(error) => return Some(rpc_ok(id, tool_error(&error.to_string()))),
            };
            match client.request(&path, None).await {
                Ok(value) => match tool_json(&value) {
                    Ok(result) => rpc_ok(id, result),
                    Err(error) => rpc_ok(id, tool_error(&error.to_string())),
                },
                Err(error) => rpc_ok(id, tool_error(&error.to_string())),
            }
        }
        _ => rpc_err(id, -32601, "method not found"),
    };
    Some(response)
}

pub async fn serve_stdio(client: client::Client) -> Result<()> {
    let mut session = Session::default();
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut read = 0usize;
        let mut eof = false;
        loop {
            let chunk = reader.fill_buf().await?;
            if chunk.is_empty() {
                eof = true;
                break;
            }
            if let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
                read += pos + 1;
                ensure!(read <= MAX_LINE_BYTES, "MCP request exceeds 64 KiB");
                buf.extend_from_slice(&chunk[..pos + 1]);
                reader.consume(pos + 1);
                break;
            }
            let len = chunk.len();
            read += len;
            ensure!(read <= MAX_LINE_BYTES, "MCP request exceeds 64 KiB");
            buf.extend_from_slice(chunk);
            reader.consume(len);
        }
        if eof && buf.is_empty() {
            return Ok(());
        }
        let line = std::str::from_utf8(&buf).context("MCP request must be UTF-8")?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_request(&client, &mut session, &req).await,
            Err(_) => Some(rpc_err(Value::Null, -32700, "parse error")),
        };
        if let Some(response) = reply {
            let mut encoded = serde_json::to_vec(&response)?;
            encoded.push(b'\n');
            stdout.write_all(&encoded).await?;
            stdout.flush().await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_tool_results_return_an_error_instead_of_partial_json() {
        let value = json!({"events": "x".repeat(MAX_RESULT_BYTES)});
        assert!(tool_json(&value).is_err());
        let value = json!({"events":[{"text":"complete ✓"}]});
        let result = tool_json(&value).unwrap();
        let decoded: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(decoded, value);
    }

    #[test]
    fn tool_catalog_is_strictly_read_only_and_rejects_privileged_calls() {
        let catalog = tool_definitions();
        let names: Vec<&str> = catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "meowfik_threads",
                "meowfik_thread_events",
                "meowfik_goals",
                "meowfik_sensors"
            ]
        );
        assert_eq!(
            resolve_get_path("meowfik_threads", &json!({})).unwrap(),
            "threads"
        );
        assert_eq!(
            resolve_get_path(
                "meowfik_thread_events",
                &json!({"thread": "main", "after": 3})
            )
            .unwrap(),
            "threads/main/events?after=3"
        );
        assert!(resolve_get_path("meowfik_thread_events", &json!({"thread": "../bad"})).is_err());
        assert!(resolve_get_path("meowfik_threads", &json!({"extra": true})).is_err());
        assert!(resolve_get_path("approve", &json!({})).is_err());
        assert!(resolve_get_path("shell", &json!({"cmd": "id"})).is_err());
        assert!(resolve_get_path("meowfik_sensor_read", &json!({"name": "cpu"})).is_err());
    }
}
