use crate::{Adapter, ErrorCode, RuntimeError, RuntimeResult, Transport};
use serde_json::{Value, json};

pub(crate) const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Lines {
    partial: Vec<u8>,
    discarding: bool,
}

impl Lines {
    pub fn push(&mut self, bytes: &[u8], mut line: impl FnMut(RuntimeResult<&[u8]>)) {
        for chunk in bytes.split_inclusive(|byte| *byte == b'\n') {
            let complete = chunk.last() == Some(&b'\n');
            let chunk = if complete {
                &chunk[..chunk.len() - 1]
            } else {
                chunk
            };
            if !self.discarding {
                if chunk.len() > MAX_FRAME.saturating_sub(self.partial.len()) {
                    self.partial.clear();
                    self.discarding = true;
                    line(Err(invalid()));
                } else {
                    self.partial.extend_from_slice(chunk);
                }
            }
            if complete {
                if !self.discarding && !self.partial.iter().all(u8::is_ascii_whitespace) {
                    line(Ok(&self.partial));
                }
                self.partial.clear();
                self.discarding = false;
            }
        }
    }

    pub fn truncated(&self) -> bool {
        !self.partial.is_empty()
    }
}

pub(crate) enum Message {
    Response {
        id: Option<u64>,
        result: Result<Value, RemoteError>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

pub(crate) struct RemoteError {
    pub code: i64,
    detail: Option<String>,
}

impl RemoteError {
    pub fn at(self, kind: ErrorCode, stage: &'static str) -> RuntimeError {
        RuntimeError::protocol(kind, stage, Some(self.code))
            .with_detail(self.detail.as_deref().unwrap_or_default())
    }
}

pub(crate) fn error_text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        text.chars()
            .any(|ch| !ch.is_whitespace() && !ch.is_control())
    })
}

pub(crate) fn invalid() -> RuntimeError {
    RuntimeError::new(ErrorCode::InvalidFrame, "frame")
}

pub(crate) fn parse(adapter: Adapter, line: &[u8]) -> RuntimeResult<Message> {
    let Value::Object(mut frame) = serde_json::from_slice(line).map_err(|_| invalid())? else {
        return Err(invalid());
    };
    match (adapter, frame.get("jsonrpc")) {
        (Adapter::Acp, Some(version)) if version == "2.0" => {}
        (Adapter::Codex, None) => {}
        (Adapter::Codex, Some(version)) if version == "2.0" => {}
        _ => return Err(invalid()),
    }
    let id = frame.remove("id");
    let result = frame.remove("result");
    let error = frame.remove("error");
    if let Some(method) = frame.remove("method") {
        let method = method
            .as_str()
            .filter(|method| !method.is_empty())
            .ok_or_else(invalid)?;
        if result.is_some() || error.is_some() {
            return Err(invalid());
        }
        let params = frame.remove("params").unwrap_or(Value::Null);
        if !params.is_null() && !params.is_object() && !params.is_array() {
            return Err(invalid());
        }
        return match id {
            None => Ok(Message::Notification {
                method: method.into(),
                params,
            }),
            Some(id) if valid_id(&id) => Ok(Message::Request {
                id,
                method: method.into(),
                params,
            }),
            _ => Err(invalid()),
        };
    }
    let id = id
        .filter(|id| id.is_null() || valid_id(id))
        .ok_or_else(invalid)?;
    let result = match (result, error) {
        (Some(result), None) if !id.is_null() => Ok(result),
        (None, Some(error)) => Err(RemoteError {
            code: error["code"].as_i64().ok_or_else(invalid)?,
            detail: error_text(&error["message"])
                .or_else(|| error_text(&error["data"]["message"]))
                .or_else(|| error_text(&error["data"]))
                .map(str::to_owned),
        }),
        _ => return Err(invalid()),
    };
    Ok(Message::Response {
        id: id.as_u64(),
        result,
    })
}

fn valid_id(value: &Value) -> bool {
    value.is_string() || value.is_i64() || value.is_u64()
}

pub(crate) fn send(
    adapter: Adapter,
    transport: &mut dyn Transport,
    mut value: Value,
) -> RuntimeResult<()> {
    if adapter == Adapter::Acp {
        value["jsonrpc"] = json!("2.0");
    }
    let mut frame = serde_json::to_vec(&value).map_err(|_| invalid())?;
    if frame.len() > MAX_FRAME {
        return Err(RuntimeError::new(ErrorCode::InvalidInput, "frame_size"));
    }
    frame.push(b'\n');
    transport.send(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_limit_is_sixteen_mib() {
        assert_eq!(MAX_FRAME, 16 * 1024 * 1024);
    }
}
