use crate::{
    Options,
    i18n::{Key, Locale, LocaleGuard, text},
    location::Location,
    tests::run_on_test_gtk,
    worker,
};
use anulus_core::{
    AnulusHost, Config, Role, WorkspaceOverview,
    daemon::{
        DaemonServeOptions, MAX_REMOTE_FILE_BYTES, pair_client, query_status, serve_daemon,
        stop_daemon,
    },
    format_peer_session_id,
    orchestrator::{HostOptions, SessionRequest},
};
use gtk4::{glib, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

fn pump_until(label: &str, timeout: Duration, mut ready: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        context.iteration(false);
        thread::sleep(Duration::from_millis(5));
    }
}

fn collect_labels(root: &gtk4::Widget, out: &mut Vec<String>) {
    if let Ok(label) = root.clone().downcast::<gtk4::Label>() {
        out.push(label.text().to_string());
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_labels(&next, out);
        child = next.next_sibling();
    }
}

fn collect_buttons(root: &gtk4::Widget, out: &mut Vec<gtk4::Button>) {
    if let Ok(btn) = root.clone().downcast::<gtk4::Button>() {
        out.push(btn);
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_buttons(&next, out);
        child = next.next_sibling();
    }
}

fn collect_widgets_with_class(root: &gtk4::Widget, css_class: &str, out: &mut Vec<gtk4::Widget>) {
    if root.has_css_class(css_class) {
        out.push(root.clone());
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_widgets_with_class(&next, css_class, out);
        child = next.next_sibling();
    }
}

fn collect_menu_items(model: &gtk4::gio::MenuModel, out: &mut Vec<(String, String)>) {
    for i in 0..model.n_items() {
        let action = model
            .item_attribute_value(i, "action", None)
            .and_then(|v| v.str().map(str::to_owned))
            .unwrap_or_default();
        let label = model
            .item_attribute_value(i, "label", None)
            .and_then(|v| v.str().map(str::to_owned))
            .unwrap_or_default();
        if !action.is_empty() || !label.is_empty() {
            out.push((action, label));
        }
        if let Some(section) = model.item_link(i, "section") {
            collect_menu_items(&section, out);
        }
        if let Some(submenu) = model.item_link(i, "submenu") {
            collect_menu_items(&submenu, out);
        }
    }
}

fn has_menu_action(popover: &gtk4::PopoverMenu, prefix: &str, action_name: &str) -> bool {
    let Some(model) = popover.menu_model() else {
        return false;
    };
    let mut items = Vec::new();
    collect_menu_items(&model, &mut items);
    let expected = format!("{prefix}.{action_name}");
    items.iter().any(|(action, _)| action == &expected)
}

fn write_mock_engine(root: &Path) -> (PathBuf, PathBuf) {
    let cred_dir = root.join("creds");
    fs::create_dir_all(&cred_dir).unwrap();
    let mock = root.join("mock_protocol_engine.py");
    fs::write(
        &mock,
        include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
            .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
    )
    .unwrap();
    (mock, cred_dir)
}

