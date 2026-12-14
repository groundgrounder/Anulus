#![cfg(unix)]

use anulus_agent::*;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

struct TestDirectory(PathBuf);
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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
    let session = runtime
        .start(SessionConfig {
            adapter: Adapter::Acp,
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: dir.0.clone(),
            env: Default::default(),
            proxy: ProxyPolicy::ForceDirect,
            home_mode: HomeMode::Native,
            permission_mode: PermissionMode::Interactive,
            mcp: vec![],
            model: None,
            codex_sandbox: None,
            codex_approval_policy: None,
            codex_extra_config: Default::default(),
        })
        .unwrap();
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
