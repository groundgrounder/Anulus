use anulus_core::{
    AnulusHost, Config, HostOverview, HostSessionEvent, Role, SessionHistoryEntry, SessionOverview,
    TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage,
    agent::{AgentEvent, ItemId, PermissionMode, SessionControls, SessionState, TurnId},
    ledger::{Event, EventKind, ReasonCode, Usage, append_event},
    orchestrator::{HostOptions, ProtocolSessionOverview, WorkspaceOverview},
};
use anulus_tui::{
    app::{
        editor_state::SaveOutcome,
        external_editor::{EditorSpec, build_command_args, resolve_editor_from, split_command},
        input,
        overlays::{
            OverlayState, ProbeStatus, SettingsTab, StatsExportFormat, StatsTab, StatsWindow,
        },
        settings_actions,
        state::{AppState, Focus, InspectorTab, PreviewMode, VimMode},
        sync::HostSync,
        vim::CursorShape,
    },
    diagram::{
        DEFAULT_CELL_PX, DiagramCache, EffectiveProtocol,
        fallback::render_ascii_diagram,
        kitty::{ImageRegistry, PLACEHOLDER_CHAR},
        resolve_protocol_with_env,
    },
    theme::{catppuccin_mocha, preset_by_name},
    tty::{FrameWriter, SYNC_BEGIN, SYNC_END, TerminalMode, render_buffer_plain},
    ui::{self, layout::HitAction},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const FORBIDDEN_BOX_CHARS: &[char] = &['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'];

fn assert_no_box_chars(text: &str, label: &str) {
    for ch in FORBIDDEN_BOX_CHARS {
        assert!(
            !text.contains(*ch),
            "{label} contained forbidden box char {ch:?}:\n{text}"
        );
    }
}

fn press(
    sync: &mut HostSync,
    state: &mut AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    input::handle_key(sync, state, KeyEvent::new(code, modifiers))
}

struct TestHostEnv {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    host: Arc<AnulusHost>,
}

impl TestHostEnv {
    fn new(extra_toml: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let ws_root = root.join("ws");
        let data_dir = root.join("data");
        fs::create_dir_all(ws_root.join("src")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(
            ws_root.join("src/lib.rs"),
            (1..=30)
                .map(|i| format!("pub fn line_{i}() -> usize {{ {i} }}\n"))
                .collect::<String>(),
        )
        .unwrap();
        fs::write(
            ws_root.join("notes.md"),
            "alpha\nbeta\ngamma\ndelta\ntarget line\nepsilon\n",
        )
        .unwrap();
        fs::write(ws_root.join("binary.dat"), [0u8, 1, 2, 3]).unwrap();
        for noise in [".git", "target", ".build", "node_modules"] {
            fs::create_dir_all(ws_root.join(noise)).unwrap();
            fs::write(ws_root.join(noise).join("ignored.txt"), "noise").unwrap();
        }
        fs::write(ws_root.join(".DS_Store"), "noise").unwrap();

        let config_path = root.join("config.toml");
        let base_toml = format!(
            r#"# Top comment
[level1]
id = "ws"
path = "ws"

[engines.demo]
program = "true"
protocol = "acp"

[engines.backup]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "demo" }}, {{ engine = "backup" }}]
verify = [{{ engine = "backup" }}]
{extra_toml}"#
        );
        fs::write(&config_path, base_toml).unwrap();
        let cfg = Config::load(&config_path, &root).unwrap();
        let opts = HostOptions::new(
            "local-host",
            PathBuf::from("/bin/echo"),
            root.join("skills"),
        )
        .with_data_dir(data_dir.clone());
        let host = Arc::new(AnulusHost::new(cfg, opts).unwrap());
        Self {
            _tmp: tmp,
            root,
            config_path,
            data_dir,
            host,
        }
    }

    fn ws_dir(&self) -> PathBuf {
        self.root.join("ws")
    }

    fn make_state(&self) -> AppState {
        let mut state = AppState::new(
            TuiLanguage::En,
            catppuccin_mocha(),
            TuiGraphicsProtocol::Ascii,
            false,
            Some("ws".into()),
            None,
        );
        state.config_path = Some(self.config_path.clone());
        state.config_dir = Some(self.root.clone());
        state.home_dir = Some(self.root.clone());
        state.apply_overview(HostOverview {
            workspaces: vec![WorkspaceOverview {
                id: "ws".into(),
                path: self.ws_dir(),
                role: Role::L1,
                parent: None,
            }],
            tasks: Vec::new(),
            sessions: vec![SessionOverview {
                session_id: "s1".into(),
                label: Some("Main Session".into()),
                title: Some("Main Work".into()),
                brief_version: None,
                role: Role::L1,
                workspace: "ws".into(),
                cwd: self.ws_dir(),
                engine: "demo".into(),
                model: Some("demo-1".into()),
                requested_model: None,
                job_id: None,
                task_id: None,
                governance_workspace: None,
                parent_session_id: None,
                parent_job_id: None,
                handoff_origin: None,
                batch_id: None,
                waiting_reply: false,
                protocol: ProtocolSessionOverview {
                    protocol: anulus_core::ProtocolKind::Acp,
                    state: SessionState::Ready,
                    pending_approvals: Vec::new(),
                    pending_inbox_count: 0,
                    queued_user_turns: Vec::new(),
                    permission_mode: PermissionMode::Interactive,
                    access_mode: anulus_core::AccessMode::Write,
                    permission_locked: false,
                    can_switch_permission_live: true,
                    controls: SessionControls::default(),
                    active_turn: None,
                    capabilities: None,
                    engine_session_id: None,
                    exit: None,
                },
            }],
            pending_dispatches: Vec::new(),
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: Vec::new(),
            diagnostics: BTreeMap::new(),
        });
        state.select_session("s1".into());
        state
    }
}

#[test]
fn inspector_tree_filters_noise_highlights_paths_and_protects_conflicts() {
    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);

    // Noise directories and .DS_Store must be filtered out.
    let names: Vec<&str> = state
        .inspector
        .tree_rows
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert!(names.contains(&"src"));
    assert!(names.contains(&"notes.md"));
    for ignored in [".git", "target", ".build", "node_modules", ".DS_Store"] {
        assert!(
            !names.contains(&ignored),
            "expected {ignored} to be filtered"
        );
    }

    // Expand src/ directory.
    let src_dir = env.ws_dir().join("src");
    state.inspector.toggle_dir(src_dir);
    let expanded_names: Vec<&str> = state
        .inspector
        .tree_rows
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert!(expanded_names.contains(&"lib.rs"));

    // Binary file detection.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("binary.dat"));
    assert!(state.inspector.preview_binary);
    assert!(state.inspector.editor.is_none());

    // Conversation path hotspots open exact target line and auto-open Dual right pane.
    let tr = state.transcripts.get_mut("s1").unwrap();
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
        turn: TurnId(1),
        item: ItemId(1),
        text: "See [notes](notes.md#L5) and src/lib.rs:12 for details.".into(),
    }));
    let mut buf = Buffer::empty(Rect::new(0, 0, 112, 38));
    let (hits, _) = ui::render(&state, &mut buf);
    let plain = render_buffer_plain(&buf);
    assert_no_box_chars(&plain, "inspector hotspots");

    // Click the Markdown link hotspot by simulating mouse down on its recorded region.
    let mut found_click = false;
    for row in 0..38 {
        for col in 0..112 {
            if let Some(HitAction::OpenPath { path, line }) = hits.hit_test(col, row)
                && path.ends_with("notes.md")
                && *line == Some(5)
            {
                assert!(input::handle_mouse(
                    &mut sync,
                    &mut state,
                    MouseEvent {
                        kind: MouseEventKind::Down(MouseButton::Left),
                        column: col,
                        row,
                        modifiers: KeyModifiers::NONE,
                    },
                    &hits,
                ));
                found_click = true;
                break;
            }
        }
        if found_click {
            break;
        }
    }
    assert!(
        found_click,
        "expected clickable OpenPath hit for notes.md#L5"
    );
    assert_eq!(state.inspector.highlight_line, Some(5));
    assert!(state.dual_show_right);

    // Lightweight source editing with syntax spans + optimistic conflict detection.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("src/lib.rs"));
    assert!(!state.inspector.preview_line_spans.is_empty());
    assert!(state.inspector.toggle_source_mode());
    assert_eq!(state.inspector.mode, PreviewMode::Source);
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.insert_char('/');
    ed.insert_char('/');
    assert!(ed.dirty);
    assert!(ed.undo());
    assert!(ed.redo());
    assert_eq!(state.inspector.save_editor(false), Some(SaveOutcome::Saved));
    let saved_txt = fs::read_to_string(env.ws_dir().join("src/lib.rs")).unwrap();
    assert!(saved_txt.starts_with("//pub fn line_1"));

    // External modification triggers Conflict instead of silent clobber.
    fs::write(env.ws_dir().join("src/lib.rs"), "external update\n").unwrap();
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.insert_char('!');
    assert_eq!(
        state.inspector.save_editor(false),
        Some(SaveOutcome::Conflict)
    );
    assert_eq!(
        fs::read_to_string(env.ws_dir().join("src/lib.rs")).unwrap(),
        "external update\n"
    );
    // Second save confirms overwrite.
    assert_eq!(state.inspector.save_editor(false), Some(SaveOutcome::Saved));
    assert!(
        fs::read_to_string(env.ws_dir().join("src/lib.rs"))
            .unwrap()
            .starts_with("//!pub fn line_1")
    );
}