struct LoopbackTlsDaemon {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
    dev_dir: PathBuf,
    listen_addr: String,
    cert_sha256: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackTlsDaemon {
    fn start(host_id: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let l1_dir = root.join("l1");
        let dev_dir = root.join("dev");
        let remote_only_dir = root.join("remote_only_ws");
        let repo_dir = root.join("repo");
        let data_dir = root.join("data");
        let skills_dir = root.join("skills");
        for dir in [
            &l1_dir,
            &dev_dir,
            &remote_only_dir,
            &repo_dir,
            &data_dir,
            &skills_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let (mock, cred_dir) = write_mock_engine(&root);
        let config_path = root.join("config.toml");
        let config_toml = format!(
            r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "dev"
path = "dev"

[[level2]]
id = "remote_only_ws"
path = "remote_only_ws"

[[level3]]
id = "repo"
path = "repo"
level2 = "dev"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {cred_dir:?}]
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"
id = "{host_id}"

[host.network]
enabled = true
listen = "127.0.0.1:0"
"#
        );
        fs::write(&config_path, config_toml).unwrap();
        let config = Config::load(&config_path, &root).unwrap();
        let options =
            HostOptions::new(host_id, PathBuf::from("/usr/bin/false"), skills_dir.clone())
                .with_data_dir(data_dir.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let cfg_path_thread = config_path.clone();
        let root_thread = root.clone();
        let handle = thread::spawn(move || {
            let _ = serve_daemon(
                DaemonServeOptions {
                    config_path: cfg_path_thread,
                    home_dir: root_thread,
                    config,
                    options,
                    idle_timeout: Duration::from_secs(60),
                },
                || stop_flag.load(Ordering::Acquire),
            );
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let status = loop {
            if let Ok(status) = query_status(&config_path, &data_dir)
                && status.running
            {
                break status;
            }
            assert!(Instant::now() < deadline, "loopback daemon did not start");
            thread::sleep(Duration::from_millis(15));
        };
        let listen_addr = status.tls_listen_addr.expect("TLS listen address");
        let cert_sha256 = status.tls_cert_sha256.expect("TLS cert sha256");
        Self {
            _tmp: tmp,
            root,
            config_path,
            data_dir,
            skills_dir,
            dev_dir,
            listen_addr,
            cert_sha256,
            stop,
            handle: Some(handle),
        }
    }

    fn pair(&self, label: &str) -> String {
        let config = Config::load(&self.config_path, &self.root).unwrap();
        let bundle = pair_client(&self.config_path, &config, &self.data_dir, "node", label)
            .expect("pair loopback client");
        bundle.token
    }

    fn attach_local_shared(&self) -> Arc<AnulusHost> {
        let config = Config::load(&self.config_path, &self.root).unwrap();
        let options = HostOptions::new(
            "local-shared",
            PathBuf::from("/usr/bin/false"),
            self.skills_dir.clone(),
        )
        .with_data_dir(self.data_dir.clone());
        Arc::new(
            AnulusHost::attach_or_spawn(&self.config_path, &self.root, config, options)
                .expect("attach local shared daemon"),
        )
    }
}

impl Drop for LoopbackTlsDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = stop_daemon(&self.config_path, &self.data_dir, Duration::from_secs(5));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_local_config(
    root: &Path,
    data_dir: &Path,
    peers: &[(&str, &str, &str, &str)],
    tls_enabled: bool,
) -> PathBuf {
    let l1_dir = root.join("l1");
    let dev_dir = root.join("dev");
    fs::create_dir_all(&l1_dir).unwrap();
    fs::create_dir_all(&dev_dir).unwrap();
    fs::create_dir_all(data_dir).unwrap();
    let (mock, cred_dir) = write_mock_engine(root);
    let config_path = root.join("config.toml");
    let mut peer_sections = String::new();
    for (peer_id, listen, cert_sha256, token) in peers {
        let token_dir = data_dir.join("daemon/peer-tokens");
        fs::create_dir_all(&token_dir).unwrap();
        let token_path = token_dir.join(format!("{peer_id}.token"));
        fs::write(&token_path, token).unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        peer_sections.push_str(&format!(
            r#"
[peers.{peer_id}]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_sha256}"
token_file = "daemon/peer-tokens/{peer_id}.token"
"#
        ));
    }
    let config_toml = format!(
        r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "dev"
path = "dev"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {cred_dir:?}]
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = false
id = "local-ui"

[host.network]
enabled = {tls_enabled}
listen = "127.0.0.1:0"
{peer_sections}
"#
    );
    fs::write(&config_path, config_toml).unwrap();
    config_path
}

fn new_test_app(suffix: &str) -> adw::Application {
    let app = adw::Application::builder()
        .application_id(format!("io.github.groundgrounder.Anulus.TestFed{suffix}"))
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gtk4::gio::Cancellable::NONE).unwrap();
    app
}

fn unused_loopback_addr() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().unwrap();
    drop(listener);
    addr.to_string()
}

fn test_data_dir(fallback_home: &Path) -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(|p| PathBuf::from(p).join("anulus"))
        .unwrap_or_else(|| fallback_home.join("data"))
}

