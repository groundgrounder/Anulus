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
        Self::start_with_profile(host_id, "general")
    }

    fn start_with_profile(host_id: &str, profile_name: &str) -> Self {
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
{profile_name} = [{{ engine = "example" }}]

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

        // Preview remote Markdown (read-only Preview / Source toggle enabled for previewable text).
        editor.open_remote("docs/guide.md".to_owned(), None, None);
        pump_until("remote markdown opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("docs/guide.md")
                && editor.test_mode_stack_name().as_deref() == Some("preview")
        });
        assert!(editor.test_mode_toggle_visible());
        assert!(!editor.test_save_visible());
        assert!(!editor.test_reveal_visible());
        assert!(!editor.test_external_visible());
        assert!(editor.test_list_button_visible());
        assert!(editor.test_is_read_only());
        assert!(!editor.test_remote_truncated_visible());
        assert_eq!(editor.test_header_title(), "guide.md");
        assert!(editor.test_header_subtitle().contains("@remote_peer"));
        editor.toggle_mode();
        assert_eq!(editor.test_mode_stack_name().as_deref(), Some("source"));
        assert!(editor.test_is_read_only());
        editor.toggle_mode();
        assert_eq!(editor.test_mode_stack_name().as_deref(), Some("preview"));

        // Preview remote code (non-previewable code hides mode toggle).
        editor.open_remote("src/main.rs".to_owned(), None, None);
        pump_until("remote source opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("src/main.rs")
                && editor.test_mode_stack_name().as_deref() == Some("source")
        });
        assert!(!editor.test_mode_toggle_visible());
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

