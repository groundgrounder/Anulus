//! Opt-in smoke checks. The caller supplies an isolated working directory,
//! protects native config and auth, and chooses the executable and JSON argv.
use anulus_agent::*;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires an explicitly configured ACP CLI and isolated working directory"]
fn live_acp() {
    smoke(
        Adapter::Acp,
        "ANULUS_AGENT_SMOKE_ACP_CMD",
        "ANULUS_AGENT_SMOKE_ACP_ARGS",
    );
}

#[test]
#[ignore = "requires an explicitly configured app-server CLI and isolated working directory"]
fn live_codex() {
    smoke(
        Adapter::Codex,
        "ANULUS_AGENT_SMOKE_CODEX_CMD",
        "ANULUS_AGENT_SMOKE_CODEX_ARGS",
    );
}

fn smoke(adapter: Adapter, command_key: &str, args_key: &str) {
    let command = PathBuf::from(std::env::var_os(command_key).expect("set the smoke executable"));
    let cwd = PathBuf::from(
        std::env::var_os("ANULUS_AGENT_SMOKE_ROOT").expect("set an isolated smoke directory"),
    )
    .canonicalize()
    .expect("resolve smoke directory");
    let temporary = Path::new("/tmp")
        .canonicalize()
        .expect("resolve temporary directory");
    assert!(cwd.starts_with(&temporary) && cwd != temporary);
    let args: Vec<OsString> = serde_json::from_str::<Vec<String>>(
        &std::env::var(args_key).unwrap_or_else(|_| "[]".into()),
    )
    .expect("provide the smoke argv as a JSON string array")
    .into_iter()
    .map(OsString::from)
    .collect();

    let session = AgentRuntime::new()
        .with_timeouts(Timeouts {
            first_response: Duration::from_secs(90),
            turn: Some(Duration::from_secs(120)),
            ..Timeouts::default()
        })
        .start(SessionConfig {
            adapter,
            command,
            args,
            cwd,
            env: Default::default(),
            proxy: ProxyPolicy::Follow,
            home_mode: HomeMode::Native,
            permission_mode: if adapter == Adapter::Codex {
                PermissionMode::AutoApprove
            } else {
                PermissionMode::Interactive
            },
            access_scope: AccessScope::ReadOnly,
            writable_roots: Vec::new(),
            mcp: vec![],
            model: None,
            thought_level: None,
            codex_sandbox: None,
            codex_approval_policy: None,
            codex_extra_config: Default::default(),
        })
        .expect("negotiate an engine session");
    assert!(matches!(
        session.events().recv().unwrap(),
        AgentEvent::Ready { .. }
    ));
    let turn = session
        .submit("Reply with exactly ANULUS-SMOKE-17. Do not use any tools.".into())
        .unwrap();
    let begin = Instant::now();
    let deadline = begin + Duration::from_secs(125);
    let mut answer = String::new();
    let mut chunks = 0;
    let mut usage_seen = false;
    let mut started = false;
    loop {
        match session
            .events()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("receive a completed turn")
        {
            AgentEvent::TurnStarted { turn: actual } => started = actual == turn,
            AgentEvent::TextDelta {
                turn: actual, text, ..
            } if actual == turn => {
                answer.push_str(&text);
                chunks += 1;
            }
            AgentEvent::ApprovalRequested(request) => {
                session.decide(request.id, ApprovalDecision::Deny).unwrap();
            }
            AgentEvent::UsageUpdated { .. } => usage_seen = true,
            AgentEvent::TurnFinished {
                turn: actual,
                status,
                ..
            } => {
                assert_eq!((actual, status), (turn, TurnStatus::Completed));
                break;
            }
            AgentEvent::Error(error) if error.code != ErrorCode::InvalidFrame => panic!("{error}"),
            AgentEvent::Exited(_) => panic!("engine exited before the turn completed"),
            _ => {}
        }
    }
    assert!(started && answer.contains("ANULUS-SMOKE-17") && chunks > 0);
    let model_confirmed = session.identity().model.session_confirmed.is_some();
    session.close().expect("close and reap the engine");
    let AgentEvent::Exited(exit) = session
        .events()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
    else {
        panic!("expected the exit barrier");
    };
    assert!(exit.requested && exit.group_reaped);
    assert_eq!(exit.code, Some(0));
    assert!(
        session
            .events()
            .recv_timeout(Duration::from_secs(5))
            .is_err()
    );
    println!(
        "smoke completed=true marker=true chunks={chunks} model_confirmed={model_confirmed} usage_seen={usage_seen} exit_code=0 group_reaped=true elapsed_ms={}",
        begin.elapsed().as_millis()
    );
}