#[test]
fn federation_unified_tree_mixed_sessions_context_menu_and_right_pane_switching() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        let remote = LoopbackTlsDaemon::start("remote-node");
        let token = remote.pair("gtk-unified-test");

        // Populate remote `dev` workspace files for read-only inspection.
        let docs_dir = remote.dev_dir.join("docs");
        let src_dir = remote.dev_dir.join("src");
        fs::create_dir_all(&docs_dir).unwrap();
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(docs_dir.join("guide.md"), "# Remote Guide\n\nHello peer.\n").unwrap();
        fs::write(src_dir.join("main.rs"), "fn main() { let x = 42; }\n").unwrap();
        fs::write(remote.dev_dir.join("blob.bin"), b"\x00\xff\x01\x02").unwrap();
        let mut big_content = String::with_capacity(MAX_REMOTE_FILE_BYTES + 256);
        while big_content.len() < MAX_REMOTE_FILE_BYTES + 256 {
            big_content
                .push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n");
        }
        fs::write(remote.dev_dir.join("big.txt"), big_content.as_bytes()).unwrap();

        // Open a live session on the remote daemon in shared workspace `dev`.
        let remote_shared = remote.attach_local_shared();
        let mut remote_req = SessionRequest::new(Role::L2Interactive, "dev", "general");
        remote_req.label = Some("remote-dev-session".to_owned());
        let remote_raw_id = remote_shared
            .open_session(remote_req)
            .expect("open session on remote daemon");
        let remote_unified_id = format_peer_session_id("remote_peer", &remote_raw_id);

        // Local host configured with `[peers.remote_peer]` + local files in `dev`.
        let local_tmp = tempfile::tempdir().unwrap();
        let local_home = local_tmp.path().canonicalize().unwrap();
        let local_data = test_data_dir(&local_home);
        let local_config = write_local_config(
            &local_home,
            &local_data,
            &[(
                "remote_peer",
                &remote.listen_addr,
                &remote.cert_sha256,
                &token,
            )],
            false,
        );
        let local_dev_doc = local_home.join("dev/local_after_switch.md");
        fs::write(&local_dev_doc, "# Local Doc\n\ninitial body\n").unwrap();

        let app = new_test_app("Unified");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: local_config,
                home: local_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();

        // Wait until federation polls `remote_peer` online and merges remote sessions + remote_only_ws.
        pump_until("federated overview ready", Duration::from_secs(10), || {
            let fed = window.test_federation_overview();
            let peer_online = fed
                .peers
                .iter()
                .any(|p| p.peer_id == "remote_peer" && p.online);
            let has_remote_session = window.test_overview().is_some_and(|ov| {
                ov.sessions
                    .iter()
                    .any(|s| s.session_id == remote_unified_id)
                    && ov.workspaces.iter().any(|ws| ws.id == "remote_only_ws")
            });
            peer_online && has_remote_session
        });

        // Open a local session in shared workspace `dev` in the exact same host.
        let local_session_id = Arc::new(std::sync::Mutex::new(None::<String>));
        let local_session_out = local_session_id.clone();
        window.worker.call::<worker::Outcome<String>>(
            |state| {
                let mut req = SessionRequest::new(Role::L2Interactive, "dev", "general");
                req.label = Some("local-dev-session".to_owned());
                state
                    .host()?
                    .open_session(req)
                    .map_err(|error| state.error(error))
            },
            move |res| {
                *local_session_out.lock().unwrap() = Some(res.expect("open local dev session"));
            },
        );
        pump_until(
            "local session appears in unified tree",
            Duration::from_secs(8),
            || {
                let Some(local_id) = local_session_id.lock().unwrap().clone() else {
                    return false;
                };
                window.test_overview().is_some_and(|ov| {
                    ov.sessions.iter().any(|s| s.session_id == local_id)
                        && ov
                            .sessions
                            .iter()
                            .any(|s| s.session_id == remote_unified_id)
                })
            },
        );
        let local_dev_id = local_session_id.lock().unwrap().clone().unwrap();

        // 1. Verify NO global host switcher exists, offline strip is hidden while online,
        //    and unified sidebar renders local (no @tag) + remote (@remote_peer plain text)
        //    + remote-only workspace (@remote_peer plain text).
        let mut switcher_widgets = Vec::new();
        collect_widgets_with_class(
            window.widget.upcast_ref(),
            "host-switcher-bar",
            &mut switcher_widgets,
        );
        assert!(
            switcher_widgets.is_empty(),
            "top global host switcher must be removed"
        );
        assert!(
            !window.test_peer_offline_strip_visible(),
            "offline strip must stay hidden when all configured peers are online"
        );

        let mut session_rows = Vec::new();
        collect_widgets_with_class(window.tree.upcast_ref(), "session-row", &mut session_rows);
        let mut saw_local_row = false;
        let mut saw_remote_row = false;
        for row in &session_rows {
            let mut labels = Vec::new();
            collect_labels(row, &mut labels);
            let mut tags = Vec::new();
            collect_widgets_with_class(row, "peer-tag", &mut tags);
            if labels.iter().any(|l| l == "local-dev-session") {
                saw_local_row = true;
                assert!(
                    tags.is_empty(),
                    "local session must have zero @peer tag, got {labels:?}"
                );
                assert!(
                    !labels.iter().any(|l| l.starts_with('@')),
                    "local session must not show @peer label"
                );
            }
            if labels.iter().any(|l| l == "remote-dev-session") {
                saw_remote_row = true;
                assert_eq!(tags.len(), 1, "remote session must have one .peer-tag");
                let tag_lbl = tags[0].clone().downcast::<gtk4::Label>().unwrap();
                assert_eq!(tag_lbl.text().as_str(), "@remote_peer");
                assert!(tag_lbl.has_css_class("dim-label"));
                assert!(!tag_lbl.has_css_class("status-pill"));
            }
        }
        assert!(saw_local_row, "local session missing from unified tree");
        assert!(saw_remote_row, "remote session missing from unified tree");

        let mut ws_roots = Vec::new();
        collect_widgets_with_class(window.tree.upcast_ref(), "workspace-root", &mut ws_roots);
        let mut saw_remote_only_ws_tag = false;
        for ws_btn in &ws_roots {
            let mut labels = Vec::new();
            collect_labels(ws_btn, &mut labels);
            let mut tags = Vec::new();
            collect_widgets_with_class(ws_btn, "peer-tag", &mut tags);
            if labels.iter().any(|l| l == "dev") {
                assert!(
                    tags.is_empty(),
                    "shared local workspace must not show @peer tag"
                );
            }
            if labels.iter().any(|l| l == "remote_only_ws") {
                saw_remote_only_ws_tag = true;
                assert_eq!(tags.len(), 1);
                let tag_lbl = tags[0].clone().downcast::<gtk4::Label>().unwrap();
                assert_eq!(tag_lbl.text().as_str(), "@remote_peer");
            }
        }
        assert!(
            saw_remote_only_ws_tag,
            "remote_only_ws must display plain-text @remote_peer tag"
        );

        // Browsing a remote-only workspace with no active sessions shows RemoteNoSessionEmpty without touching local disk.
        let remote_only_ws = WorkspaceOverview {
            id: "remote_only_ws".to_owned(),
            path: PathBuf::from("/nonexistent/local/remote-only"),
            role: Role::L2Interactive,
            parent: None,
        };
        window.browse_workspace(&remote_only_ws);
        let editor = window.test_editor().clone();
        assert!(editor.test_is_remote_mode());
        let mut empty_labels = Vec::new();
        collect_labels(editor.test_listing().upcast_ref(), &mut empty_labels);
        assert!(
            empty_labels
                .iter()
                .any(|l| l == text(Key::RemoteNoSessionEmpty)),
            "expected remote no-session empty prompt, got {empty_labels:?}"
        );

        // 2. Workspace right-click remote new session + `+` on remote_only_ws + `+` on local dev.
        let dev_ws = WorkspaceOverview {
            id: "dev".to_owned(),
            path: local_home.join("dev"),
            role: Role::L2Interactive,
            parent: None,
        };
        window.test_show_workspace_context_menu(window.tree.upcast_ref(), dev_ws.clone());
        let ws_popover = window
            .test_workspace_context_popover()
            .expect("workspace context popover should open");
        let mut ws_menu_items = Vec::new();
        collect_menu_items(&ws_popover.menu_model().unwrap(), &mut ws_menu_items);
        let expected_remote_label =
            text(Key::WorkspaceNewSessionOnPeerMenu).replace("{}", "remote_peer");
        assert!(
            ws_menu_items
                .iter()
                .any(|(a, l)| a == "ws-ctx.new-local" && l == text(Key::NewSessionBtn)),
            "expected local new session menu item, got {ws_menu_items:?}"
        );
        assert!(
            ws_menu_items
                .iter()
                .any(|(a, l)| a == "ws-ctx.new-peer-0" && l == &expected_remote_label),
            "expected remote new session menu item, got {ws_menu_items:?}"
        );
        assert!(
            ws_popover
                .activate_action("ws-ctx.new-peer-0", None)
                .is_ok()
        );
        window.dismiss_workspace_context_popover();
        pump_until(
            "remote session created via workspace context menu",
            Duration::from_secs(10),
            || {
                window.test_overview().is_some_and(|ov| {
                    ov.sessions
                        .iter()
                        .filter(|s| {
                            s.workspace == "dev" && s.session_id.starts_with("peer:remote_peer:")
                        })
                        .count()
                        >= 2
                })
            },
        );

        // Clicking `+` on remote_only_ws creates a remote session directly on remote_peer and selects it.
        window.new_session(remote_only_ws);
        pump_until(
            "remote_only_ws session created via +",
            Duration::from_secs(10),
            || {
                let active_is_remote_only = window
                    .active
                    .borrow()
                    .as_deref()
                    .is_some_and(|id| id.starts_with("peer:remote_peer:"));
                let has_ws_session = window.test_overview().is_some_and(|ov| {
                    ov.sessions.iter().any(|s| {
                        s.workspace == "remote_only_ws"
                            && s.session_id.starts_with("peer:remote_peer:")
                    })
                });
                active_is_remote_only && has_ws_session
            },
        );

        // Clicking `+` on local shared workspace `dev` opens the local New Session dialog directly.
        window.new_session(dev_ws);
        pump_until(
            "local new session dialog opened",
            Duration::from_secs(5),
            || window.widget.visible_dialog().is_some(),
        );
        if let Some(dialog) = window.widget.visible_dialog() {
            let _ = dialog.close();
        }
        pump_until(
            "local new session dialog closed",
            Duration::from_secs(5),
            || window.widget.visible_dialog().is_none(),
        );

        // 3. Seamless per-session right-pane switching: remote read-only -> local read/write.
        window.select(&remote_unified_id);
        pump_until(
            "remote session selected and directory loaded",
            Duration::from_secs(8),
            || {
                let mut labels = Vec::new();
                collect_labels(editor.test_listing().upcast_ref(), &mut labels);
                editor.test_is_remote_mode()
                    && window.test_middle_subtitle().contains("@remote_peer")
                    && labels.iter().any(|l| l == "docs")
                    && labels.iter().any(|l| l == "src")
                    && labels.iter().any(|l| l == "blob.bin")
                    && labels.iter().any(|l| l == "big.txt")
            },
        );

        // Remote context menu omits local-only actions.
        editor.test_open_remote_context_menu("docs/guide.md".to_owned(), false);
        let ctx_pop = editor.test_context_popover().expect("remote context menu");
        assert!(has_menu_action(&ctx_pop, "file-ctx", "copy-relative-path"));
        assert!(has_menu_action(&ctx_pop, "file-ctx", "insert-path"));
        assert!(!has_menu_action(&ctx_pop, "file-ctx", "open-externally"));
        assert!(!has_menu_action(&ctx_pop, "file-ctx", "reveal-in-files"));
        editor.dismiss_context_popover();

        // Unmappable local path must never read local disk.
        editor.open(Location {
            path: PathBuf::from("/etc/passwd"),
            line: None,
            col: None,
        });
        assert_eq!(editor.test_remote_rel_path(), None);

        // Preview remote Markdown.
        editor.open_remote("docs/guide.md".to_owned(), None, None);
        pump_until("remote markdown opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("docs/guide.md")
                && editor.test_mode_stack_name().as_deref() == Some("preview")
        });
        assert!(!editor.test_mode_toggle_visible());
        assert!(!editor.test_save_visible());
        assert!(!editor.test_reveal_visible());
        assert!(!editor.test_external_visible());
        assert!(editor.test_list_button_visible());
        assert!(editor.test_is_read_only());
        assert!(!editor.test_remote_truncated_visible());
        assert_eq!(editor.test_header_title(), "guide.md");
        assert!(editor.test_header_subtitle().contains("@remote_peer"));
        editor.toggle_mode();
        assert_eq!(editor.test_mode_stack_name().as_deref(), Some("preview"));

        // Preview remote code.
        editor.open_remote("src/main.rs".to_owned(), None, None);
        pump_until("remote source opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("src/main.rs")
                && editor.test_mode_stack_name().as_deref() == Some("source")
        });
        assert!(editor.test_value().contains("fn main()"));
        assert!(editor.test_is_read_only());
        assert!(!editor.test_mode_toggle_visible());
        assert!(!editor.test_save_visible());
        assert!(!editor.test_reveal_visible());
        assert!(!editor.test_external_visible());

        // Preview remote binary.
        editor.open_remote("blob.bin".to_owned(), None, None);
        pump_until("remote binary opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("blob.bin")
                && editor.test_mode_stack_name().as_deref() == Some("nontext")
        });
        assert!(!editor.test_external_visible());
        assert!(!editor.test_reveal_visible());

        // Preview remote > 2 MB truncated text.
        editor.open_remote("big.txt".to_owned(), None, None);
        pump_until("remote truncated opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("big.txt")
                && editor.test_remote_truncated_visible()
        });
        assert_eq!(editor.test_value().len(), MAX_REMOTE_FILE_BYTES);
        assert!(editor.test_is_read_only());

        // Click local session in the SAME tree -> right pane immediately restores local R/W mode.
        window.select(&local_dev_id);
        pump_until(
            "local session selected and local mode restored",
            Duration::from_secs(8),
            || {
                !editor.test_is_remote_mode()
                    && !window.test_middle_subtitle().contains("@remote_peer")
            },
        );
        editor.open(Location {
            path: local_dev_doc.clone(),
            line: None,
            col: None,
        });
        pump_until("local markdown file loaded", Duration::from_secs(5), || {
            editor.test_document_path().as_deref() == Some(local_dev_doc.as_path())
                && editor.test_view_mode() == crate::editor::ViewMode::Preview
        });
        assert!(!editor.test_is_remote_mode());
        assert!(!editor.test_is_read_only());
        assert!(editor.test_mode_toggle_visible());
        assert!(editor.test_reveal_visible());
        editor.toggle_mode();
        pump_until("local source mode active", Duration::from_secs(5), || {
            editor.test_view_mode() == crate::editor::ViewMode::Source
        });
        let edited_local = "# Local Doc\n\nedited after switching from remote session\n";
        editor.test_set_buffer_text(edited_local);
        let local_saved = Arc::new(AtomicBool::new(false));
        let local_saved_cb = local_saved.clone();
        editor.save_with_callback(move |ok| {
            assert!(ok, "local save failed");
            local_saved_cb.store(true, Ordering::Release);
        });
        pump_until("local file saved to disk", Duration::from_secs(5), || {
            local_saved.load(Ordering::Acquire)
        });
        assert_eq!(fs::read_to_string(&local_dev_doc).unwrap(), edited_local);
        assert!(!editor.is_dirty());

        // Clean up remote sessions before teardown.
        if let Ok(ov) = remote_shared.overview_status() {
            for s in ov.sessions {
                let _ = remote_shared.kill_session(&s.session_id);
            }
        }
        drop(remote_shared);
        window.widget.close();
        window.test_shutdown(&app);
    });
}