#[test]
fn external_editor_resolution_and_argv_positioning_avoid_shell() {
    let cfg = vec!["/usr/bin/nvim".to_owned(), "--clean".to_owned()];
    let spec = resolve_editor_from(Some(&cfg), Some("vim"), Some("nano")).unwrap();
    assert_eq!(spec.program, "/usr/bin/nvim");
    assert_eq!(
        build_command_args(&spec, Path::new("/tmp/a b.rs"), Some(17)),
        vec!["--clean", "+17", "/tmp/a b.rs"]
    );

    let from_visual = resolve_editor_from(None, Some("code --wait"), Some("nano")).unwrap();
    assert_eq!(from_visual.program, "code");
    assert_eq!(
        build_command_args(&from_visual, Path::new("src/main.rs"), Some(9)),
        vec!["--wait", "-g", "src/main.rs:9"]
    );

    let from_editor = resolve_editor_from(None, None, Some("hx")).unwrap();
    assert_eq!(
        build_command_args(&from_editor, Path::new("notes.md"), Some(4)),
        vec!["notes.md:4"]
    );
    assert_eq!(
        split_command("my-ed \"--arg one\" 'two three'"),
        vec!["my-ed", "--arg one", "two three"]
    );
    assert!(resolve_editor_from(None, Some(""), Some("   ")).is_none());
    let plain = EditorSpec {
        program: "cat".into(),
        args: Vec::new(),
    };
    assert_eq!(
        build_command_args(&plain, Path::new("x.txt"), Some(2)),
        vec!["x.txt"]
    );
}

#[test]
fn quick_jump_stats_export_settings_overrides_and_custom_theme_work() {
    let env = TestHostEnv::new(
        r#"
# TUI settings comment
[tui]
language = "zh" # inline lang
theme = "tokyonight_night"
"#,
    );
    let mut state = env.make_state();
    // Simulate startup CLI overrides: --lang en --theme catppuccin_mocha
    state.lang_override = Some(TuiLanguage::En);
    state.theme_override = true;
    state.history_entries = vec![SessionHistoryEntry {
        format: 1,
        session_id: "hist-1".into(),
        workspace: "ws".into(),
        role: Role::L3,
        engine: "demo".into(),
        adapter: anulus_core::ProtocolKind::Acp,
        external_session_id: None,
        label: None,
        title: "Archived Task".into(),
        model: Some("m1".into()),
        job_id: None,
        task_id: None,
        brief_version: None,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
        status: anulus_core::HistorySessionStatus::Exited,
        has_transcript: false,
    }];
    let mut sync = HostSync::new(env.host.clone(), None);

    // Quick Jump filters across sessions, history, and files.
    settings_actions::open_quick_jump(&sync, &mut state);
    let mut buf = Buffer::empty(Rect::new(0, 0, 156, 42));
    ui::render(&state, &mut buf);
    assert_no_box_chars(&render_buffer_plain(&buf), "quick jump overlay");
    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
        qj.push_char('n');
        qj.push_char('o');
        qj.push_char('t');
        qj.push_char('e');
        assert_eq!(qj.filtered.len(), 1);
    }
    settings_actions::activate_quick_jump(&mut sync, &mut state);
    assert!(
        state
            .inspector
            .selected_file
            .as_deref()
            .is_some_and(|p| p.ends_with("notes.md"))
    );

    // Statistics report + 3 exports using a real persisted ledger event.
    let runs_dir = env.ws_dir().join("runs");
    fs::create_dir_all(&runs_dir).unwrap();
    let mut sample_event = Event::new(
        "local-host".into(),
        "T1".into(),
        Role::L3,
        EventKind::Delivered,
    )
    .unwrap();
    sample_event.job_id = Some("j-1".into());
    sample_event.engine = Some("demo".into());
    sample_event.model = Some("demo-1".into());
    sample_event.model_family = Some("demo-fam".into());
    sample_event.profile = Some("general".into());
    sample_event.duration_sec = Some(42);
    sample_event.reason_code = Some(ReasonCode::Ok);
    sample_event.artifact_version = Some("v1".into());
    sample_event.summary = Some("Done".into());
    sample_event.usage = Some(Usage {
        input_tokens: Some(120),
        output_tokens: Some(40),
        cache_read_tokens: Some(20),
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost_usd: Some(0.12),
        cost_estimated: true,
    });
    append_event(&runs_dir.join("local-host.jsonl"), &sample_event).unwrap();

    settings_actions::open_stats(&sync, &mut state);
    for tab in StatsTab::ALL {
        if let Some(OverlayState::Stats(st)) = &mut state.overlay {
            st.tab = *tab;
        }
        let mut sbuf = Buffer::empty(Rect::new(0, 0, 156, 42));
        ui::render(&state, &mut sbuf);
        assert_no_box_chars(&render_buffer_plain(&sbuf), "stats overlay");
    }
    settings_actions::set_stats_window(&sync, &mut state, StatsWindow::All);
    for fmt in [
        StatsExportFormat::Markdown,
        StatsExportFormat::Csv,
        StatsExportFormat::Json,
    ] {
        settings_actions::export_current_stats(&mut state, fmt);
        let path = match &state.overlay {
            Some(OverlayState::Stats(st)) => st.last_export.clone().expect("export path"),
            _ => panic!("stats overlay missing"),
        };
        assert!(path.is_file());
        let body = fs::read_to_string(&path).unwrap();
        assert!(!body.is_empty());
        if fmt == StatsExportFormat::Json {
            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["overall"]["total_runs"], 1);
            assert_eq!(parsed["overall"]["deliveries"], 1);
        } else if fmt == StatsExportFormat::Markdown {
            assert!(body.contains("demo-fam"));
        } else {
            assert!(body.contains("demo-1"));
        }
        let _ = fs::remove_file(path);
    }

    // Settings: cycling language clears lang_override so reload does not revert to old CLI flag.
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    for tab in SettingsTab::ALL {
        if let Some(OverlayState::Settings(s)) = &mut state.overlay {
            s.tab = *tab;
        }
        let mut cfg_buf = Buffer::empty(Rect::new(0, 0, 156, 42));
        ui::render(&state, &mut cfg_buf);
        assert_no_box_chars(&render_buffer_plain(&cfg_buf), "settings overlay");
    }
    settings_actions::cycle_language(&sync, &mut state);
    assert_eq!(state.lang_override, None);
    let toggled_lang = state.lang;
    settings_actions::reload_after_config_edit(&sync, &mut state);
    assert_eq!(state.lang, toggled_lang);

    // Original comment preserved in config.toml after save.
    let updated_cfg = fs::read_to_string(&env.config_path).unwrap();
    assert!(updated_cfg.contains("# Top comment"));
    assert!(updated_cfg.contains("# TUI settings comment"));
    assert!(updated_cfg.contains("# inline lang"));

    // Custom theme creation + live apply.
    settings_actions::open_custom_theme_editor(&mut state);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(ed) = &mut s.custom_theme_editor
    {
        ed.fields[0].1 = "#101218".into();
        ed.fields[4].1 = "#ff9900".into();
    }
    settings_actions::save_custom_theme(&sync, &mut state);
    assert!(env.root.join("themes/custom.toml").is_file());
    assert_eq!(state.theme_spec, "custom");
    assert!(!state.theme_override);
    assert_eq!(
        state.theme.base,
        ratatui_core::style::Color::Rgb(0x10, 0x12, 0x18)
    );
}

#[test]
fn slow_tool_probe_does_not_block_ui_input() {
    let env = TestHostEnv::new("");
    let slow_script = env.root.join("slow_probe.sh");
    fs::write(
        &slow_script,
        "#!/bin/sh\nsleep 0.4\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"agentInfo\":{\"name\":\"SlowMock\",\"version\":\"1.0\"}}}\\n'\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&slow_script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&slow_script, perms).unwrap();

    let cfg_path = env.root.join("slow_config.toml");
    fs::write(
        &cfg_path,
        format!(
            "[level1]\nid = \"ws\"\npath = \"ws\"\n[engines.slow]\nprogram = \"{}\"\nprotocol = \"acp\"\n[profiles]\ngeneral = [{{ engine = \"slow\" }}]\nverify = [{{ engine = \"slow\" }}]\n",
            slow_script.display()
        ),
    )
    .unwrap();
    let cfg = Config::load(&cfg_path, &env.root).unwrap();
    let host = Arc::new(
        AnulusHost::new(
            cfg,
            HostOptions::new(
                "local-host",
                PathBuf::from("/bin/echo"),
                env.root.join("skills"),
            )
            .with_data_dir(env.data_dir.clone()),
        )
        .unwrap(),
    );
    let mut sync = HostSync::new(host, None);
    let mut state = env.make_state();
    state.config_path = Some(cfg_path);
    let (tx, rx) = mpsc::channel();
    state.probe_tx = Some(tx);

    settings_actions::open_settings(&sync, &mut state, SettingsTab::Tools);
    let started = Instant::now();
    settings_actions::trigger_tool_probe(&sync, &mut state, "slow".into());
    assert!(
        started.elapsed() < Duration::from_millis(120),
        "probe blocked caller for {:?}",
        started.elapsed()
    );
    // Input remains responsive while probing.
    assert!(input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)
    ));
    let msg = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("probe result");
    settings_actions::apply_probe_result(&mut state, msg);
    if let Some(OverlayState::Settings(s)) = &state.overlay {
        let row = s.tools.iter().find(|r| r.id == "slow").unwrap();
        assert!(
            matches!(row.probe, ProbeStatus::Ok { .. } | ProbeStatus::Failed(_)),
            "expected completed probe state, got {:?}",
            row.probe
        );
    }
}

