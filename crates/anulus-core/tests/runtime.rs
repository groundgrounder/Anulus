use anulus_core::{
    config::{ApprovalConfig, HomeMode, ProxyPlan, PtyInject},
    engines::{EngineAdapter, EngineLaunchPlan, LaunchOptions},
    routing::{LaunchMode, LaunchSpec},
    runtime::{
        PtyPool, PtySession,
        approval_detector::{ApprovalFrame, ApprovalTarget, detect},
    },
};
use portable_pty::{CommandBuilder, PtySize};
use std::{
    collections::BTreeMap,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const SIZE: PtySize = PtySize {
    rows: 36,
    cols: 120,
    pixel_width: 0,
    pixel_height: 0,
};

const AGY: &str = "● Ran (echo history)\r\nCommand\r\nRequesting permission for:\r\n  echo current\r\n\r\nRun this command?\r\n> 1. Yes, run command\r\n  2. Yes, and always allow\r\n  4. No, cancel\r\n";
const AGY_MCP: &str = "● Called previous\r\nMCP\r\n────────────\r\n\r\nanulus/anulus_status\r\n\r\nAllow calling this tool?\r\n> 1. Yes, allow tool call\r\n  3. Yes, and always allow\r\n  4. No, deny tool call\r\n";
const CODEX: &str = "Would you like to run the following command?\r\nEnvironment: local\r\n\r\n$ echo current\r\n\r\n› 1. Yes, proceed (y)\r\n  2. Yes, and don't ask again (p)\r\n  3. No, and tell Codex what to do differently (esc)\r\nPress enter to confirm or esc to cancel\r\n";
const OMP: &str = "╭─ Allow tool: bash ────────────╮\r\n│ Command: echo current         │\r\n│ ❯ Approve                     │\r\n│   Approve bash for this session │\r\n│   Deny                        │\r\n╰────────────────────────────────╯\r\n";

#[test]
fn active_approval_frames_require_exact_target_choice_and_denial() {
    for (engine, frame, key, target) in [
        (
            EngineAdapter::Agy,
            AGY,
            b'\r',
            ApprovalTarget::Command("echo current".into()),
        ),
        (
            EngineAdapter::Agy,
            AGY_MCP,
            b'\r',
            ApprovalTarget::Tool("anulus/anulus_status".into()),
        ),
        (
            EngineAdapter::Codex,
            CODEX,
            b'y',
            ApprovalTarget::Command("echo current".into()),
        ),
        (
            EngineAdapter::Omp,
            OMP,
            b'\r',
            ApprovalTarget::Command("echo current".into()),
        ),
    ] {
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        parser.process(frame.as_bytes());
        assert_eq!(
            detect(engine, parser.screen()),
            ApprovalFrame::Active {
                target,
                single_selected: true,
                confirm: key,
                cancel: 0x1b
            }
        );
    }
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    parser.process("Ran (echo current)\r\nCalled anulus/anulus_status\r\n".as_bytes());
    assert_eq!(
        detect(EngineAdapter::Agy, parser.screen()),
        ApprovalFrame::None
    );
    parser.process("Requesting permission for:\r\n  echo current\r\n".as_bytes());
    assert_eq!(
        detect(EngineAdapter::Agy, parser.screen()),
        ApprovalFrame::Uncertain
    );
}

fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "PTY condition timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

fn raw_session(
    code: &str,
    args: &[&str],
    settings: PtyInject,
    engine: EngineAdapter,
    root: &Path,
) -> PtySession {
    let mut command = CommandBuilder::new("python3");
    command.args(["-u", "-c", code]);
    command.args(args);
    command.cwd(root);
    PtySession::spawn_command(command, SIZE, settings, engine, root, None, None).unwrap()
}

#[test]
fn real_pty_start_read_write_resize_exit_and_kill() {
    let root = tempfile::tempdir().unwrap();
    let mut pool = PtyPool::default();
    let session = raw_session(
        "import os, sys, tty\ntty.setraw(0)\nprint('READY')\nassert os.read(0, 1) == b'x'\nprint(os.get_terminal_size())\nsys.exit(7)",
        &[],
        PtyInject::default(),
        EngineAdapter::Configured,
        root.path(),
    );
    let output = session.subscribe_output();
    pool.insert("normal".into(), session).unwrap();
    let normal = pool.get_mut("normal").unwrap();
    wait(|| {
        normal
            .output_tail()
            .windows(5)
            .any(|window| window == b"READY")
    });
    normal
        .resize(PtySize {
            rows: 41,
            cols: 103,
            ..SIZE
        })
        .unwrap();
    normal.write_user(b"x").unwrap();
    let mut exit = None;
    wait(|| {
        exit = normal.poll_exit().unwrap();
        exit.is_some()
    });
    assert_eq!(exit.as_ref().unwrap().exit_code, Some(7));
    assert!(String::from_utf8_lossy(&normal.output_tail()).contains("columns=103, lines=41"));
    assert!(output.try_iter().any(|bytes| !bytes.is_empty()));
    pool.remove("normal");
    let mut killed = raw_session(
        "import time\nprint('READY')\ntime.sleep(30)",
        &[],
        PtyInject::default(),
        EngineAdapter::Configured,
        root.path(),
    );
    wait(|| !killed.output_tail().is_empty());
    killed.kill().unwrap();
    wait(|| {
        exit = killed.poll_exit().unwrap();
        exit.is_some()
    });
    let status = exit.unwrap();
    assert_eq!(status.exit_code, None);
    assert!(status.signal.is_some());
    assert_eq!(status.signal_number(), Some(9));
}

#[test]
fn real_pty_fifo_focus_busy_idle_and_manual_submission() {
    let root = tempfile::tempdir().unwrap();
    let mut session = raw_session(
        r#"
import os, time, tty
tty.setraw(0)
print("READY")
while True:
    byte = os.read(0, 1)
    if not byte:
        break
    print("BYTE", byte.hex(), time.monotonic_ns(), flush=True)
"#,
        &[],
        PtyInject {
            idle_grace_ms: 100,
            paste_submit_delay_ms: 75,
            ..PtyInject::default()
        },
        EngineAdapter::Configured,
        root.path(),
    );
    let policy = ApprovalConfig::default();
    wait(|| !session.output_tail().is_empty());
    assert!(session.enqueue("invalid\nline".into()).is_err());
    assert!(session.enqueue("invalid\x1b".into()).is_err());
    assert!(
        anulus_core::runtime::InjectionQueue::default()
            .enqueue(
                "abc".into(),
                &PtyInject {
                    submit_byte: b'\n',
                    ..PtyInject::default()
                }
            )
            .is_err()
    );
    session.set_interaction(true, true, Some(true));
    session.enqueue("第一".into()).unwrap();
    session.enqueue("second".into()).unwrap();
    session.schedule_input(policy).unwrap();
    assert_eq!(session.snapshot().pending_inbox_count, 2);
    assert!(!String::from_utf8_lossy(&session.output_tail()).contains("BYTE"));
    session.write_user(b"x").unwrap();
    session.set_interaction(true, true, Some(false));
    session.schedule_input(policy).unwrap();
    assert!(!String::from_utf8_lossy(&session.output_tail()).contains("BYTE 1b"));
    wait(|| {
        session.schedule_input(policy).unwrap();
        String::from_utf8_lossy(&session.output_tail()).contains("BYTE 1b")
    });
    session.set_interaction(false, false, Some(false));
    thread::sleep(Duration::from_millis(100));
    session.schedule_input(policy).unwrap();
    assert!(session.snapshot().needs_manual_submit);
    assert!(!String::from_utf8_lossy(&session.output_tail()).contains("BYTE 0d"));
    session.set_interaction(false, true, Some(false));
    session.injection.force_next();
    session.schedule_input(policy).unwrap();
    session.injection.force_next();
    wait(|| {
        session.schedule_input(policy).unwrap();
        session.snapshot().pending_inbox_count == 0
    });
    wait(|| {
        String::from_utf8_lossy(&session.output_tail())
            .matches("BYTE 0d")
            .count()
            == 2
    });
    let output = session.output_tail();
    let text = String::from_utf8_lossy(&output);
    let observed: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == "BYTE").then_some((
                u8::from_str_radix(fields.next()?, 16).ok()?,
                fields.next()?.parse::<u64>().ok()?,
            ))
        })
        .collect();
    let bytes: Vec<_> = observed.iter().map(|(byte, _)| *byte).collect();
    assert_eq!(
        bytes,
        "x\x1b[200~第一\x1b[201~\r\x1b[200~second\x1b[201~\r".as_bytes()
    );
    let submits: Vec<_> = observed
        .iter()
        .enumerate()
        .filter(|(_, (byte, _))| *byte == b'\r')
        .collect();
    for (index, (_, timestamp)) in submits {
        assert!(timestamp.saturating_sub(observed[index - 1].1) >= 65_000_000);
    }
}