#[test]
fn federation_offline_strip_context_menu_and_settings_remote_peers() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);

        // Phase A: no `[peers.*]` configured -> offline strip hidden & Remote Peers group hidden.
        {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path().canonicalize().unwrap();
            let data_dir = test_data_dir(&home);
            let config_path = write_local_config(&home, &data_dir, &[], false);
            let app = new_test_app("NoPeers");
            let window = crate::window::Window::new(
                &app,
                Options {
                    config: config_path,
                    home,
                    color: adw::ColorScheme::Default,
                },
            );
            window.widget.present();
            pump_until("no-peer window ready", Duration::from_secs(5), || {
                window.test_overview().is_some()
            });
            assert!(!window.test_peer_offline_strip_visible());

            crate::settings::open(&window);
            pump_until("no-peer settings opened", Duration::from_secs(5), || {
                window.test_settings_controller().is_some()
            });
            let ctrl = window.test_settings_controller().unwrap();
            assert!(!ctrl.remote_peers_group_visible());
            assert!(ctrl.pairing_group_visible());
            window.close_settings_dialog();
            pump_until("no-peer settings closed", Duration::from_secs(5), || {
                window.test_settings_controller().is_none()
            });
            window.widget.close();
            window.test_shutdown(&app);
        }

        // Phase B: one online loopback peer + one unreachable offline peer.
        let remote = LoopbackTlsDaemon::start("online-node");
        let online_token = remote.pair("gtk-online");
        let offline_addr = unused_loopback_addr();
        let offline_secret = "super-secret-offline-token-value";
        let dummy_sha = "0".repeat(64);

        let local_tmp = tempfile::tempdir().unwrap();
        let local_home = local_tmp.path().canonicalize().unwrap();
        let local_data = test_data_dir(&local_home);
        let local_config = write_local_config(
            &local_home,
            &local_data,
            &[
                (
                    "online_peer",
                    &remote.listen_addr,
                    &remote.cert_sha256,
                    &online_token,
                ),
                ("offline_peer", &offline_addr, &dummy_sha, offline_secret),
            ],
            false,
        );

        let app = new_test_app("OfflineStrip");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: local_config,
                home: local_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();

        pump_until(
            "online & offline peers reported",
            Duration::from_secs(10),
            || {
                let fed = window.test_federation_overview();
                let has_online = fed
                    .peers
                    .iter()
                    .any(|p| p.peer_id == "online_peer" && p.online);
                let has_offline = fed
                    .peers
                    .iter()
                    .any(|p| p.peer_id == "offline_peer" && !p.online && p.last_error.is_some());
                has_online && has_offline
            },
        );

        // Verify token redaction on offline peer error.
        let fed = window.test_federation_overview();
        for peer in &fed.peers {
            if let Some(err) = peer.last_error.as_deref() {
                assert!(
                    !err.contains(offline_secret),
                    "peer last_error must redact secret token"
                );
            }
        }

        // Left sidebar bottom offline strip is visible and names only the offline peer.
        assert!(window.test_peer_offline_strip_visible());
        let strip_text = window.test_peer_offline_strip_text();
        assert!(
            strip_text.contains("offline_peer"),
            "offline strip should name offline_peer, got {strip_text:?}"
        );
        assert!(
            !strip_text.contains("online_peer"),
            "offline strip must not list online_peer, got {strip_text:?}"
        );

        // Workspace right-click menu lists online_peer but hides offline_peer (zero greyed dead items).
        let dev_ws = WorkspaceOverview {
            id: "dev".to_owned(),
            path: local_home.join("dev"),
            role: Role::L2Interactive,
            parent: None,
        };
        window.test_show_workspace_context_menu(window.tree.upcast_ref(), dev_ws);
        let ws_popover = window
            .test_workspace_context_popover()
            .expect("workspace context popover should open");
        let mut ws_menu_items = Vec::new();
        collect_menu_items(&ws_popover.menu_model().unwrap(), &mut ws_menu_items);
        let expected_online_label =
            text(Key::WorkspaceNewSessionOnPeerMenu).replace("{}", "online_peer");
        assert!(
            ws_menu_items
                .iter()
                .any(|(a, l)| a == "ws-ctx.new-local" && l == text(Key::NewSessionBtn))
        );
        assert!(
            ws_menu_items
                .iter()
                .any(|(_, l)| l == &expected_online_label),
            "expected online_peer in workspace menu, got {ws_menu_items:?}"
        );
        assert!(
            !ws_menu_items
                .iter()
                .any(|(_, l)| l.contains("offline_peer")),
            "offline_peer must be hidden from workspace menu, got {ws_menu_items:?}"
        );
        window.dismiss_workspace_context_popover();

        // Settings shows read-only Remote Peers group with live Online / Offline status,
        // and Paired Clients group stays visible on local host.
        crate::settings::open(&window);
        pump_until(
            "settings opened with remote peers",
            Duration::from_secs(5),
            || window.test_settings_controller().is_some(),
        );
        let ctrl = window.test_settings_controller().unwrap();
        assert!(ctrl.remote_peers_group_visible());
        assert!(ctrl.pairing_group_visible());
        let peers_snapshot = ctrl.remote_peers_snapshot();
        assert!(
            peers_snapshot
                .iter()
                .any(|p| p.peer_id == "online_peer" && p.online)
        );
        assert!(
            peers_snapshot
                .iter()
                .any(|p| p.peer_id == "offline_peer" && !p.online)
        );
        let mut peer_labels = Vec::new();
        collect_labels(ctrl.remote_peers_list().upcast_ref(), &mut peer_labels);
        assert!(peer_labels.iter().any(|l| l == "online_peer"));
        assert!(peer_labels.iter().any(|l| l == "offline_peer"));
        assert!(peer_labels.iter().any(|l| l == text(Key::PeerStatusOnline)));
        assert!(
            peer_labels
                .iter()
                .any(|l| l == text(Key::PeerStatusOffline))
        );

        window.close_settings_dialog();
        pump_until("settings closed", Duration::from_secs(5), || {
            window.test_settings_controller().is_none()
        });
        window.widget.close();
        window.test_shutdown(&app);
    });
}

