use anulus_core::{
    bus::{Credentials, invoke, schema},
    guardrails::Tool,
};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, Read, Write},
};

const MAX_LINE: u64 = 1024 * 1024;
const VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

pub fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut input)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MCP input frame too large",
            ));
        }
        let response = match serde_json::from_slice::<Value>(&line) {
            Ok(request) => handle(&request),
            Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn handle(request: &Value) -> Option<Value> {
    let id = request.get("id");
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0"
        || method.is_none()
        || id.is_some_and(|id| !(id.is_string() || id.is_i64() || id.is_u64() || id.is_null()))
    {
        return Some(error(Value::Null, -32600, "Invalid Request"));
    }
    let id = id?.clone();
    let params = &request["params"];
    let result = match method.expect("validated method") {
        "initialize" => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return Some(error(id, -32602, "Missing protocolVersion"));
            };
            let negotiated = if VERSIONS.contains(&version) {
                version
            } else {
                VERSIONS[VERSIONS.len() - 1]
            };
            let mut result = json!({
                "protocolVersion":negotiated, "capabilities":{"tools":{}},
                "serverInfo":{"name":"anulus","version":env!("CARGO_PKG_VERSION")}
            });
            if bus_address().is_some() {
                let read = |key| env::var(key).unwrap_or_default();
                result["instructions"] = json!(schema::session_instructions(
                    &schema::SessionInstructionContext {
                        role: read("ANULUS_ROLE").parse().ok(),
                        workspace: read("ANULUS_WORKSPACE"),
                        skill_path: read("ANULUS_SKILL_PATH"),
                        job_id: read("ANULUS_JOB_ID"),
                        brief_path: read("ANULUS_BRIEF_PATH"),
                        report_path: read("ANULUS_REPORT_PATH"),
                        verify_report_path: read("ANULUS_VERIFY_REPORT_PATH"),
                        handoff_path: read("ANULUS_HANDOFF_PATH"),
                        access_mode: read("ANULUS_ACCESS_MODE"),
                    }
                ));
            }
            result
        }
        "ping" => json!({}),
        "tools/list" => {
            if bus_address().is_some() {
                json!({"tools":schema::tools()})
            } else {
                json!({"tools":[]})
            }
        }
        "tools/call" => {
            let Ok(tool) = serde_json::from_value::<Tool>(params["name"].clone()) else {
                return Some(error(id, -32602, "Unknown Anulus tool"));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let address = bus_address().unwrap_or_default();
            let result = invoke(&address, Credentials::from_env(), tool, arguments)
                .unwrap_or_else(|_| json!({"ok":false,"error_code":"ERR_BUS_UNAVAILABLE","message":"Anulus local bus is unavailable"}));
            json!({
                "content":[{"type":"text","text":result.to_string()}],
                "isError":result["ok"] != true
            })
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn bus_address() -> Option<String> {
    env::var("ANULUS_BUS_ADDR")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