#[test]
fn approval_indicator_is_read_only_and_never_sends_approval_keys() {
    let root = tempfile::tempdir().unwrap();
    let enabled = ApprovalConfig { indicator: true };
    let disabled = ApprovalConfig { indicator: false };
    for (adapter, frame) in [
        (EngineAdapter::Agy, AGY),
        (EngineAdapter::Codex, CODEX),
        (EngineAdapter::Omp, OMP),
    ] {
        let mut session = raw_session(
            "import os, sys, tty\ntty.setraw(0)\nprint(sys.argv[1], end='', flush=True)\nprint('KEY '+os.read(0,1).hex(), flush=True)",
            &[frame],
            PtyInject::default(),
            adapter,
            root.path(),
        );
        wait(|| session.snapshot_with_indicator(true).awaiting_approval);
        assert!(!session.snapshot_with_indicator(false).awaiting_approval);
        assert_eq!(
            session.snapshot_with_indicator(false).approval,
            ApprovalFrame::None
        );
        session.enqueue("blocked notice".into()).unwrap();
        thread::sleep(Duration::from_millis(130));
        session.schedule_input(enabled).unwrap();
        thread::sleep(Duration::from_millis(50));
        assert!(!String::from_utf8_lossy(&session.output_tail()).contains("KEY "));
        assert_eq!(session.snapshot_with_indicator(true).pending_inbox_count, 1);
        // Even with indicator turned off, no approval keystroke is generated on behalf of the user.
        session.set_interaction(false, true, Some(true));
        session.schedule_input(disabled).unwrap();
        thread::sleep(Duration::from_millis(40));
        assert!(!String::from_utf8_lossy(&session.output_tail()).contains("KEY "));
    }
}