fn run_pairing_lifecycle(window: &Rc<crate::window::Window>, data_dir: &Path) {
    crate::settings::open(window);
    pump_until("settings opened", Duration::from_secs(5), || {
        window.test_settings_controller().is_some()
    });
    let ctrl = window.test_settings_controller().unwrap();
    assert!(ctrl.pairing_group_visible());

    // 1. Empty name validation error.
    ctrl.set_pairing_label("   ");
    ctrl.click_pairing_create();
    assert!(ctrl.pairing_error_visible());
    assert_eq!(ctrl.pairing_error_text(), text(Key::PairingLabelRequired));
    assert!(!ctrl.pairing_bundle_visible());

    // 2. Generate pairing credentials.
    ctrl.set_pairing_label("phone-one");
    ctrl.click_pairing_create();
    pump_until("pairing bundle generated", Duration::from_secs(5), || {
        ctrl.pairing_bundle_visible() && ctrl.pairing_bundle_token().is_some()
    });
    let token = ctrl.pairing_bundle_token().unwrap();
    let client_id = ctrl.pairing_bundle_client_id().unwrap();
    assert!(!token.is_empty());

    // Debug representation of PairingBundleView must redact plaintext token.
    let bundle_view = worker::PairingBundleView {
        host_id: "h".to_owned(),
        listen: "127.0.0.1:7432".to_owned(),
        cert_sha256: "abc".to_owned(),
        client_id: client_id.clone(),
        label: "phone-one".to_owned(),
        token: token.clone(),
    };
    let debug_str = format!("{bundle_view:?}");
    assert!(!debug_str.contains(&token));
    assert!(debug_str.contains("[redacted]"));

    // clients.json on disk must NOT contain the plaintext token.
    let clients_json = fs::read_to_string(data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_json.contains(&token));
    assert!(clients_json.contains(&client_id));

    // 3. Revoke active client -> hides revoke button & clears one-time bundle.
    ctrl.trigger_revoke_client(client_id.clone());
    pump_until("client revoked", Duration::from_secs(5), || {
        ctrl.pairing_clients_snapshot()
            .iter()
            .any(|c| c.client_id == client_id && c.revoked)
    });
    assert!(!ctrl.pairing_bundle_visible());
    assert!(ctrl.pairing_bundle_token().is_none());
    let mut buttons = Vec::new();
    collect_buttons(ctrl.pairing_clients_list().upcast_ref(), &mut buttons);
    assert!(
        !buttons
            .iter()
            .any(|b| b.label().as_deref() == Some(text(Key::PairingRevokeBtn))),
        "revoked client row must hide revoke button"
    );

    // 4. Generate another client and verify closing dialog clears in-memory token.
    ctrl.set_pairing_label("tablet-two");
    ctrl.click_pairing_create();
    pump_until(
        "second pairing bundle generated",
        Duration::from_secs(5),
        || ctrl.pairing_bundle_visible() && ctrl.pairing_bundle_token().is_some(),
    );
    window.close_settings_dialog();
    pump_until("settings closed", Duration::from_secs(5), || {
        window.test_settings_controller().is_none()
    });
    assert!(ctrl.pairing_bundle_token().is_none());
}