#[test]
fn kitty_diagram_renders_png_atomic_apc_zero_idle_lru_and_ascii_fallback() {
    let dumb = TerminalMode::new(false, true);
    let no_color = TerminalMode::new(true, false);
    let color = TerminalMode::new(false, false);

    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, dumb, false, |_| Some("1".into())),
        EffectiveProtocol::Ascii
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, no_color, false, |k| {
            (k == "KITTY_WINDOW_ID").then(|| "42".into())
        }),
        EffectiveProtocol::KittyUnicode
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, color, false, |k| match k {
            "KITTY_WINDOW_ID" => Some("42".into()),
            "TMUX" => Some("/tmp/tmux-1000/default,1,0".into()),
            _ => None,
        }),
        EffectiveProtocol::Ascii
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::KittyUnicode, color, false, |k| {
            (k == "TMUX").then(|| "/tmp/tmux-1000/default,1,0".into())
        }),
        EffectiveProtocol::KittyUnicode
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::KittyUnicode, color, true, |_| None),
        EffectiveProtocol::Ascii
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, color, false, |k| {
            (k == "KITTY_WINDOW_ID").then(|| "42".into())
        }),
        EffectiveProtocol::KittyUnicode
    );
    assert_eq!(
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, color, false, |k| {
            (k == "SSH_CONNECTION").then(|| "1 2 3 4".into())
        }),
        EffectiveProtocol::Ascii
    );

    let cache = DiagramCache::new();
    let theme = preset_by_name("catppuccin_mocha").unwrap();
    let flowchart = "flowchart LR\n  A[Start] --> B[Build]\n  B --> C[Ship]";
    let sequence = "sequenceDiagram\n  Client->>Server: Request\n  Server-->>Client: Response";

    let flow_asset = cache
        .render_graphics(flowchart, 64, DEFAULT_CELL_PX, &theme)
        .expect("flowchart PNG");
    let seq_asset = cache
        .render_graphics(sequence, 64, DEFAULT_CELL_PX, &theme)
        .expect("sequence PNG");
    for asset in [&flow_asset, &seq_asset] {
        assert!(asset.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(asset.cols >= 1 && asset.rows >= 1);
    }

    // ASCII frameless fallback contains structured arrows and zero forbidden box chars.
    let flow_ascii = render_ascii_diagram(flowchart).unwrap().join("\n");
    assert!(flow_ascii.contains("──>") || flow_ascii.contains("-->"));
    assert!(flow_ascii.contains("Start"));
    assert_no_box_chars(&flow_ascii, "ascii flowchart");

    let seq_ascii = render_ascii_diagram(sequence).unwrap().join("\n");
    assert!(seq_ascii.contains("Client"));
    assert!(seq_ascii.contains("Server"));
    assert_no_box_chars(&seq_ascii, "ascii sequence");

    // Kitty graphics mode inside single DEC 2026 commit + strictly 0 idle bytes on unchanged frame.
    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    state.effective_protocol = EffectiveProtocol::KittyUnicode;
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: format!("```mermaid\n{flowchart}\n```\n\n```mermaid\n{sequence}\n```"),
        }));

    let mut out = Vec::new();
    let mut writer = FrameWriter::new(&mut out, TerminalMode::new(false, false));
    let mut buf = Buffer::empty(Rect::new(0, 0, 140, 40));
    ui::render(&state, &mut buf);
    let pending_apc = state.image_registry.lock().unwrap().take_pending_apc();
    let apc_str = String::from_utf8_lossy(&pending_apc);
    assert!(apc_str.contains("\x1b_Ga=T,f=100,t=d,U=1,q=2,"));

    let first_bytes = writer
        .present_with_graphics(&buf, None, &pending_apc, Some(CursorShape::Default))
        .unwrap();
    assert!(first_bytes > 0);
    let raw = String::from_utf8_lossy(writer.into_inner().as_ref()).to_string();
    assert_eq!(
        raw.matches(std::str::from_utf8(SYNC_BEGIN).unwrap())
            .count(),
        1
    );
    assert_eq!(
        raw.matches(std::str::from_utf8(SYNC_END).unwrap()).count(),
        1
    );
    assert!(raw.contains(PLACEHOLDER_CHAR));

    // Re-presenting exact same frame emits strictly 0 bytes.
    let mut out2 = Vec::new();
    let mut writer2 = FrameWriter::new(&mut out2, TerminalMode::new(false, false));
    assert!(
        writer2
            .present_with_graphics(&buf, None, &pending_apc, Some(CursorShape::Default))
            .unwrap()
            > 0
    );
    let next_apc = state.image_registry.lock().unwrap().take_pending_apc();
    assert!(next_apc.is_empty());
    assert_eq!(
        writer2
            .present_with_graphics(&buf, None, &next_apc, Some(CursorShape::Default))
            .unwrap(),
        0
    );

    // ImageRegistry LRU eviction emits a=d,d=I deletion APC.
    let mut reg = ImageRegistry::new(2);
    reg.ensure_uploaded(1, 10, 5, &flow_asset.png_bytes);
    reg.ensure_uploaded(2, 10, 5, &seq_asset.png_bytes);
    let _ = reg.take_pending_apc();
    reg.ensure_uploaded(3, 10, 5, &flow_asset.png_bytes);
    let evicted = String::from_utf8_lossy(&reg.take_pending_apc()).to_string();
    assert!(evicted.contains("\x1b_Ga=d,d=I,i=1,q=2;\x1b\\"));
}

#[test]
fn custom_theme_editor_lossless_toml_edit_cursor_scroll_and_discard_guard() {
    let env = TestHostEnv::new("");
    let themes_dir = env.root.join("themes");
    fs::create_dir_all(&themes_dir).unwrap();
    let custom_path = themes_dir.join("custom.toml");
    fs::write(
        &custom_path,
        r##"# Keep this comment
inherits = "tokyonight_night"

[palette]
bg = "#101218"
crust = "#090a0f"
syn_str = "#9ece6a"

[ui.background]
bg = "#101218"
"##,
    )
    .unwrap();
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    settings_actions::open_custom_theme_editor(&mut state);

    // Move to `bg` row (row 1), edit using cursor Left/Home/Delete/End.
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        let ed = s.custom_theme_editor.as_mut().unwrap();
        ed.select_row(1);
    }
    press(&mut sync, &mut state, KeyCode::Left, KeyModifiers::NONE);
    press(
        &mut sync,
        &mut state,
        KeyCode::Backspace,
        KeyModifiers::NONE,
    );
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('a'),
        KeyModifiers::NONE,
    );
    // First Esc arms discard confirm instead of silently closing.
    press(&mut sync, &mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.as_ref().is_some_and(|e| e.discard_armed)
    ));
    // Ctrl+S saves while preserving [ui.background], crust, syn_str, and comments.
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
    );
    let saved = fs::read_to_string(&custom_path).unwrap();
    assert!(saved.contains("# Keep this comment"), "{saved}");
    assert!(saved.contains("[ui.background]"), "{saved}");
    assert!(saved.contains("crust = \"#090a0f\""), "{saved}");
    assert!(saved.contains("syn_str = \"#9ece6a\""), "{saved}");
    assert!(saved.contains("bg = \"#1012a8\""), "{saved}");

    // Narrow 40x14 editor auto-scrolls selected row into view and registers click hits.
    settings_actions::open_custom_theme_editor(&mut state);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor.as_mut().unwrap().select_row(10);
    }
    let mut buf = Buffer::empty(Rect::new(0, 0, 40, 14));
    let (hits, _) = ui::render(&state, &mut buf);
    let plain = render_buffer_plain(&buf);
    assert!(
        plain.contains("err"),
        "row 10 (err) must scroll into view:\n{plain}"
    );
    let mut saw_field_hit = false;
    for r in 0..14 {
        for c in 0..40 {
            if matches!(
                hits.hit_test(c, r),
                Some(HitAction::SettingsSelectCustomField(10))
            ) {
                saw_field_hit = true;
            }
        }
    }
    assert!(saw_field_hit, "editor field must register click hit");
}