#[test]
fn omp_approval_frame_accepts_blank_line_before_approve_option() {
    let frame = "╭─ Allow tool: bash ────────────╮\r\n│ Command: echo current         │\r\n│                               │\r\n│ ❯ Approve                     │\r\n│   Deny                        │\r\n╰────────────────────────────────╯\r\n";
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    parser.process(frame.as_bytes());
    assert_eq!(
        detect(EngineAdapter::Omp, parser.screen()),
        ApprovalFrame::Active {
            target: ApprovalTarget::Command("echo current".into()),
            single_selected: true,
            confirm: b'\r',
            cancel: 0x1b,
        }
    );
}

#[test]
fn agy_mcp_warmup_never_sends_cr_when_approval_modal_or_user_input_intervenes() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let mcp = root.path().join("anulus");
    let env = BTreeMap::from([
        ("ANULUS_SESSION_ID".into(), "sess-warmup".into()),
        ("ANULUS_SESSION_TOKEN".into(), "b".repeat(64)),
    ]);

    // Case 1: Approval modal appears immediately after /mcp even with indicator = false.
    let approval_script = format!(
        r#"
import os, sys, tty
tty.setraw(0)
sys.stdout.write("Antigravity CLI\r\n? for shortcuts\r\n")
sys.stdout.flush()
buf = b""
while len(buf) < 4:
    chunk = os.read(0, 4 - len(buf))
    if not chunk:
        sys.exit(0)
    buf += chunk
sys.stdout.write("\r\nGOT-SLASH\r\n" + {agy:?})
sys.stdout.flush()
while True:
    ch = os.read(0, 1)
    if not ch:
        break
    sys.stdout.write("AFTER " + ch.hex() + "\r\n")
    sys.stdout.flush()
"#,
        agy = AGY
    );
    let plan = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Agy,
        LaunchSpec {
            program: "python3".into(),
            args: vec!["-u".into(), "-c".into(), approval_script],
        },
        &project,
        &mcp,
        env.clone(),
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: None,
            initial_prompt_arg: None,
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    assert!(plan.agy_mcp_warmup);
    let mut session = PtySession::spawn(plan, SIZE, PtyInject::default(), None).unwrap();
    let disabled = ApprovalConfig { indicator: false };
    wait(|| {
        session.schedule_input(disabled).unwrap();
        String::from_utf8_lossy(&session.output_tail()).contains("GOT-SLASH")
            && session.snapshot_with_indicator(true).awaiting_approval
    });
    let until = Instant::now() + Duration::from_millis(450);
    while Instant::now() < until {
        session.schedule_input(disabled).unwrap();
        thread::sleep(Duration::from_millis(25));
    }
    let tail = String::from_utf8_lossy(&session.output_tail()).into_owned();
    assert!(
        !tail.contains("AFTER 0d"),
        "warmup sent CR during approval modal with indicator=false: {tail}"
    );
    drop(session);

    // Case 2: User types during WaitSlash before the 250ms CR delay expires.
    let user_script = r#"
import os, sys, tty
tty.setraw(0)
sys.stdout.write("Antigravity CLI\r\n? for shortcuts\r\n")
sys.stdout.flush()
buf = b""
while len(buf) < 4:
    chunk = os.read(0, 4 - len(buf))
    if not chunk:
        sys.exit(0)
    buf += chunk
sys.stdout.write("\r\nGOT-SLASH\r\n")
sys.stdout.flush()
while True:
    ch = os.read(0, 1)
    if not ch:
        break
    sys.stdout.write("AFTER " + ch.hex() + "\r\n")
    sys.stdout.flush()
"#;
    let plan = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Agy,
        LaunchSpec {
            program: "python3".into(),
            args: vec!["-u".into(), "-c".into(), user_script.into()],
        },
        &project,
        &mcp,
        env,
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: None,
            initial_prompt_arg: None,
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    assert!(plan.agy_mcp_warmup);
    let mut session = PtySession::spawn(plan, SIZE, PtyInject::default(), None).unwrap();
    let enabled = ApprovalConfig { indicator: true };
    wait(|| {
        session.schedule_input(enabled).unwrap();
        String::from_utf8_lossy(&session.output_tail()).contains("GOT-SLASH")
    });
    session.write_user(b"z").unwrap();
    let until = Instant::now() + Duration::from_millis(450);
    while Instant::now() < until {
        session.schedule_input(enabled).unwrap();
        thread::sleep(Duration::from_millis(25));
    }
    let tail = String::from_utf8_lossy(&session.output_tail()).into_owned();
    assert!(tail.contains("AFTER 7a"), "missing user key: {tail}");
    assert!(
        !tail.contains("AFTER 0d"),
        "warmup sent CR after user input: {tail}"
    );
}