#[test]
fn wave_e_gtk_dirty_guard_async_dir_receipt_report_and_remote_preview() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::En);
        let remote = LoopbackTlsDaemon::start("peer-wave-e-a");
        let token = remote.pair("local-gtk");

        // Create remote nested markdown docs (`docs/guide.md`, `docs/api.md`, `README.md`).
        let remote_docs = remote.dev_dir.join("docs");
        fs::create_dir_all(&remote_docs).unwrap();
        fs::write(
            remote_docs.join("guide.md"),
            "# Remote Guide\n\nSee [API](api.md) and [Root](../README.md).\n",
        )
        .unwrap();
        fs::write(remote_docs.join("api.md"), "# Remote API\n").unwrap();
        fs::write(remote.dev_dir.join("README.md"), "# Remote Root\n").unwrap();

        let remote_host = remote.attach_local_shared();
        let remote_raw_sid = remote_host
            .open_session(SessionRequest::new(Role::L2Interactive, "dev", "general"))
            .unwrap();
        let remote_sid = format_peer_session_id("remote_peer", &remote_raw_sid);

        let local_tmp = tempfile::tempdir().unwrap();
        let local_home = local_tmp.path().canonicalize().unwrap();
        let local_data = test_data_dir(&local_home);
        let local_dev = local_home.join("dev");
        fs::create_dir_all(&local_dev).unwrap();
        let local_note = local_dev.join("draft.txt");
        fs::write(&local_note, "initial local content\n").unwrap();
        let local_report = local_dev.join("receipt-report.md");
        fs::write(&local_report, "# Local Receipt Report\nVerified locally.\n").unwrap();

        let local_cfg = write_local_config(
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
        let app = new_test_app("WaveEDirtyGuard");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: local_cfg,
                home: local_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();

        pump_until(
            "remote session visible in overview",
            Duration::from_secs(10),
            || {
                window.test_overview().is_some_and(|ov| {
                    ov.sessions.iter().any(|s| s.session_id == remote_sid)
                        && ov.workspaces.iter().any(|w| w.id == "remote_only_ws")
                })
            },
        );

        let remote_only_ws = window
            .test_overview()
            .unwrap()
            .workspaces
            .into_iter()
            .find(|w| w.id == "remote_only_ws")
            .unwrap();

        // 1. Open local file and dirty the buffer.
        let editor = window.test_editor().clone();
        editor.set_root(local_dev.clone(), || {});
        editor.open(Location {
            path: local_note.clone(),
            line: None,
            col: None,
        });
        pump_until("local file loaded", Duration::from_secs(5), || {
            !editor.test_is_remote_mode() && editor.test_header_title() == "draft.txt"
        });
        editor.test_set_buffer_text("unsaved edits!");
        assert!(editor.test_is_dirty());

        // 2. Clicking remote-only workspace (WITHOUT session) must guard dirty edits via confirm_discard
        // and must NOT silently discard or switch into remote mode!
        window.browse_workspace(&remote_only_ws);
        pump_until(
            "discard confirmation dialog presented",
            Duration::from_secs(5),
            || window.widget.visible_dialog().is_some(),
        );
        assert!(
            !editor.test_is_remote_mode(),
            "dirty local editor must stay in local mode until user confirms discard"
        );
        assert!(editor.test_is_dirty());
        if let Some(dialog) = window.widget.visible_dialog() {
            let _ = dialog.close();
        }
        pump_until("discard dialog closed", Duration::from_secs(5), || {
            window.widget.visible_dialog().is_none()
        });
        assert!(editor.test_is_dirty());

        // 3. After saving/cleaning, switching to RemoteNoSession bumps tree_revision & root_load_gen
        // so any in-flight local directory read is strictly dropped!
        let rev_before = editor.test_tree_revision();
        let gen_before = editor.test_root_load_gen();
        editor.switch_context(
            crate::editor::EditorContextTarget::LocalRoot(local_dev.clone()),
            || {},
        );
        editor.show_remote_no_session(Some("remote_peer".into()));
        assert!(editor.test_is_remote_mode());
        assert!(editor.test_tree_revision() > rev_before);
        assert!(editor.test_root_load_gen() > gen_before);
        let mut labels = Vec::new();
        collect_labels(editor.widget.upcast_ref(), &mut labels);
        assert!(
            labels.iter().any(|l| l == text(Key::RemoteNoSessionEmpty)),
            "RemoteNoSessionEmpty must remain visible without local dir clobber: {labels:?}"
        );

        // 4. Select remote session, open `docs/guide.md`:
        // verify remote Preview/Source toggle is visible and works read-only,
        // and relative paths resolve from `docs/` parent (`api.md` -> `docs/api.md`, `../README.md` -> `README.md`).
        window.select(&remote_sid);
        pump_until(
            "editor entered remote session",
            Duration::from_secs(5),
            || editor.test_is_remote_mode(),
        );
        editor.open_remote("docs/guide.md".into(), None, None);
        pump_until(
            "remote docs/guide.md loaded",
            Duration::from_secs(5),
            || editor.test_remote_rel_path().as_deref() == Some("docs/guide.md"),
        );
        assert!(
            editor.test_mode_toggle_visible(),
            "remote previewable markdown must expose read-only Preview/Source toggle"
        );
        assert_eq!(editor.test_view_mode(), crate::editor::ViewMode::Preview);
        assert!(!editor.test_save_visible());
        editor.toggle_mode();
        assert_eq!(editor.test_view_mode(), crate::editor::ViewMode::Source);
        editor.toggle_mode();
        assert_eq!(editor.test_view_mode(), crate::editor::ViewMode::Preview);

        let remote_docs_api = remote.dev_dir.join("docs").join("api.md");
        let remote_parent_readme = remote.dev_dir.join("docs").join("../README.md");
        assert_eq!(
            editor
                .test_map_path_to_remote_rel(&remote_docs_api)
                .as_deref(),
            Some("docs/api.md")
        );
        assert_eq!(
            editor
                .test_map_path_to_remote_rel(&remote_parent_readme)
                .as_deref(),
            Some("README.md")
        );

        // 5. While in remote mode, clicking local undelivered receipt "View Report" must exit remote mode,
        // restore local workspace root, and open the LOCAL report file!
        let receipt = anulus_core::UndeliveredReceipt {
            receipt_id: "rcpt-local-1".into(),
            workspace: "dev".into(),
            caller_session_id: "sess-parent".into(),
            job_id: "job-local-1".into(),
            batch_id: None,
            role: Role::L3,
            task_id: "TASK-1".into(),
            brief_version: None,
            status: "delivered".into(),
            reason_code: anulus_core::ReasonCode::Ok,
            engine: "example".into(),
            model: None,
            report_path: Some(local_report.clone()),
            artifact_version: None,
            execution_cwd: local_dev.clone(),
            summary: "local summary".into(),
            envelope: "[ANULUS OUTCOME] status=delivered".into(),
            created_at: serde_json::from_str("\"2027-01-02T00:00:00Z\"").unwrap(),
        };
        window.open_receipt_report(&receipt);
        pump_until(
            "local receipt report opened in local mode",
            Duration::from_secs(5),
            || !editor.test_is_remote_mode() && editor.test_header_title() == "receipt-report.md",
        );
        assert!(!editor.test_is_remote_mode());

        drop(remote_host);
        window.widget.close();
        window.test_shutdown(&app);
    });
}