#[test]
fn settings_preserves_cli_overrides_rolls_back_readonly_and_guards_modifiers() {
    use std::os::unix::fs::PermissionsExt;

    let env = TestHostEnv::new("");
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    // Simulate CLI overrides `--lang zh --theme catppuccin_latte --proto ascii`.
    state.lang = TuiLanguage::Zh;
    state.lang_override = Some(TuiLanguage::Zh);
    state.theme_spec = "catppuccin_latte".into();
    state.theme_override = true;
    state.proto = TuiGraphicsProtocol::Ascii;
    state.proto_override = true;

    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    // Changing Keymap must NOT clobber --lang / --theme / --proto overrides in memory or disk.
    settings_actions::cycle_keymap(&sync, &mut state);
    assert_eq!(state.lang, TuiLanguage::Zh);
    assert_eq!(state.lang_override, Some(TuiLanguage::Zh));
    assert_eq!(state.theme_spec, "catppuccin_latte");
    assert!(state.theme_override);
    assert_eq!(state.proto, TuiGraphicsProtocol::Ascii);
    assert!(state.proto_override);
    let disk_after = fs::read_to_string(&env.config_path).unwrap();
    assert!(disk_after.contains("keymap = \"vim\""), "{disk_after}");
    assert!(
        !disk_after.contains("theme = \"catppuccin_latte\""),
        "{disk_after}"
    );

    // Modifier guards: Alt+q must NOT close Settings.
    press(&mut sync, &mut state, KeyCode::Char('q'), KeyModifiers::ALT);
    assert!(matches!(state.overlay, Some(OverlayState::Settings(_))));

    // Routing: Enter on candidate 0 must NOT promote candidate 1.
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tab = SettingsTab::Routing;
        s.routing_profile_idx = 0;
        s.routing_candidate_idx = 0;
    }
    let before_profiles = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.profiles.clone(),
        _ => panic!(),
    };
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    let after_profiles = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.profiles.clone(),
        _ => panic!(),
    };
    assert_eq!(before_profiles, after_profiles);

    // HostSync: `h`/`l` toggles and idle_timeout_sec steps cleanly.
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tab = SettingsTab::HostSync;
        s.selected = 2;
    }
    let before_timeout = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.host_draft.idle_timeout_sec,
        _ => panic!(),
    };
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('l'),
        KeyModifiers::NONE,
    );
    let after_timeout = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.host_draft.idle_timeout_sec,
        _ => panic!(),
    };
    assert_eq!(after_timeout, before_timeout + 10);

    // Tools Probe state persists on AppState across close/reopen (single-flight dedup).
    state
        .tool_probes
        .insert("demo".into(), ProbeStatus::Probing);
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Tools);
    if let Some(OverlayState::Settings(s)) = &state.overlay {
        let demo = s.tools.iter().find(|r| r.id == "demo").unwrap();
        assert!(matches!(demo.probe, ProbeStatus::Probing));
    }

    // Read-only config file fails save and rolls back / preserves memory theme & draft.
    let prev_theme = state.theme_spec.clone();
    let prev_perms = fs::metadata(&env.config_path).unwrap().permissions();
    let mut ro = prev_perms.clone();
    ro.set_mode(0o444);
    fs::set_permissions(&env.config_path, ro).unwrap();
    settings_actions::cycle_theme(&sync, &mut state, true);
    assert_eq!(state.theme_spec, prev_theme);
    // save_custom_theme must NOT write custom.toml when config save fails.
    settings_actions::open_custom_theme_editor(&mut state);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor.as_mut().unwrap().select_row(1);
    }
    settings_actions::save_custom_theme(&sync, &mut state);
    assert!(!env.root.join("themes/custom.toml").exists());
    assert!(matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_some()
    ));
    fs::set_permissions(&env.config_path, prev_perms).unwrap();

    // Stats: Alt+q must NOT close, Ctrl+X must NOT export JSON; scroll is bounded & last_export shown.
    settings_actions::open_stats(&sync, &mut state);
    press(&mut sync, &mut state, KeyCode::Char('q'), KeyModifiers::ALT);
    assert!(matches!(state.overlay, Some(OverlayState::Stats(_))));
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('x'),
        KeyModifiers::CONTROL,
    );
    if let Some(OverlayState::Stats(st)) = &state.overlay {
        assert!(st.last_export.is_none());
    }
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('j'),
        KeyModifiers::NONE,
    );
    if let Some(OverlayState::Stats(st)) = &state.overlay {
        assert_eq!(st.scroll, 0);
    }
    // Consecutive exports do not collide.
    settings_actions::export_current_stats(&mut state, StatsExportFormat::Json);
    let p1 = match &state.overlay {
        Some(OverlayState::Stats(st)) => st.last_export.clone().unwrap(),
        _ => panic!(),
    };
    settings_actions::export_current_stats(&mut state, StatsExportFormat::Json);
    let p2 = match &state.overlay {
        Some(OverlayState::Stats(st)) => st.last_export.clone().unwrap(),
        _ => panic!(),
    };
    assert_ne!(p1, p2);
    let _ = fs::remove_file(p1);
    let _ = fs::remove_file(p2);
}

#[test]
fn quick_jump_commands_navigation_and_overlay_wheel_isolation() {
    let env = TestHostEnv::new("");
    let mut sync = HostSync::new(env.host.clone(), None);
    let mut state = env.make_state();
    // Add long transcript so scrolling has room to move if leaked.
    let tr = state.transcripts.get_mut("s1").unwrap();
    for i in 0..40 {
        tr.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(i + 1),
            text: format!("Line {i}\n"),
        }));
    }
    tr.scroll_from_bottom = 5;

    // Quick Jump contains Command entries + Ctrl+N/P/Home/End + wrap-around.
    settings_actions::open_quick_jump(&sync, &mut state);
    if let Some(OverlayState::QuickJump(qj)) = &state.overlay {
        assert!(
            qj.items
                .iter()
                .any(|i| i.kind == anulus_tui::app::state::QuickJumpKind::Command)
        );
    }
    press(&mut sync, &mut state, KeyCode::Up, KeyModifiers::NONE);
    if let Some(OverlayState::QuickJump(qj)) = &state.overlay {
        assert_eq!(qj.selected, qj.filtered.len() - 1);
    }
    press(&mut sync, &mut state, KeyCode::Home, KeyModifiers::NONE);
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('n'),
        KeyModifiers::CONTROL,
    );
    if let Some(OverlayState::QuickJump(qj)) = &state.overlay {
        assert_eq!(qj.selected, 1);
    }
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('p'),
        KeyModifiers::CONTROL,
    );
    if let Some(OverlayState::QuickJump(qj)) = &state.overlay {
        assert_eq!(qj.selected, 0);
    }

    // Mouse wheel over QuickJump, Settings, and Stats must NOT change transcript scroll_from_bottom.
    let hits = ui::layout::HitMap::default();
    let wheel_up = crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::ScrollUp,
        column: 30,
        row: 12,
        modifiers: KeyModifiers::NONE,
    };
    assert!(input::handle_mouse(&mut sync, &mut state, wheel_up, &hits));
    assert_eq!(state.transcripts["s1"].scroll_from_bottom, 5);

    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    assert!(input::handle_mouse(&mut sync, &mut state, wheel_up, &hits));
    assert_eq!(state.transcripts["s1"].scroll_from_bottom, 5);

    settings_actions::open_stats(&sync, &mut state);
    assert!(input::handle_mouse(&mut sync, &mut state, wheel_up, &hits));
    assert_eq!(state.transcripts["s1"].scroll_from_bottom, 5);
}

#[test]
fn vim_modal_keymap_editing_scrolling_search_and_ex_commands() {
    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    let mut sync = HostSync::new(env.host.clone(), None);

    assert_eq!(state.vim.mode, VimMode::Normal);
    assert_eq!(
        state.vim.cursor_shape(TuiKeymapMode::Vim),
        CursorShape::Block
    );

    // `i` enters Insert, types text, `Esc` returns to Normal.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
    );
    assert_eq!(state.vim.mode, VimMode::Insert);
    assert_eq!(state.vim.cursor_shape(TuiKeymapMode::Vim), CursorShape::Bar);
    for ch in "hello world".chars() {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );
    assert_eq!(state.vim.mode, VimMode::Normal);
    assert_eq!(state.composer.text, "hello world");

    // `0`, `w`, `x`, `u`, `dd`, `u` editing cycle.
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE),
    );
    assert_eq!(state.composer.cursor, 0);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE),
    );
    assert_eq!(state.composer.cursor, 6);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    assert_eq!(state.composer.text, "hello orld");
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE),
    );
    assert_eq!(state.composer.text, "hello world");
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
    );
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
    );
    assert!(state.composer.text.is_empty());
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE),
    );
    assert_eq!(state.composer.text, "hello world");

    // Preview search + `gg` / `G` scrolling + `:w` saving.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("notes.md"));
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Preview;
    state.inspector.mode = PreviewMode::Reading;
    for ch in ['/', 't', 'a', 'r', 'g', 'e', 't'] {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert_eq!(state.inspector.highlight_line, Some(5));

    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
    );
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
    );
    assert_eq!(state.inspector.preview_scroll, 0);
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
    );
    assert!(state.inspector.preview_scroll > 0);

    // `:set`, `:stats`, `:q` ex commands.
    for ch in [':', 's', 'e', 't'] {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert!(matches!(state.overlay, Some(OverlayState::Settings(_))));
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );

    for ch in [':', 'q'] {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert!(state.should_quit);

    // Statusline renders NORMAL indicator in Vim mode.
    state.should_quit = false;
    let mut buf = Buffer::empty(Rect::new(0, 0, 120, 32));
    ui::render(&state, &mut buf);
    assert!(render_buffer_plain(&buf).contains("NORMAL"));
}

