#![cfg(unix)]

use anulus_agent::*;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

struct TestDirectory(PathBuf);
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shell(script: &str, cwd: PathBuf) -> SessionConfig {
    SessionConfig {
        adapter: Adapter::Acp,
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd,
        env: Default::default(),
        proxy: ProxyPolicy::ForceDirect,
        home_mode: HomeMode::Native,
        permission_mode: PermissionMode::Interactive,
        access_scope: AccessScope::Write,
        writable_roots: Vec::new(),
        mcp: vec![],
        model: None,
        thought_level: None,
        codex_sandbox: None,
        codex_approval_policy: None,
        codex_extra_config: Default::default(),
    }
}

#[test]
fn short_lived_process_delivers_the_complete_tail_frame_thirty_times() {
    let script = r#"
IFS= read -r initialize
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r open
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"tail-test"}}'
IFS= read -r prompt
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","modelId":"tail-frame"}}'
exit 0
"#;
    let runtime = AgentRuntime::new();
    for attempt in 1..=30 {
        let session = runtime.start(shell(script, std::env::temp_dir())).unwrap();
        let next = || {
            session
                .events()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
        };
        assert!(
            matches!(next(), AgentEvent::Ready { .. }),
            "attempt {attempt}"
        );
        let turn = session.submit("Respond once".into()).unwrap();
        assert_eq!(next(), AgentEvent::TurnStarted { turn });
        let event = next();
        assert!(
            matches!(
                &event,
                AgentEvent::TurnFinished {
                    turn: actual,
                    status: TurnStatus::Completed,
                    resolved_model: Some(model), ..
                } if *actual == turn && model.0 == "tail-frame"
            ),
            "attempt {attempt}: {event:?}"
        );
        // EOF after the completed frame is the expected end of this one-shot process.
        assert!(
            matches!(next(), AgentEvent::Error(error) if error.code == ErrorCode::TransportClosed && error.stage == "eof")
        );
        assert!(
            matches!(next(), AgentEvent::Exited(outcome) if outcome.code == Some(0) && outcome.group_reaped)
        );
    }
}

#[test]
fn inherited_stdout_does_not_block_eof_or_process_group_cleanup() {
    let script = r#"
sleep 120 &
printf 'descendant %s\n' "$!"
exit 0
"#;
    let mut transport = ProcessTransport::spawn(&shell(script, std::env::temp_dir())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut tail = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "stdout remained open after the root exited"
        );
        match transport.receive(Duration::from_millis(10)).unwrap() {
            Some(TransportEvent::Bytes(bytes)) => tail.extend_from_slice(&bytes),
            Some(TransportEvent::Eof) => break,
            None => {}
        }
    }
    let pid: libc::pid_t = std::str::from_utf8(&tail)
        .unwrap()
        .trim_end()
        .strip_prefix("descendant ")
        .unwrap()
        .parse()
        .unwrap();
    let outcome = transport.shutdown(&Timeouts::default()).unwrap();
    assert!(outcome.group_reaped);
    assert_eq!(outcome.code, Some(0));
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[test]
fn unix_process_group_reclaims_root_wrapper_and_grandchild_after_escalation() {
    let suffix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = TestDirectory(std::env::temp_dir().join(format!(
        "anulus-agent-process-{}-{suffix}",
        std::process::id()
    )));
    fs::create_dir(&dir.0).unwrap();
    let script = r#"
trap '' TERM
/bin/sh -c 'trap "" TERM; sleep 120 & echo "$!" > child.pid; wait' &
printf '%s %s\n' "$$" "$!" > roots.pid
while [ ! -s child.pid ]; do :; done
IFS= read -r initialize
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r open
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"process-test"}}'
while IFS= read -r line; do :; done
wait
"#;
    let runtime = AgentRuntime::new().with_timeouts(Timeouts {
        exit_grace: Duration::from_millis(50),
        term_grace: Duration::from_secs(1),
        ..Timeouts::default()
    });
    let session = runtime.start(shell(script, dir.0.clone())).unwrap();
    assert!(matches!(
        session.events().recv().unwrap(),
        AgentEvent::Ready { .. }
    ));
    let ids: Vec<libc::pid_t> = ["roots.pid", "child.pid"]
        .into_iter()
        .flat_map(|path| {
            fs::read_to_string(dir.0.join(path))
                .unwrap()
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        })
        .collect();
    assert_eq!(ids.len(), 3);
    for pid in &ids {
        assert_eq!(unsafe { libc::getpgid(*pid) }, ids[0]);
    }
    session.close().unwrap();
    let AgentEvent::Exited(outcome) = session.events().recv().unwrap() else {
        panic!("expected exit");
    };
    assert!(outcome.requested && outcome.group_reaped);
    assert_eq!(outcome.signal, Some(libc::SIGKILL));
    for pid in ids {
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}

#[test]
fn shutdown_drains_backlogged_stdout_and_allows_clean_exit() {
    let script = r#"
dd if=/dev/zero bs=65536 count=64 2>/dev/null
while IFS= read -r line; do :; done
exit 0
"#;
    let mut transport = ProcessTransport::spawn(&shell(script, std::env::temp_dir())).unwrap();
    // Let the child fill the transport's output queue before requesting shutdown.
    std::thread::sleep(Duration::from_millis(80));
    let outcome = transport
        .shutdown(&Timeouts {
            exit_grace: Duration::from_secs(2),
            ..Timeouts::default()
        })
        .unwrap();
    assert_eq!(outcome.code, Some(0));
    assert!(outcome.group_reaped);
}
