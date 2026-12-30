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
        resolve_protocol_with_env(TuiGraphicsProtocol::Auto, no_color, false, |_| Some(
            "1".into()
        )),
        EffectiveProtocol::Ascii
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