#[test]
fn inspector_fifo_symlinks_outside_readonly_and_bfs_index_work() {
    use anulus_tui::app::state::SourceModeToggleError;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    let env = TestHostEnv::new("");
    let ws = env.ws_dir();

    // 1. FIFO open returns readable error in < 200ms without blocking.
    let fifo = ws.join("pipe.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let mut state = env.make_state();
    let start = Instant::now();
    state.inspector.open_file_from_tree(fifo.clone());
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "FIFO open took {:?}",
        start.elapsed()
    );
    assert!(
        state
            .inspector
            .preview_error
            .as_deref()
            .is_some_and(|e| e.to_lowercase().contains("fifo") || e.to_lowercase().contains("pipe")),
        "unexpected FIFO error: {:?}",
        state.inspector.preview_error
    );

    // 2. Directory symlink shows as dir and expands; cyclic symlink terminates safely.
    let sub = ws.join("sub_dir");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("inside.txt"), "INSIDE_OK\n").unwrap();
    let link_dir = ws.join("link_dir");
    symlink(&sub, &link_dir).unwrap();
    let loop_link = sub.join("loop");
    symlink("..", &loop_link).unwrap();

    state.inspector.rebuild_tree();
    let link_row = state
        .inspector
        .tree_rows
        .iter()
        .find(|r| r.name == "link_dir")
        .expect("link_dir must appear");
    assert!(link_row.is_dir, "link_dir must be recognized as directory");
    state.inspector.toggle_dir(link_dir.clone());
    assert!(
        state
            .inspector
            .tree_rows
            .iter()
            .any(|r| r.name == "inside.txt"),
        "expanding link_dir must reveal inside.txt"
    );
    state.inspector.toggle_dir(loop_link.clone());
    assert!(state.inspector.tree_rows.len() <= 1000);

    // 3. Outside file & escaping symlink are unified as forced read-only previews.
    let outside = env.root.join("outside_secret.txt");
    fs::write(&outside, "OUTSIDE_SECRET\n").unwrap();
    let escaping_link = ws.join("outside_link.txt");
    symlink(&outside, &escaping_link).unwrap();

    for target in [&escaping_link, &outside] {
        state.inspector.open_file_from_tree(target.clone());
        assert!(state.inspector.preview_error.is_none());
        assert!(state.inspector.preview_outside_workspace);
        assert!(state.inspector.preview_lines[0].contains("OUTSIDE_SECRET"));
        assert!(!state.inspector.can_edit_source());
        assert_eq!(
            state.inspector.try_toggle_source_mode(),
            Err(SourceModeToggleError::OutsideWorkspace)
        );
        assert!(matches!(
            state.inspector.save_editor(true),
            None | Some(SaveOutcome::Error(_))
        ));
    }

    // 4. Forward BFS index covers a_dir/alpha among 1050 files in z_dir and sets truncation flag.
    let a_dir = ws.join("a_dir");
    let z_dir = ws.join("z_dir");
    fs::create_dir_all(&a_dir).unwrap();
    fs::create_dir_all(&z_dir).unwrap();
    fs::write(a_dir.join("alpha.rs"), "fn alpha() {}\n").unwrap();
    for i in 0..1050 {
        fs::write(z_dir.join(format!("f{i:04}.txt")), "x").unwrap();
    }
    let indexed = state.inspector.collect_file_index(1000);
    assert_eq!(indexed.len(), 1000);
    assert!(state.inspector.file_index_truncated);
    assert!(
        indexed.iter().any(|p| p.ends_with("a_dir/alpha.rs")),
        "BFS must include a_dir/alpha.rs before z_dir exhausts cap"
    );
}

#[test]
fn source_editor_five_protections_toasts_dirty_guards_and_wq_errors() {
    use anulus_tui::app::state::SourceModeToggleError;
    use std::os::unix::fs::symlink;

    let env = TestHostEnv::new("");
    let ws = env.ws_dir();
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);

    // 1. Symlink target preserved (no unlinking).
    let target = ws.join("real_target.txt");
    fs::write(&target, "ORIG\n").unwrap();
    let link = ws.join("sym_file.txt");
    symlink(&target, &link).unwrap();
    state.inspector.open_file_from_tree(link.clone());
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('X');
    assert_eq!(state.inspector.save_editor(false), Some(SaveOutcome::Saved));
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "save must keep symlink intact"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "XORIG\n");

    // 2. CRLF preserved and undo returns dirty == false.
    let crlf = ws.join("crlf.txt");
    fs::write(&crlf, b"line1\r\nline2\r\n").unwrap();
    state.inspector.open_file_from_tree(crlf.clone());
    assert!(state.inspector.toggle_source_mode());
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.insert_char('Z');
    assert!(ed.dirty);
    assert!(ed.undo());
    assert!(!ed.dirty);
    ed.redo();
    assert_eq!(state.inspector.save_editor(false), Some(SaveOutcome::Saved));
    assert_eq!(fs::read(&crlf).unwrap(), b"Zline1\r\nline2\r\n");

    // 3. Trailing blank lines, empty file, and single newline round-trip losslessly.
    for (name, bytes) in [
        ("blank.txt", b"alpha\n\n".as_slice()),
        ("empty.txt", b"".as_slice()),
        ("single_nl.txt", b"\n".as_slice()),
    ] {
        let p = ws.join(name);
        fs::write(&p, bytes).unwrap();
        state.inspector.open_file_from_tree(p.clone());
        assert!(state.inspector.toggle_source_mode());
        assert_eq!(state.inspector.save_editor(false), Some(SaveOutcome::Saved));
        assert_eq!(fs::read(&p).unwrap(), bytes, "mismatch on {name}");
    }

    // 4. 0444 read-only file cannot enter Source or be overwritten by atomic_write_file.
    let ro = ws.join("readonly.txt");
    fs::write(&ro, "RO_ORIG\n").unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o444)).unwrap();
    state.inspector.open_file_from_tree(ro.clone());
    assert!(state.inspector.preview_read_only);
    assert_eq!(
        state.inspector.try_toggle_source_mode(),
        Err(SourceModeToggleError::ReadOnly)
    );
    assert!(
        anulus_tui::app::editor_state::atomic_write_file(&ro, b"CLOBBER\n").is_err(),
        "atomic_write_file must refuse 0444 file"
    );
    assert_eq!(fs::read_to_string(&ro).unwrap(), "RO_ORIG\n");
    state.focus = Focus::Files;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
    );
    assert!(state.toast.is_some());

    // 5. Non-UTF-8 file forbids editing to avoid U+FFFD corruption.
    let latin1 = ws.join("latin1.txt");
    fs::write(&latin1, b"caf\xe9\n").unwrap();
    state.inspector.open_file_from_tree(latin1.clone());
    assert!(state.inspector.preview_non_utf8);
    assert_eq!(
        state.inspector.try_toggle_source_mode(),
        Err(SourceModeToggleError::NonUtf8)
    );
    assert_eq!(fs::read(&latin1).unwrap(), b"caf\xe9\n");

    // 6. >2 MiB truncated file shows explicit Toast on Ctrl+E.
    let big = ws.join("big.txt");
    fs::write(&big, vec![b'a'; 2 * 1024 * 1024 + 64]).unwrap();
    state.inspector.open_file_from_tree(big);
    assert!(state.inspector.preview_truncated);
    state.toast = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
    );
    assert!(state.toast.is_some());

    // 7. Dirty guards on quit (q) and Ctrl+G; remaining guards are covered by the dedicated test below.
    let editable = ws.join("notes.md");
    state.inspector.open_file_from_tree(editable.clone());
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('!');
    assert!(state.inspector.editor_dirty());

    state.focus = Focus::Composer;
    state.composer.clear();
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
    );
    assert!(!state.should_quit);
    assert!(state.toast.is_some());
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
    );
    assert!(state.should_quit);

    // Ctrl+G confirm guard.
    state.should_quit = false;
    state.dirty_confirm = None;
    state.pending_editor = None;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.pending_editor.is_none());
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.pending_editor.is_some());
    state.pending_editor = None;

    // :wq on a read-only target file must surface error toast and remain in Source mode.
    // Target file perms (0o444) are enforced by is_path_writable even when running as
    // root in a container, unlike a read-only parent dir bypassed by CAP_DAC_OVERRIDE.
    let ro_dir = ws.join("ro_dir");
    fs::create_dir_all(&ro_dir).unwrap();
    let ro_dir_file = ro_dir.join("inside.txt");
    fs::write(&ro_dir_file, "HELLO\n").unwrap();
    state.dirty_confirm = None;
    state.inspector.open_file_from_tree(ro_dir_file.clone());
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('!');
    fs::set_permissions(&ro_dir_file, fs::Permissions::from_mode(0o444)).unwrap();
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    state.focus = Focus::Files;
    state.toast = None;
    for ch in [':', 'w', 'q'] {
        input::handle_key(
            &mut sync,
            &mut state,
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
        );
    }
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    fs::set_permissions(&ro_dir_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(state.inspector.mode, PreviewMode::Source);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Action failed")),
        "expected visible error toast from :wq, got {:?}",
        state.toast
    );

    // Manual refresh (`r`) in Files tab picks up newly created file.
    fs::write(ws.join("live_added.txt"), "NEW\n").unwrap();
    state.keymap_mode = TuiKeymapMode::Default;
    state.vim.on_keymap_changed(TuiKeymapMode::Default);
    state.inspector.tab = InspectorTab::Files;
    state.focus = Focus::Files;
    input::handle_key(
        &mut sync,
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
    );
    assert!(
        state
            .inspector
            .tree_rows
            .iter()
            .any(|r| r.name == "live_added.txt")
    );
}