#[test]
fn federation_pairing_lifecycle_local_and_shared_daemon() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        let shared = LoopbackTlsDaemon::start("shared-local");
        let shared_host = shared.attach_local_shared();
        assert!(shared_host.is_remote());
        assert!(!shared_host.is_remote_peer());

        // Phase A: standalone in-process local host (!is_remote() && !is_remote_peer()).
        let standalone_tmp = tempfile::tempdir().unwrap();
        let standalone_home = standalone_tmp.path().canonicalize().unwrap();
        let standalone_data_dir = standalone_home.join("data");
        let standalone_config =
            write_local_config(&standalone_home, &standalone_data_dir, &[], false);
        let app = new_test_app("Pairing");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: standalone_config,
                home: standalone_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();
        pump_until("initial window started", Duration::from_secs(5), || {
            window.test_overview().is_some()
        });
        let standalone_context = Arc::new(AtomicBool::new(false));
        let standalone_context_cb = standalone_context.clone();
        let standalone_home_ctx = standalone_home.clone();
        let standalone_data_ctx = standalone_data_dir.clone();
        let standalone_probe = Arc::new(AtomicBool::new(false));
        let standalone_probe_cb = standalone_probe.clone();
        window.worker.call(
            move |state| {
                let host = state
                    .host
                    .as_deref()
                    .expect("initial window must have an in-process host");
                assert!(!host.is_remote());
                assert!(!host.is_remote_peer());
                standalone_probe_cb.store(true, Ordering::Release);
                state.set_test_federation_context(
                    standalone_home_ctx,
                    Some(standalone_data_ctx),
                    "standalone-local".to_owned(),
                );
            },
            move |()| standalone_context_cb.store(true, Ordering::Release),
        );
        pump_until("standalone context bound", Duration::from_secs(5), || {
            standalone_context.load(Ordering::Acquire)
        });
        assert!(
            standalone_probe.load(Ordering::Acquire),
            "standalone host flags were not verified"
        );
        run_pairing_lifecycle(&window, &standalone_data_dir);

        // Phase B: local shared daemon host (is_remote() && !is_remote_peer()).
        let cfg_path = shared.config_path.clone();
        let home = shared.root.clone();
        let data_dir = shared.data_dir.clone();
        let shared_clone = shared_host.clone();
        let injected = Arc::new(AtomicBool::new(false));
        let injected_cb = injected.clone();
        window.worker.call(
            move |state| {
                state.host = Some(shared_clone);
                state.config_path = cfg_path;
                state.set_test_federation_context(home, Some(data_dir), "shared-local".to_owned());
            },
            move |()| injected_cb.store(true, Ordering::Release),
        );
        pump_until("shared host injected", Duration::from_secs(5), || {
            injected.load(Ordering::Acquire)
        });
        run_pairing_lifecycle(&window, &shared.data_dir);

        drop(shared_host);
        window.widget.close();
        window.test_shutdown(&app);
    });
}