#[test]
fn wave_e_gtk_remote_profile_adapt_retry_jump_card_initial_draft_and_stream_resubscribe() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::En);
        // Remote peer has ONLY `[profiles] peer_custom = [...]` (NO `"general"` profile!).
        let remote = LoopbackTlsDaemon::start_with_profile("peer-custom-prof", "peer_custom");
        let token = remote.pair("local-gtk");

        let local_tmp = tempfile::tempdir().unwrap();
        let local_home = local_tmp.path().canonicalize().unwrap();
        let local_data = test_data_dir(&local_home);
        let local_cfg = write_local_config(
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

        let app = new_test_app("WaveERemotePeer");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: local_cfg,
                home: local_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();

        pump_until(
            "peer online and remote_only_ws discovered",
            Duration::from_secs(10),
            || {
                window
                    .test_overview()
                    .is_some_and(|ov| ov.workspaces.iter().any(|w| w.id == "remote_only_ws"))
            },
        );

        let remote_only_ws = window
            .test_overview()
            .unwrap()
            .workspaces
            .into_iter()
            .find(|w| w.id == "remote_only_ws")
            .unwrap();

        // 1. `new_session_on_peer` adapts to target peer's `peer_custom` profile (not local `"general"`).
        window.new_session_on_peer(remote_only_ws, "remote_peer".into());
        pump_until(
            "remote session opened with adapted profile",
            Duration::from_secs(10),
            || {
                window.test_overview().is_some_and(|ov| {
                    ov.sessions.iter().any(|s| {
                        s.workspace == "remote_only_ws"
                            && s.session_id.starts_with("peer:remote_peer:")
                    })
                })
            },
        );

        let remote_sid = window
            .test_overview()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| {
                s.workspace == "remote_only_ws" && s.session_id.starts_with("peer:remote_peer:")
            })
            .unwrap()
            .session_id;
        window.select(&remote_sid);
        pump_until(
            "remote session view mounted",
            Duration::from_secs(5),
            || window.test_stage().test_session_view(&remote_sid).is_some(),
        );

        // 2. Single-stream disconnect on live ChatSessionView triggers backoff resubscribe and recovers!
        let view = window.test_stage().test_session_view(&remote_sid).unwrap();
        pump_until(
            "initial event stream active",
            Duration::from_secs(5),
            || view.test_has_poll_source(),
        );
        let gen_before_drop = view.test_sub_generation();
        view.test_simulate_stream_disconnect();
        pump_until(
            "single-stream disconnect auto-resubscribed with incremented generation",
            Duration::from_secs(8),
            || view.test_sub_generation() > gen_before_drop && view.test_has_poll_source(),
        );

        // 3. Remote ChatComposer rejects local FileList drops with toast (never inserts local path).
        let toasts: Rc<std::cell::RefCell<Vec<String>>> =
            Rc::new(std::cell::RefCell::new(Vec::new()));
        let remote_composer =
            crate::chat::composer::ChatComposer::new(crate::chat::composer::ComposerCallbacks {
                on_toast: Rc::new({
                    let toasts = toasts.clone();
                    move |msg| toasts.borrow_mut().push(msg)
                }),
                ..crate::chat::composer::ComposerCallbacks::basic(Rc::new(|_| {}), Rc::new(|| {}))
            });
        remote_composer.set_remote(true);
        let dummy_file = local_home.join("secret_local.png");
        fs::write(&dummy_file, b"png").unwrap();
        let files = gtk4::gdk::FileList::from_array(&[gtk4::gio::File::for_path(&dummy_file)]);
        assert!(!remote_composer.insert_files(&files));
        assert!(
            toasts
                .borrow()
                .iter()
                .any(|t| t == text(Key::RemoteLocalPasteUnsupportedToast)),
            "remote composer must reject local file drops with toast"
        );

        // 4. `[ANULUS SESSION OPENED]` governance card renders clickable jump button invoking `on_open_session`.
        let jumped: Rc<std::cell::RefCell<Vec<String>>> =
            Rc::new(std::cell::RefCell::new(Vec::new()));
        let gov = crate::chat::cards::GovernanceCard::new_with_options(
            anulus_core::TurnOrigin::Receipt,
            &format!(
                "[ANULUS SESSION OPENED] host=remote_peer workspace=remote_only_ws session_id={remote_sid}"
            ),
            local_home.clone(),
            local_home.clone(),
            false,
            false,
            Rc::new(|_| {}),
            Some(Rc::new({
                let jumped = jumped.clone();
                move |sid| jumped.borrow_mut().push(sid)
            })),
        );
        let jump_btn = gov
            .test_jump_button()
            .expect("[ANULUS SESSION OPENED] card must render clickable jump button");
        jump_btn.emit_clicked();
        assert_eq!(
            jumped.borrow().as_slice(),
            std::slice::from_ref(&remote_sid)
        );

        // 5. `auto_submit = false` `initial_draft` prefills new ChatSessionView composer!
        let opened_draft_sid = Arc::new(std::sync::Mutex::new(None::<String>));
        let opened_draft_slot = opened_draft_sid.clone();
        let cred_dir = local_home.join("creds");
        window.worker.call(
            move |state| {
                let host = state.host.as_ref().unwrap();
                let l1_sid = host
                    .open_session(SessionRequest::new(Role::L1, "root", "general"))
                    .unwrap();
                // Wait for mock engine creds written by mock_protocol_engine.py.
                let cred_path = cred_dir.join(format!("{l1_sid}.cred"));
                let deadline = Instant::now() + Duration::from_secs(8);
                let creds: anulus_core::bus::Credentials = loop {
                    if let Ok(raw) = fs::read(&cred_path)
                        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw)
                        && let Ok(c) = serde_json::from_value(serde_json::json!({
                            "session_id": val.get("ANULUS_SESSION_ID"),
                            "role": val.get("ANULUS_ROLE"),
                            "workspace": val.get("ANULUS_WORKSPACE"),
                            "token": val.get("ANULUS_SESSION_TOKEN"),
                        }))
                    {
                        break c;
                    }
                    assert!(Instant::now() < deadline, "L1 creds missing");
                    thread::sleep(Duration::from_millis(15));
                };
                let resp = anulus_core::bus::invoke(
                    &host.bus_address(),
                    creds,
                    anulus_core::guardrails::Tool::AnulusOpenSession,
                    serde_json::json!({
                        "target_workspace": "dev",
                        "initial_prompt": "Prefilled Wave E GTK Draft",
                        "auto_submit": false
                    }),
                )
                .unwrap();
                *opened_draft_slot.lock().unwrap() = resp
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
            },
            |()| {},
        );
        pump_until(
            "auto_submit=false session opened via L1",
            Duration::from_secs(10),
            || {
                let sid = opened_draft_sid.lock().unwrap().clone();
                sid.is_some_and(|id| {
                    window
                        .test_overview()
                        .is_some_and(|ov| ov.sessions.iter().any(|s| s.session_id == id))
                })
            },
        );
        let draft_sid = opened_draft_sid.lock().unwrap().clone().unwrap();
        window.select(&draft_sid);
        pump_until(
            "GTK composer prefilled from Wave D initial_draft",
            Duration::from_secs(8),
            || {
                window
                    .test_stage()
                    .test_session_view(&draft_sid)
                    .is_some_and(|v| v.test_composer_text() == "Prefilled Wave E GTK Draft")
            },
        );

        // 6. Retrying a remote `@peer` session (without external_id -> Reopen path) stays on `remote_peer`
        // (NEVER silently reopens on local host!).
        let fake_handshake_fail_id = format_peer_session_id("remote_peer", "sess_handshake_fail");
        let reopened_ids_before: std::collections::BTreeSet<String> = window
            .test_overview()
            .unwrap()
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        let fake_session = anulus_core::SessionOverview {
            session_id: fake_handshake_fail_id.clone(),
            label: Some("remote-retry-test".into()),
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "remote_only_ws".into(),
            cwd: remote.root.join("remote_only_ws"),
            engine: "example".into(),
            model: None,
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: anulus_core::ProtocolSessionOverview {
                protocol: anulus_core::ProtocolKind::Acp,
                state: anulus_core::agent::SessionState::Exited,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: anulus_core::agent::PermissionMode::Interactive,
                access_mode: anulus_core::AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: Default::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };
        window.test_retry_session(
            &fake_session,
            crate::chat::RetryTarget {
                session_id: fake_handshake_fail_id,
                external_id: None,
                can_resume: false,
            },
        );
        pump_until(
            "retried remote session reopened on remote_peer (not local)",
            Duration::from_secs(10),
            || {
                window.test_overview().is_some_and(|ov| {
                    ov.sessions.iter().any(|s| {
                        !reopened_ids_before.contains(&s.session_id)
                            && s.workspace == "remote_only_ws"
                            && s.session_id.starts_with("peer:remote_peer:")
                    })
                })
            },
        );

        window.widget.close();
        window.test_shutdown(&app);
    });
}