#[test]
fn binary_file_source_toggle_toasts_and_keeps_reading_mode() {
    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);
    let binary = env.ws_dir().join("binary.dat");

    state.inspector.open_file_from_tree(binary.clone());
    assert!(state.inspector.preview_binary);
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert_eq!(state.inspector.tab, InspectorTab::Preview);
    assert!(state.inspector.editor.is_none());

    state.focus = Focus::Files;
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('e'),
        KeyModifiers::NONE,
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Binary file cannot be edited")),
        "expected binary Source toast on e, got {:?}",
        state.toast
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(binary.as_path())
    );
    assert!(state.inspector.editor.is_none());

    state.focus = Focus::Composer;
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('e'),
        KeyModifiers::CONTROL,
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Binary file cannot be edited")),
        "expected binary Source toast on Ctrl+E, got {:?}",
        state.toast
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(state.inspector.editor.is_none());
}

#[test]
fn dirty_edit_guards_cover_ctrl_d_ex_commands_switches_and_reload() {
    let env = TestHostEnv::new("");
    let ws = env.ws_dir();
    let notes = ws.join("notes.md");
    let first_target = ws.join("first_target.txt");
    let second_target = ws.join("second_target.txt");
    fs::write(&first_target, "FIRST\n").unwrap();
    fs::write(&second_target, "SECOND\n").unwrap();
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);

    state.inspector.open_file_from_tree(notes.clone());
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('!');
    assert!(state.inspector.editor_dirty());

    // Ctrl+D detach: first press intercepts, second press exits.
    state.focus = Focus::Composer;
    state.keymap_mode = TuiKeymapMode::Default;
    state.vim.on_keymap_changed(TuiKeymapMode::Default);
    state.dirty_confirm = None;
    state.should_quit = false;
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    );
    assert!(!state.should_quit);
    assert!(state.inspector.editor_dirty());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected Ctrl+D guard toast, got {:?}",
        state.toast
    );
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    );
    assert!(state.should_quit);
    state.should_quit = false;
    state.dirty_confirm = None;

    // Vim `:q` intercepts dirty edits; `:q!` forces quit without saving.
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    state.focus = Focus::Composer;
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char(':'),
        KeyModifiers::NONE,
    );
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('q'),
        KeyModifiers::NONE,
    );
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!state.should_quit);
    assert!(state.inspector.editor_dirty());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected Vim :q guard toast, got {:?}",
        state.toast
    );
    for code in [KeyCode::Char(':'), KeyCode::Char('q'), KeyCode::Char('!')] {
        press(&mut sync, &mut state, code, KeyModifiers::NONE);
    }
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(state.should_quit);
    assert!(state.inspector.editor_dirty());
    state.should_quit = false;
    state.dirty_confirm = None;
    state.keymap_mode = TuiKeymapMode::Default;
    state.vim.on_keymap_changed(TuiKeymapMode::Default);

    // Dirty file switch via tree Enter: first press intercepts, second confirms.
    state.inspector.tab = InspectorTab::Files;
    state.inspector.rebuild_tree();
    let target_idx = state
        .inspector
        .tree_rows
        .iter()
        .position(|row| row.path == first_target)
        .expect("first_target tree row");
    state.inspector.tree_cursor = target_idx;
    state.focus = Focus::Files;
    state.toast = None;
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(notes.as_path())
    );
    assert!(state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected tree switch guard toast, got {:?}",
        state.toast
    );
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(first_target.as_path())
    );
    assert!(!state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_none());
    assert_eq!(state.inspector.mode, PreviewMode::Reading);

    // Dirty file switch via settings_actions::open_inspector_path: same two-step guard.
    state.inspector.open_file_from_tree(notes.clone());
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('?');
    assert!(state.inspector.editor_dirty());
    state.dirty_confirm = None;
    state.toast = None;
    settings_actions::open_inspector_path(&mut state, second_target.clone(), None);
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(notes.as_path())
    );
    assert!(state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected open_inspector_path guard toast, got {:?}",
        state.toast
    );
    settings_actions::open_inspector_path(&mut state, second_target.clone(), None);
    assert_eq!(
        state.inspector.selected_file.as_deref(),
        Some(second_target.as_path())
    );
    assert!(!state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_none());

    // Preview `r`/`F5`: clean state reloads disk content immediately.
    state.inspector.open_file_from_tree(notes.clone());
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    state.focus = Focus::Files;
    state.dirty_confirm = None;

    fs::write(&notes, "DISK_RELOAD_ONE\n").unwrap();
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('r'),
        KeyModifiers::NONE,
    );
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_RELOAD_ONE")),
        "clean r reload must read new disk content: {:?}",
        state.inspector.preview_lines
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("File reloaded")),
        "expected reloaded toast after clean r, got {:?}",
        state.toast
    );

    fs::write(&notes, "DISK_RELOAD_F5\n").unwrap();
    state.toast = None;
    press(&mut sync, &mut state, KeyCode::F(5), KeyModifiers::NONE);
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_RELOAD_F5")),
        "clean F5 reload must read new disk content: {:?}",
        state.inspector.preview_lines
    );
    assert!(!state.inspector.editor_dirty());

    // Dirty Preview reload via `r`: first press intercepts, second confirms and discards edits.
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('!');
    assert!(state.inspector.editor_dirty());
    assert_eq!(
        state.inspector.try_toggle_source_mode(),
        Ok(PreviewMode::Reading)
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(state.inspector.editor_dirty());
    fs::write(&notes, "DISK_AFTER_DIRTY_R\n").unwrap();
    state.toast = None;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('r'),
        KeyModifiers::NONE,
    );
    assert!(state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected dirty r guard toast, got {:?}",
        state.toast
    );
    assert!(
        !state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_AFTER_DIRTY_R")),
        "dirty r must not reload before confirmation"
    );
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('r'),
        KeyModifiers::NONE,
    );
    assert!(!state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_none());
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_AFTER_DIRTY_R")),
        "confirmed dirty r must reload disk content"
    );
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("File reloaded")),
        "expected reloaded toast after confirmed r, got {:?}",
        state.toast
    );

    // Dirty Preview reload via F5: first press intercepts, second confirms and discards edits.
    assert!(state.inspector.toggle_source_mode());
    state.inspector.editor.as_mut().unwrap().insert_char('!');
    assert!(state.inspector.editor_dirty());
    assert_eq!(
        state.inspector.try_toggle_source_mode(),
        Ok(PreviewMode::Reading)
    );
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(state.inspector.editor_dirty());
    fs::write(&notes, "DISK_AFTER_DIRTY_F5\n").unwrap();
    state.toast = None;
    press(&mut sync, &mut state, KeyCode::F(5), KeyModifiers::NONE);
    assert!(state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_some());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("Unsaved edits")),
        "expected dirty F5 guard toast, got {:?}",
        state.toast
    );
    assert!(
        !state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_AFTER_DIRTY_F5")),
        "dirty F5 must not reload before confirmation"
    );
    press(&mut sync, &mut state, KeyCode::F(5), KeyModifiers::NONE);
    assert!(!state.inspector.editor_dirty());
    assert!(state.dirty_confirm.is_none());
    assert_eq!(state.inspector.mode, PreviewMode::Reading);
    assert!(
        state
            .inspector
            .preview_lines
            .iter()
            .any(|line| line.contains("DISK_AFTER_DIRTY_F5")),
        "confirmed dirty F5 must reload disk content"
    );
}

