use crate::{Result, bus::write_json};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, BufRead, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const ROWS: u16 = 36;
const COLS: u16 = 120;
const POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Control {
    Write { text: String },
    Paste { text: String, bracketed: bool },
    Snapshot { name: String },
    Stop,
}

struct Capture {
    parser: vt100::Parser,
    events: File,
    start: Instant,
    output_bytes: u64,
    last_output_ms: Option<u128>,
}

impl Capture {
    fn record(&mut self, mut event: Value) -> io::Result<()> {
        event["elapsed_ms"] = json!(self.start.elapsed().as_millis());
        write_json(&mut self.events, &event)
    }

    fn snapshot(&mut self, name: &str) -> io::Result<()> {
        let screen = self.parser.screen();
        self.record(json!({
            "event": "screen",
            "name": name,
            "contents": screen.contents(),
            "cursor": screen.cursor_position(),
            "bracketed_paste": screen.bracketed_paste(),
            "output_bytes": self.output_bytes,
            "last_output_ms": self.last_output_ms,
        }))
    }
}

pub fn run(prefix: &Path, program: &OsStr, args: &[std::ffi::OsString]) -> Result<i32> {
    let raw = open_capture(prefix, ".raw")?;
    let events = open_capture(prefix, ".jsonl")?;
    let state = Arc::new(Mutex::new(Capture {
        parser: vt100::Parser::new(ROWS, COLS, 0),
        events,
        start: Instant::now(),
        output_bytes: 0,
        last_output_ms: None,
    }));
    let pty = native_pty_system().openpty(PtySize {
        rows: ROWS,
        cols: COLS,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut command = CommandBuilder::new(program);
    command.args(args);
    command.cwd(std::env::current_dir()?);
    command.env("TERM", "xterm-256color");
    let reader = pty.master.try_clone_reader()?;
    let mut writer = pty.master.take_writer()?;
    let mut child = pty.slave.spawn_command(command)?;
    drop(pty.slave);

    state
        .lock()
        .unwrap()
        .record(json!({"event": "spawn", "rows": ROWS, "cols": COLS}))?;
    let read_state = Arc::clone(&state);
    let output = thread::spawn(move || capture_output(reader, raw, &read_state));
    let (send, controls) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let control: Result<Control> = line
                .map_err(Into::into)
                .and_then(|line| serde_json::from_str::<Control>(&line).map_err(Into::into));
            if send.send(control).is_err() {
                break;
            }
        }
    });

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        match controls.recv_timeout(POLL_INTERVAL) {
            Ok(Ok(Control::Stop)) => {
                state.lock().unwrap().record(json!({"event": "stop"}))?;
                child.kill()?;
                break child.wait()?;
            }
            Ok(Ok(control)) => {
                if let Err(error) = apply(control, &mut writer, &state) {
                    state
                        .lock()
                        .unwrap()
                        .record(json!({"event": "control_error", "message": error.to_string()}))?;
                }
            }
            Ok(Err(error)) => {
                state
                    .lock()
                    .unwrap()
                    .record(json!({"event": "control_error", "message": error.to_string()}))?;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(POLL_INTERVAL),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    drop(writer);
    drop(pty.master);
    output.join().map_err(|_| "PTY reader thread panicked")??;
    let mut capture = state.lock().unwrap();
    capture.snapshot("exit")?;
    capture
        .record(json!({"event": "exit", "code": status.exit_code(), "signal": status.signal()}))?;
    Ok(status.exit_code().try_into()?)
}

fn apply(control: Control, writer: &mut impl Write, state: &Mutex<Capture>) -> Result<()> {
    match control {
        Control::Write { text } => {
            state
                .lock()
                .unwrap()
                .record(json!({"event": "write", "text": text}))?;
            writer.write_all(text.as_bytes())?;
            writer.flush()?;
        }
        Control::Paste { text, bracketed } => {
            if text.is_empty() || text.chars().any(char::is_control) {
                return Err("paste requires one nonempty line without control characters".into());
            }
            {
                let mut capture = state.lock().unwrap();
                let screen_bracketed = capture.parser.screen().bracketed_paste();
                capture.record(json!({
                    "event": "paste",
                    "text": text,
                    "bytes": text.len(),
                    "chars": text.chars().count(),
                    "bracketed": bracketed,
                    "screen_bracketed": screen_bracketed,
                }))?;
            }
            if bracketed {
                writer.write_all(b"\x1b[200~")?;
            }
            writer.write_all(text.as_bytes())?;
            if bracketed {
                writer.write_all(b"\x1b[201~")?;
            }
            writer.flush()?;
            state
                .lock()
                .unwrap()
                .record(json!({"event": "paste_flushed"}))?;
        }
        Control::Snapshot { name } => state.lock().unwrap().snapshot(&name)?,
        Control::Stop => unreachable!("handled by the child supervisor"),
    }
    Ok(())
}

fn capture_output(mut reader: impl Read, mut raw: File, state: &Mutex<Capture>) -> io::Result<()> {
    let mut bytes = [0; 8192];
    loop {
        let count = match reader.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // A Linux PTY master reports EIO when its last slave closes.
            Err(error) if error.raw_os_error() == Some(5) => return Ok(()),
            Err(error) => return Err(error),
        };
        raw.write_all(&bytes[..count])?;
        let mut capture = state.lock().unwrap();
        capture.parser.process(&bytes[..count]);
        capture.output_bytes += count as u64;
        capture.last_output_ms = Some(capture.start.elapsed().as_millis());
    }
}

fn open_capture(prefix: &Path, suffix: &str) -> io::Result<File> {
    let mut name = prefix.as_os_str().to_owned();
    name.push(suffix);
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(name)
}
