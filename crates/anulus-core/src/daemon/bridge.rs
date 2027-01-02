//! Stdio-to-Unix-socket bridge used by SSH peers to reach the local shared host daemon.

use super::{client::ensure_running_endpoint, connect_socket, protocol::MAX_RPC_FRAME_BYTES};
use crate::{
    Config,
    orchestrator::{HostError, HostOptions},
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    path::PathBuf,
    thread,
};

/// Options for running `anulus daemon bridge`.
pub struct BridgeOptions {
    pub config_path: PathBuf,
    pub home_dir: PathBuf,
    pub data_dir: PathBuf,
    pub host_id: String,
    pub mcp_program: PathBuf,
    pub skills_root: PathBuf,
    pub path_env: Option<OsString>,
}

fn rewrite_bridge_frame(line: &[u8], token: &str) -> Result<Vec<u8>, HostError> {
    if line.len() as u64 > MAX_RPC_FRAME_BYTES || !line.ends_with(b"\n") {
        return Err(HostError::invalid("invalid bridge frame"));
    }
    let mut envelope: Value = serde_json::from_slice(line)
        .map_err(|_| HostError::invalid("bridge frame is not valid JSON"))?;
    let Some(obj) = envelope.as_object_mut() else {
        return Err(HostError::invalid("bridge frame must be a JSON object"));
    };
    if !obj.contains_key("request") {
        return Err(HostError::invalid("bridge frame missing request field"));
    }
    obj.insert("token".to_owned(), json!(token));
    let mut rewritten = serde_json::to_vec(&envelope).map_err(HostError::operation)?;
    rewritten.push(b'\n');
    if rewritten.len() as u64 > MAX_RPC_FRAME_BYTES {
        return Err(HostError::invalid(
            "rewritten bridge frame exceeds size limit",
        ));
    }
    Ok(rewritten)
}

/// Connect to (or spawn) the local shared host daemon, rewrite each client frame's
/// `AuthEnvelope.token` with the real local daemon token, and relay framed JSON bidirectionally.
pub fn bridge_stdio(
    options: BridgeOptions,
    input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
) -> Result<(), HostError> {
    let config = Config::load(&options.config_path, &options.home_dir)
        .map_err(|error| HostError::invalid(format!("config load failed: {error}")))?;
    let mut host_options =
        HostOptions::new(options.host_id, options.mcp_program, options.skills_root)
            .with_data_dir(options.data_dir);
    if let Some(path_env) = options.path_env {
        host_options = host_options.with_path_env(path_env);
    }
    let endpoint = ensure_running_endpoint(
        &options.config_path,
        &options.home_dir,
        &config,
        &host_options,
    )?;

    let mut reader = BufReader::new(input);
    let mut first_line = Vec::new();
    let bytes_read = (&mut reader)
        .take(MAX_RPC_FRAME_BYTES + 1)
        .read_until(b'\n', &mut first_line)
        .map_err(HostError::operation)?;
    if bytes_read == 0 {
        return Ok(());
    }
    let rewritten = rewrite_bridge_frame(&first_line, &endpoint.token)?;

    let mut to_daemon = connect_socket(&endpoint.socket_path).map_err(HostError::operation)?;
    let mut from_daemon = to_daemon.try_clone().map_err(HostError::operation)?;
    to_daemon
        .write_all(&rewritten)
        .and_then(|()| to_daemon.flush())
        .map_err(HostError::operation)?;

    // Relay remaining client -> daemon frames, rewriting each AuthEnvelope token for persistent
    // multi-frame RPC reuse; half-close on EOF so one-shot and persistent RPCs both finish cleanly.
    let daemon_token = endpoint.token;
    let _writer_thread = thread::Builder::new()
        .name("anulus-bridge-in".into())
        .spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take(MAX_RPC_FRAME_BYTES + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match rewrite_bridge_frame(&line, &daemon_token) {
                        Ok(frame) => {
                            if to_daemon.write_all(&frame).is_err() || to_daemon.flush().is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            let _ = to_daemon.shutdown(Shutdown::Both);
                            return;
                        }
                    },
                }
            }
            let _ = to_daemon.shutdown(Shutdown::Write);
        })
        .map_err(HostError::operation)?;

    // Relay daemon -> client bytes until EOF, flushing each chunk immediately for 0Hz streams.
    let mut buf = [0u8; 8192];
    loop {
        match from_daemon.read(&mut buf) {
            Ok(0) => break,
            Ok(count) => {
                if let Err(error) = output
                    .write_all(&buf[..count])
                    .and_then(|()| output.flush())
                {
                    if error.kind() == io::ErrorKind::BrokenPipe {
                        break;
                    }
                    return Err(HostError::operation(error));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(HostError::operation(error)),
        }
    }
    let _ = output.flush();
    Ok(())
}