#[test]
fn external_editor_env_probing_precedence_flags_and_no_file_toast() {
    use anulus_tui::app::{actions, external_editor::resolve_editor_with_env};
    use std::ffi::OsStr;

    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let mk = |name: &str, mode: u32| {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
        p
    };
    let ed_tui = mk("tui-ed", 0o755);
    let ed_shared = mk("shared-ed", 0o755);
    let ed_editor = mk("real-editor", 0o755);
    let _ed_nonexec = mk("nonexec-visual", 0o644);
    let _ed_code = mk("code", 0o755);
    let ed_nvim = mk("nvim", 0o755);

    // Invalid $VISUAL (nonexistent or non-executable) falls back to valid $EDITOR.
    let spec = resolve_editor_with_env(
        None,
        None,
        Some("/nonexistent/visual"),
        Some(ed_editor.to_str().unwrap()),
        Some(bin_dir.as_os_str()),
        false,
    )
    .unwrap();
    assert_eq!(spec.program, ed_editor.to_str().unwrap());

    let spec_nonexec = resolve_editor_with_env(
        None,
        None,
        Some("nonexec-visual"),
        Some("real-editor"),
        Some(bin_dir.as_os_str()),
        false,
    )
    .unwrap();
    assert!(spec_nonexec.program.ends_with("real-editor"));

    // [tui].editor overrides shared external_editor and $VISUAL.
    let tui_argv = vec![ed_tui.to_str().unwrap().to_owned()];
    let shared_argv = vec![ed_shared.to_str().unwrap().to_owned()];
    let spec_tui = resolve_editor_with_env(
        Some(&tui_argv),
        Some(&shared_argv),
        Some("real-editor"),
        Some("nvim"),
        Some(bin_dir.as_os_str()),
        true,
    )
    .unwrap();
    assert_eq!(spec_tui.program, ed_tui.to_str().unwrap());

    // Headless env skips GUI-only shared external_editor and falls back to PATH nvim.
    let gui_shared = vec!["code".to_owned()];
    let spec_headless = resolve_editor_with_env(
        None,
        Some(&gui_shared),
        None,
        None,
        Some(bin_dir.as_os_str()),
        false,
    )
    .unwrap();
    assert_eq!(spec_headless.program, ed_nvim.to_str().unwrap());

    // Empty PATH with no valid candidate returns None.
    assert!(
        resolve_editor_with_env(
            None,
            None,
            Some("missing"),
            None,
            Some(OsStr::new("")),
            false
        )
        .is_none()
    );

    // GUI --wait auto-append, micro/kate/subl line args, and leading `-` filename guard.
    assert_eq!(
        build_command_args(
            &EditorSpec {
                program: "code".into(),
                args: Vec::new()
            },
            Path::new("-foo.txt"),
            Some(9)
        ),
        vec!["--wait", "-g", "./-foo.txt:9"]
    );
    assert_eq!(
        build_command_args(
            &EditorSpec {
                program: "zed".into(),
                args: Vec::new()
            },
            Path::new("a.rs"),
            Some(3)
        ),
        vec!["--wait", "-g", "a.rs:3"]
    );
    assert_eq!(
        build_command_args(
            &EditorSpec {
                program: "kate".into(),
                args: Vec::new()
            },
            Path::new("-bar.md"),
            Some(7)
        ),
        vec!["-l", "7", "--", "-bar.md"]
    );
    assert_eq!(
        build_command_args(
            &EditorSpec {
                program: "micro".into(),
                args: Vec::new()
            },
            Path::new("-baz.md"),
            Some(5)
        ),
        vec!["+5", "--", "-baz.md"]
    );
    assert_eq!(
        build_command_args(
            &EditorSpec {
                program: "subl".into(),
                args: Vec::new()
            },
            Path::new("-qux.md"),
            Some(4)
        ),
        vec!["./-qux.md:4"]
    );

    // Ctrl+G with no selected file shows clear toast instead of opening config.toml.
    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    state.inspector.clear_preview();
    state.toast = None;
    actions::request_open_editor(&mut state);
    assert!(state.pending_editor.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Select a file")),
        "got toast: {:?}",
        state.toast
    );

    // Reading mode passes preview_scroll + 1.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("src/lib.rs"));
    state.inspector.preview_scroll = 6;
    actions::request_open_editor(&mut state);
    let launch = state.pending_editor.take().unwrap();
    assert_eq!(launch.line, Some(7));
    assert!(!launch.reload_config);

    // reload_after_config_edit surfaces theme fallback warning.
    let cfg_src = fs::read_to_string(&env.config_path).unwrap();
    fs::write(
        &env.config_path,
        format!("{cfg_src}\n[tui]\ntheme = \"nonexistent_theme_xyz\"\n"),
    )
    .unwrap();
    let sync = HostSync::new(env.host.clone(), None);
    state.theme_override = false;
    state.toast = None;
    settings_actions::reload_after_config_edit(&sync, &mut state);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Theme fallback")),
        "expected theme warning toast, got {:?}",
        state.toast
    );
}

#[test]
fn vim_normal_closure_all_panes_source_scroll_compact_prompt_search_and_cursor() {
    use anulus_core::agent::{
        ApprovalId, ApprovalOption, ApprovalOptionKind, ApprovalRequest, ToolUpdate,
        UserInputField, UserInputFieldKind, UserInputId, UserInputOption, UserInputRequest,
    };
    use anulus_tui::app::state::CompactPane;

    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);
    state.keymap_mode = TuiKeymapMode::Vim;
    state.vim.on_keymap_changed(TuiKeymapMode::Vim);
    state.viewport_cols = 156;
    state.viewport_rows = 36;

    // 1. `:` ex-command works in Sidebar, Stream, and Files tree.
    for focus in [Focus::Sidebar, Focus::Stream, Focus::Files] {
        state.should_quit = false;
        state.inspector.tab = InspectorTab::Files;
        state.focus = focus;
        press(
            &mut sync,
            &mut state,
            KeyCode::Char(':'),
            KeyModifiers::NONE,
        );
        press(
            &mut sync,
            &mut state,
            KeyCode::Char('q'),
            KeyModifiers::NONE,
        );
        press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
        assert!(state.should_quit, ":q must quit from {focus:?}");
    }
    state.should_quit = false;

    // 2. Vim Normal does not swallow pending approval or UserInput form operations.
    state.focus = Focus::Composer;
    let tr = state.transcripts.get_mut("s1").unwrap();
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
        ApprovalRequest {
            id: ApprovalId(55),
            turn: TurnId(1),
            item: None,
            title: Some("Check approval".into()),
            options: vec![ApprovalOption {
                kind: ApprovalOptionKind::AllowOnce,
                label: "Allow".into(),
            }],
        },
    )));
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('y'),
        KeyModifiers::NONE,
    );
    assert!(
        state.transcripts["s1"].pending_approvals.is_empty() || state.toast.as_ref().is_some(),
        "approval hotkey y must be routed, not swallowed by Vim Normal"
    );
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_approvals
        .clear();

    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
            UserInputRequest {
                id: UserInputId(66),
                turn: TurnId(1),
                item: None,
                title: Some("Pick".into()),
                fields: vec![UserInputField {
                    id: "name".into(),
                    header: None,
                    label: "Name".into(),
                    description: None,
                    kind: UserInputFieldKind::Text,
                    required: false,
                    allow_other: false,
                    is_secret: false,
                    options: vec![UserInputOption {
                        value: "x".into(),
                        label: "X".into(),
                        description: None,
                    }],
                    default_values: Vec::new(),
                    default_bool: None,
                    min_items: None,
                    max_items: None,
                }],
            },
        )));
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('h'),
        KeyModifiers::NONE,
    );
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('i'),
        KeyModifiers::NONE,
    );
    assert!(matches!(
        &state.transcripts["s1"].pending_user_inputs[&UserInputId(66)].drafts[0],
        anulus_tui::app::state::FieldDraft::Text { value } if value == "hi"
    ));
    state
        .transcripts
        .get_mut("s1")
        .unwrap()
        .pending_user_inputs
        .clear();

    // 3. Source editing Ctrl+D / Ctrl+U scroll editor (not preview_scroll) and Ctrl+R redoes.
    state
        .inspector
        .open_file_from_tree(env.ws_dir().join("src/lib.rs"));
    assert!(state.inspector.toggle_source_mode());
    state.focus = Focus::Files;
    state.inspector.preview_scroll = 0;
    let ed = state.inspector.editor.as_mut().unwrap();
    ed.cursor_line = 0;
    ed.scroll_y = 0;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    );
    let ed = state.inspector.editor.as_ref().unwrap();
    assert_eq!(ed.cursor_line, 12);
    assert!(ed.scroll_y > 0);
    assert_eq!(state.inspector.preview_scroll, 0);
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    );
    assert_eq!(state.inspector.editor.as_ref().unwrap().cursor_line, 0);

    state.inspector.editor.as_mut().unwrap().insert_char('!');
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('u'),
        KeyModifiers::NONE,
    );
    assert!(!state.inspector.editor.as_ref().unwrap().lines[0].starts_with('!'));
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('r'),
        KeyModifiers::CONTROL,
    );
    assert!(state.inspector.editor.as_ref().unwrap().lines[0].starts_with('!'));

    // 4. Compact mode with areas.center == None renders active Vim prompt on statusline.
    state.viewport_cols = 80;
    state.viewport_rows = 24;
    state.compact_pane = CompactPane::Files;
    state.focus = Focus::Files;
    state.vim.command_input = Some("stats".into());
    let mut cbuf = Buffer::empty(Rect::new(0, 0, 80, 24));
    let (_, cur) = ui::render(&state, &mut cbuf);
    let plain = render_buffer_plain(&cbuf);
    let last_line = plain.lines().last().unwrap_or("");
    assert!(
        last_line.contains(":stats"),
        "statusline missing prompt: {last_line}"
    );
    assert_eq!(cur.map(|(_, y)| y), Some(23));
    state.vim.command_input = None;

    // 5. Stream `/` search locates real row offset across messages, thoughts, and tools.
    state.viewport_cols = 156;
    state.viewport_rows = 30;
    state.focus = Focus::Composer;
    let filler = (1..=45)
        .map(|i| format!("filler line {i}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let tr = state.transcripts.get_mut("s1").unwrap();
    tr.turns.clear();
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::ThoughtDelta {
        turn: TurnId(1),
        item: ItemId(1),
        text: "EARLY_THOUGHT_NEEDLE".into(),
    }));
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::ToolUpdated(
        ToolUpdate {
            turn: TurnId(1),
            item: ItemId(2),
            kind: Some("shell".into()),
            title: Some("run".into()),
            status: Some("ok".into()),
            structured_content: Vec::new(),
            content: vec!["TOOL_TRACE_NEEDLE".into()],
            subagent: None,
        },
    )));
    tr.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
        turn: TurnId(1),
        item: ItemId(3),
        text: format!("{filler}\nBOTTOM_NEEDLE"),
    }));
    for ch in "/EARLY_THOUGHT_NEEDLE".chars() {
        press(&mut sync, &mut state, KeyCode::Char(ch), KeyModifiers::NONE);
    }
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        state.transcripts["s1"].scroll_from_bottom > 10,
        "expected jump near top for thought match, got {}",
        state.transcripts["s1"].scroll_from_bottom
    );
    let thought_scroll = state.transcripts["s1"].scroll_from_bottom;
    for ch in "/NEEDLE".chars() {
        press(&mut sync, &mut state, KeyCode::Char(ch), KeyModifiers::NONE);
    }
    press(&mut sync, &mut state, KeyCode::Enter, KeyModifiers::NONE);
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('n'),
        KeyModifiers::NONE,
    );
    let second_scroll = state.transcripts["s1"].scroll_from_bottom;
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('n'),
        KeyModifiers::NONE,
    );
    let third_scroll = state.transcripts["s1"].scroll_from_bottom;
    assert_ne!(second_scroll, third_scroll);
    press(
        &mut sync,
        &mut state,
        KeyCode::Char('N'),
        KeyModifiers::SHIFT,
    );
    assert_eq!(state.transcripts["s1"].scroll_from_bottom, second_scroll);
    assert!(thought_scroll > 0);

    // 6. Honest CursorShape and statusline badge.
    state.vim.mode = VimMode::Insert;
    for rail in [Focus::Sidebar, Focus::Stream] {
        state.focus = rail;
        assert_ne!(state.effective_cursor_shape(), CursorShape::Bar);
        let mut rbuf = Buffer::empty(Rect::new(0, 0, 120, 30));
        ui::render(&state, &mut rbuf);
        let status = render_buffer_plain(&rbuf)
            .lines()
            .last()
            .unwrap_or("")
            .to_owned();
        assert!(
            !status.contains("INSERT"),
            "rail {rail:?} must not show INSERT: {status}"
        );
    }
    state.focus = Focus::Files;
    state.inspector.tab = InspectorTab::Preview;
    state.inspector.mode = PreviewMode::Reading;
    let mut fbuf = Buffer::empty(Rect::new(0, 0, 120, 30));
    ui::render(&state, &mut fbuf);
    let fstatus = render_buffer_plain(&fbuf)
        .lines()
        .last()
        .unwrap_or("")
        .to_owned();
    assert!(
        !fstatus.contains("INSERT"),
        "Files Reading must not show INSERT: {fstatus}"
    );

    state.vim.command_input = Some("q".into());
    assert_eq!(state.effective_cursor_shape(), CursorShape::Bar);
    state.vim.command_input = None;
    settings_actions::open_quick_jump(&sync, &mut state);
    assert_eq!(state.effective_cursor_shape(), CursorShape::Bar);
    settings_actions::open_settings(&sync, &mut state, SettingsTab::Appearance);
    settings_actions::open_custom_theme_editor(&mut state);
    assert_eq!(state.effective_cursor_shape(), CursorShape::Bar);
}

#[test]
fn federation_multi_peer_picker_cjk_truncation_and_offline_footer_rules() {
    use anulus_core::{FederationOverview, PeerConnectionStatus, PeerTransport};

    let env = TestHostEnv::new("");
    let mut state = env.make_state();
    let mut sync = HostSync::new(env.host.clone(), None);

    // Add a CJK remote proxy session (no `peer:` prefix, resolved via `session_peers`)
    // and a direct federated session (`peer:beta:raw_1`).
    let mut proxy_sess = state.overview.sessions[0].clone();
    proxy_sess.session_id = "proxy_l3_01".into();
    proxy_sess.role = Role::L3;
    proxy_sess.title = Some("联邦测试超长中文标题会话记录".into());
    state.overview.sessions.push(proxy_sess);

    state.federation = FederationOverview {
        peers: vec![
            PeerConnectionStatus {
                peer_id: "alpha".into(),
                transport: PeerTransport::Tls,
                target: "100.64.0.1:7432".into(),
                online: true,
                active_sessions: 1,
                last_error: None,
            },
            PeerConnectionStatus {
                peer_id: "beta".into(),
                transport: PeerTransport::Ssh,
                target: "beta-ssh".into(),
                online: true,
                active_sessions: 0,
                last_error: None,
            },
            PeerConnectionStatus {
                peer_id: "gamma".into(),
                transport: PeerTransport::Tls,
                target: "100.64.0.3:7432".into(),
                online: false,
                active_sessions: 0,
                last_error: Some("connection refused".into()),
            },
        ],
        session_peers: BTreeMap::from([("proxy_l3_01".into(), "alpha".into())]),
        remote_only_workspaces: BTreeMap::new(),
        workspace_online_peers: BTreeMap::from([(
            "ws".into(),
            vec!["alpha".into(), "beta".into(), "gamma".into()],
        )]),
    };

    // session_peer_id resolves both `session_peers` map and `peer:<peer>:<raw>` fallback.
    assert_eq!(state.session_peer_id("s1"), None);
    assert_eq!(state.session_peer_id("proxy_l3_01"), Some("alpha"));
    assert_eq!(state.session_peer_id("peer:beta:raw_1"), Some("beta"));

    // Narrow Dual layout renders CJK remote title with `@alpha` safely and shows offline footer.
    let mut narrow_buf = Buffer::empty(Rect::new(0, 0, 96, 20));
    ui::render(&state, &mut narrow_buf);
    let narrow_plain = render_buffer_plain(&narrow_buf);
    assert_no_box_chars(&narrow_plain, "narrow federation sidebar");
    assert!(
        narrow_plain.contains("@alpha"),
        "expected @alpha tag on CJK remote session:\n{narrow_plain}"
    );
    assert!(
        narrow_plain.contains("gamma offline"),
        "expected offline notice for gamma:\n{narrow_plain}"
    );

    // Short height (< 8 rows for sidebar) suppresses offline footer cleanly.
    let mut short_buf = Buffer::empty(Rect::new(0, 0, 140, 8));
    ui::render(&state, &mut short_buf);
    let short_plain = render_buffer_plain(&short_buf);
    assert!(
        !short_plain.contains("gamma offline"),
        "short sidebar (< 8 rows) must not show offline footer:\n{short_plain}"
    );

    // `N` on `ws` opens multi-peer picker listing ONLY online peers (`@alpha`, `@beta`), hiding offline `gamma`.
    state.focus = Focus::Sidebar;
    state.sidebar_selected = 0;
    assert!(press(
        &mut sync,
        &mut state,
        KeyCode::Char('N'),
        KeyModifiers::SHIFT,
    ));
    let picker = state
        .remote_peer_picker
        .as_ref()
        .expect("multi-peer picker must open");
    assert_eq!(picker.peers, vec!["alpha", "beta"]);
    assert_eq!(picker.selected, 0);

    let mut pick_buf = Buffer::empty(Rect::new(0, 0, 140, 32));
    let (pick_hits, _) = ui::render(&state, &mut pick_buf);
    let pick_plain = render_buffer_plain(&pick_buf);
    assert_no_box_chars(&pick_plain, "remote peer picker");
    assert!(pick_plain.contains("Select Remote Host"), "{pick_plain}");
    assert!(pick_plain.contains("@alpha"), "{pick_plain}");
    assert!(pick_plain.contains("@beta"), "{pick_plain}");
    assert!(
        !pick_plain.contains("@gamma"),
        "offline peer gamma must be hidden from picker:\n{pick_plain}"
    );
    assert!(
        (0..pick_buf.area.height).any(|y| (0..pick_buf.area.width)
            .any(|x| matches!(pick_hits.hit_test(x, y), Some(HitAction::PickRemotePeer(1))))),
        "expected PickRemotePeer(1) hit region"
    );

    // Arrow navigation and Esc dismissal.
    press(&mut sync, &mut state, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(state.remote_peer_picker.as_ref().unwrap().selected, 1);
    press(&mut sync, &mut state, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(state.remote_peer_picker.as_ref().unwrap().selected, 0);
    press(&mut sync, &mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(state.remote_peer_picker.is_none());

    // When all peers become online, offline footer disappears completely.
    state.federation.peers[2].online = true;
    let mut online_buf = Buffer::empty(Rect::new(0, 0, 140, 24));
    ui::render(&state, &mut online_buf);
    let online_plain = render_buffer_plain(&online_buf);
    assert!(
        !online_plain.contains("offline · reconnecting"),
        "offline footer must vanish when all peers are online:\n{online_plain}"
    );
}
