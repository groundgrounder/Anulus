use super::*;
use serde_json::Value;
use std::path::Path;
use syn::parse::Parser;
use syn::visit::{self, Visit};

const ISOLATION: &str = "GTK tests require private Xvfb. Run tools/test-linux.sh.";

fn isolated(
    wayland: bool,
    display: bool,
    marker: bool,
    backend: Option<&str>,
) -> Result<bool, &'static str> {
    if wayland || (display && (!marker || backend != Some("x11"))) {
        return Err(ISOLATION);
    }
    Ok(display)
}

fn initialize_test_gtk() -> bool {
    match isolated(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
        std::env::var("ANULUS_GTK_ISOLATED_TEST").as_deref() == Ok("1"),
        std::env::var("GDK_BACKEND").ok().as_deref(),
    ) {
        Ok(true) => {
            libadwaita::init().expect("initialize private X11 GTK session");
            true
        }
        Ok(false) => {
            eprintln!("{}", ISOLATION);
            false
        }
        Err(message) => panic!("{message}"),
    }
}

#[test]
fn isolation_rejects_real_wayland_and_unmarked_x11_before_initializing() {
    assert!(isolated(true, true, false, None).is_err());
    assert!(isolated(true, true, true, Some("x11")).is_err());
    assert!(isolated(false, true, false, Some("x11")).is_err());
    assert!(isolated(false, true, true, Some("wayland")).is_err());
    assert_eq!(isolated(false, false, false, None), Ok(false));
    assert_eq!(isolated(false, true, true, Some("x11")), Ok(true));
}

fn glossary() -> Value {
    serde_json::from_str(include_str!("../../../tools/copy-glossary.json")).unwrap()
}

fn contains_any(value: &str, terms: &Value) -> bool {
    terms
        .as_array()
        .unwrap()
        .iter()
        .any(|term| value.contains(term.as_str().unwrap()))
}

fn copy_rules(glossary: &Value, key: &str, value: &str) -> [bool; 4] {
    let exceptions = glossary["key_allowlists"].get(key).is_some();
    let diagnostic = glossary["diagnostic_scope_prefixes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|prefix| key.starts_with(prefix.as_str().unwrap()));
    let terms = exceptions
        || !contains_any(value, &glossary["forbidden"])
            && !glossary["preferred"]
                .as_object()
                .unwrap()
                .values()
                .any(|synonyms| contains_any(value, synonyms))
            && (diagnostic || !contains_any(value, &glossary["diagnostic_terms"]));
    let named_label = glossary["single_point_key_suffixes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|suffix| key.ends_with(suffix.as_str().unwrap()));
    let label = named_label || (value.chars().count() <= 16 && !value.ends_with('。'));
    let point = !label
        || glossary["single_point_allowlist"].get(key).is_some()
        || !contains_any(value, &glossary["single_point_label_patterns"]);
    let han = |ch: char| ('\u{3400}'..='\u{9fff}').contains(&ch);
    let chars: Vec<_> = value.chars().collect();
    let spaces = !chars.windows(2).any(|pair| {
        han(pair[0]) && pair[1].is_ascii_alphanumeric()
            || han(pair[1]) && pair[0].is_ascii_alphanumeric()
    }) && !chars.windows(4).any(|group| {
        group[1..3] == [' ', ' ']
            && (han(group[0]) && group[3].is_ascii_alphanumeric()
                || han(group[3]) && group[0].is_ascii_alphanumeric())
    });
    let short_phrase = value.chars().count() <= 16
        && !value
            .strip_suffix('。')
            .unwrap_or(value)
            .contains(['。', '？', '！']);
    let punct = !value.contains(['“', '”', '磅'])
        && !["……", "...", "KiB", "MiB", "ＫＢ", "ＭＢ"]
            .iter()
            .any(|part| value.contains(part))
        && (!(named_label || short_phrase) || !value.ends_with('。'))
        && spaces;
    let direction = !contains_any(value, &glossary["forbidden_directions"])
        && (!key.ends_with("Menu") || !value.contains("Ctrl+") && !value.contains("Alt+"));
    [terms, point, punct, direction]
}

#[test]
fn copy_lint_checks_terms_labels_punctuation_and_layout_with_negative_cases() {
    let glossary = glossary();
    for section in ["single_point_allowlist", "key_allowlists"] {
        for (key, reason) in glossary[section].as_object().unwrap() {
            assert!(
                reason
                    .as_str()
                    .is_some_and(|reason| !reason.trim().is_empty())
            );
            assert!(i18n::RESOURCES.iter().any(|(_, actual, _)| key == actual));
        }
    }
    for (_, key, value) in i18n::RESOURCES {
        assert_eq!(
            copy_rules(&glossary, key, value),
            [true; 4],
            "{key}: {value}"
        );
    }
    for (rule, key, value) in [
        (0, "Label", "一键保存"),
        (0, "Label", "工作空间"),
        (0, "Info", "GTK4"),
        (1, "Label", "设置与统计"),
        (2, "Message", "读取2 KiB..."),
        (2, "Message", "“文件”"),
        (2, "Label", "保存。"),
        (2, "FileEmpty", "此文件夹为空。"),
        (2, "NoStats", "暂无记录。"),
        (2, "Message", "模型  GPT"),
        (3, "Message", "请从右上角选择文件。"),
        (3, "Menu", "保存（Ctrl+S）"),
    ] {
        assert!(!copy_rules(&glossary, key, value)[rule], "{value}");
    }
    assert!(copy_rules(&glossary, "DiagVersion", "GTK4")[0]);
}

#[derive(Default)]
struct UiLiterals {
    keys: std::collections::BTreeSet<String>,
    violations: Vec<String>,
}

impl UiLiterals {
    fn inspect(&mut self, expression: &syn::Expr) {
        match expression {
            syn::Expr::Lit(lit) => {
                if let syn::Lit::Str(value) = &lit.lit {
                    let value = value.value();
                    if value.chars().any(char::is_alphabetic) {
                        self.violations.push(value);
                    }
                }
            }
            syn::Expr::Call(call) => {
                let local = matches!(call.func.as_ref(), syn::Expr::Path(path)
                    if path.path.segments.last().is_some_and(|segment| segment.ident == "text"));
                if !local {
                    for arg in &call.args {
                        self.inspect(arg);
                    }
                }
            }
            syn::Expr::Reference(reference) => self.inspect(&reference.expr),
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for UiLiterals {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !node.attrs.iter().any(|attribute| {
            attribute.path().is_ident("cfg")
                && attribute
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|ident| ident == "test")
        }) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        let segments = node.path.segments.iter().collect::<Vec<_>>();
        if segments.len() == 2 && segments[0].ident == "Key" {
            self.keys.insert(segments.last().unwrap().ident.to_string());
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        if lit
            .value()
            .chars()
            .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch))
        {
            self.violations.push(lit.value());
        }
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if matches!(
            node.method.to_string().as_str(),
            "set_text"
                | "set_label"
                | "title"
                | "set_title"
                | "set_body"
                | "set_tooltip_text"
                | "set_subtitle"
                | "subtitle"
                | "initial_name"
                | "set_description"
                | "add_response"
        ) {
            for arg in node
                .args
                .iter()
                .skip(usize::from(node.method == "add_response"))
            {
                self.inspect(arg);
            }
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref() {
            let end = path
                .path
                .segments
                .iter()
                .rev()
                .take(2)
                .map(|part| part.ident.to_string())
                .collect::<Vec<_>>();
            let pair = end.iter().map(String::as_str).collect::<Vec<_>>();
            if matches!(
                pair.as_slice(),
                ["with_label", _]
                    | [
                        "new",
                        "Label" | "AlertDialog" | "Toast" | "Expander" | "StringList"
                    ]
            ) {
                for arg in &node.args {
                    self.inspect(arg);
                }
            }
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        // Most UI macros take comma-separated ordinary Rust expressions.
        if let Ok(expressions) =
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
                .parse2(node.tokens.clone())
        {
            for expression in expressions {
                self.visit_expr(&expression);
            }
            return;
        }
        // GTK clone! adds capture attributes before its closure.
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "clone")
        {
            let tokens: Vec<_> = node.tokens.clone().into_iter().collect();
            for (index, token) in tokens.iter().enumerate() {
                if token.to_string() == "move"
                    && let Ok(expression) =
                        syn::parse2::<syn::Expr>(tokens[index..].iter().cloned().collect())
                {
                    self.visit_expr(&expression);
                    return;
                }
            }
        }
    }
}

#[test]
fn copy_lint_checks_resources_and_source_with_negative_cases() {
    let mut visitor = UiLiterals::default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for path in std::fs::read_dir(dir)
        .unwrap()
        .map(|file| file.unwrap().path())
    {
        if path.extension().is_some_and(|suffix| suffix == "rs")
            && path.file_name().is_none_or(|file| file != "tests.rs")
        {
            visitor.visit_file(&syn::parse_file(&std::fs::read_to_string(path).unwrap()).unwrap());
        }
    }
    assert!(visitor.violations.is_empty(), "{:?}", visitor.violations);
    let expected = i18n::RESOURCES
        .iter()
        .map(|(_, name, _)| (*name).to_string())
        .collect();
    assert_eq!(visitor.keys, expected);
    let mut fixture = UiLiterals::default();
    fixture.visit_file(
        &syn::parse_file(
            r#"fn demo() {
        label.set_text("Hello");
        let _output = "散落文案";
        let _known = text(Key::Existing);
    }"#,
        )
        .unwrap(),
    );
    assert_eq!(fixture.violations, ["Hello", "散落文案"]);
    assert!(fixture.keys.contains("Existing"));
    assert!(!fixture.keys.contains("Missing"));
}

#[test]
fn paths_colors_syntax_and_external_editing() {
    use gtk4::gdk::RGBA;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (input, file, line, col) in [
        ("src/main.rs:18:2", "src/main.rs", Some(18), Some(2)),
        ("~/demo.py:8", "demo.py", Some(8), None),
        (
            "file:///tmp/file%20name.py#L4",
            "/tmp/file name.py",
            Some(4),
            None,
        ),
        (
            "file://localhost/tmp/plain.txt:3",
            "/tmp/plain.txt",
            Some(3),
            None,
        ),
    ] {
        let result = terminal::location(input, root, root).unwrap();
        assert_eq!(result.path, root.join(file));
        assert_eq!((result.line, result.col), (line, col));
    }
    assert!(terminal::location("https://example.test/secret", root, root).is_none());
    assert!(terminal::location("file://host/tmp/demo", root, root).is_none());
    let path = root.join("a b'c.rs");
    let argv = shell_words::split(&terminal::quoted_files([path.as_path()])).unwrap();
    assert_eq!(argv, [path.to_str().unwrap()]);
    assert!(terminal::quoted_files([Path::new("unsafe\rname")]).is_empty());

    let light = RGBA::new(1.0, 1.0, 1.0, 1.0);
    let dark = RGBA::new(0.12, 0.12, 0.12, 1.0);
    for (background, foreground) in [(light, dark), (dark, light)] {
        let (foreground, colors) = terminal::palette(background, foreground);
        for color in colors.into_iter().chain([foreground]) {
            assert!(terminal::contrast(color, background) >= 4.5);
        }
    }
    for (file, value) in [
        ("a.rs", "fn build() {}"),
        ("a.yaml", "name: true"),
        ("a.toml", "[plan]"),
        ("a.json", "{\"valid\": true}"),
        ("a.md", "# note"),
        ("a.py", "def run():"),
        ("a.ts", "export const value = 42"),
        ("a.sh", "# comment"),
    ] {
        assert!(!syntax::spans(Path::new(file), value).is_empty(), "{file}");
    }
    let rust_lifetimes =
        "impl<'a> Demo<'a> {\n    fn show<'b>(&'a self, text: &'b str) -> char { 'x' }\n}\n";
    let rust_spans = syntax::spans(Path::new("life.rs"), rust_lifetimes);
    let strings: Vec<_> = rust_spans
        .iter()
        .filter(|(token, _, _)| *token == syntax::Token::String)
        .map(|(_, start, end)| rust_lifetimes[*start..*end].to_owned())
        .collect();
    assert_eq!(strings, vec!["'x'"]);
    assert!(
        rust_spans
            .iter()
            .any(|(token, start, end)| *token == syntax::Token::Keyword
                && &rust_lifetimes[*start..*end] == "fn")
    );
    let escaped_chars = "let a = '\\n'; let b = '\\u{41}'; let c: &'static str = \"ok\";\n";
    let escaped_strings: Vec<_> = syntax::spans(Path::new("chars.rs"), escaped_chars)
        .into_iter()
        .filter(|(token, _, _)| *token == syntax::Token::String)
        .map(|(_, start, end)| escaped_chars[start..end].to_owned())
        .collect();
    assert_eq!(escaped_strings, vec!["'\\n'", "'\\u{41}'", "\"ok\""]);

    assert_eq!(sidebar::batch_caption(1, 2), "并行批次 1/2");
    assert!(!sidebar::batch_caption(1, 2).contains("  "));

    let session_base = anulus_core::SessionOverview {
        session_id: "sess_1".into(),
        label: Some("  前端审校  ".into()),
        role: anulus_core::Role::L2Interactive,
        workspace: "area".into(),
        cwd: root.to_path_buf(),
        engine: "custom-cli".into(),
        model: Some("model-v1".into()),
        requested_model: None,
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: None,
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol: None,
        pty: anulus_core::runtime::PtySnapshot {
            awaiting_approval: false,
            approval: anulus_core::runtime::approval_detector::ApprovalFrame::None,
            pending_inbox_count: 0,
            needs_manual_submit: false,
            editor_empty: true,
            busy: false,
            exit: None,
        },
    };
    assert_eq!(
        sidebar::session_display_name(&session_base, false),
        "前端审校"
    );
    assert_eq!(window::empty_header_title(), ("Anulus", ""));
    assert_eq!(
        window::header_title(&session_base),
        (
            "前端审校".to_owned(),
            "area · 二级工作区 · custom-cli · model-v1".to_owned()
        )
    );
    assert!(!window::can_sign_off(&session_base));

    let mut unlabeled = session_base.clone();
    unlabeled.label = Some("   ".into());
    assert_eq!(
        sidebar::session_display_name(&unlabeled, false),
        "custom-cli"
    );
    assert_eq!(
        window::header_title(&unlabeled),
        (
            "custom-cli".to_owned(),
            "area · 二级工作区 · custom-cli · model-v1".to_owned()
        )
    );
    let mut no_model = unlabeled.clone();
    no_model.model = None;
    no_model.requested_model = None;
    assert_eq!(
        window::header_title(&no_model),
        (
            "custom-cli".to_owned(),
            "area · 二级工作区 · custom-cli".to_owned()
        )
    );

    let mut l3_task = unlabeled.clone();
    l3_task.role = anulus_core::Role::L3;
    l3_task.task_id = Some("TASK-1".into());
    assert!(window::can_sign_off(&l3_task));

    let mut verify_task = unlabeled.clone();
    verify_task.role = anulus_core::Role::Verify;
    verify_task.task_id = Some("TASK-1".into());
    assert!(window::can_sign_off(&verify_task));
    assert_eq!(
        window::header_title(&verify_task),
        (
            "独立验收 · TASK-1".to_owned(),
            "area · 独立验收 · custom-cli · model-v1".to_owned()
        )
    );

    let mut handoff = unlabeled;
    handoff.role = anulus_core::Role::L2Handoff;
    handoff.workspace = "target".into();
    handoff.task_id = Some("HO-1234abcd".into());
    handoff.handoff_origin = Some("origin".into());
    assert_eq!(i18n::role(anulus_core::Role::L2Handoff), "跨区受理");
    assert_eq!(
        sidebar::session_display_name(&handoff, false),
        "跨区受理 · origin"
    );
    assert_eq!(
        sidebar::session_display_name(&handoff, true),
        "跨区受理 · target"
    );
    assert_eq!(
        window::header_title(&handoff),
        (
            "跨区受理 · origin".to_owned(),
            "target · 跨区受理 · custom-cli · model-v1".to_owned()
        )
    );
    assert!(!window::can_sign_off(&handoff));

    assert_eq!(views::format_grouped(0u64), "0");
    assert_eq!(views::format_grouped(7u64), "7");
    assert_eq!(views::format_grouped(999u64), "999");
    assert_eq!(views::format_grouped(1_000u64), "1,000");
    assert_eq!(views::format_grouped(106_459u64), "106,459");
    assert_eq!(views::format_grouped(1_000_000u128), "1,000,000");
    assert_eq!(views::format_grouped(12_345_678_901u128), "12,345,678,901");

    let ws_root = Path::new("/ws/area");
    assert_eq!(
        editor::header_titles(None, None, false),
        ("文件".to_owned(), String::new())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), None, false),
        ("area".to_owned(), String::new())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/ws/area/src.rs")), false),
        ("src.rs".to_owned(), "area".to_owned())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/ws/area/src.rs")), true),
        ("• src.rs".to_owned(), "area".to_owned())
    );
    assert_eq!(
        editor::header_titles(
            Some(ws_root),
            Some(Path::new("/ws/area/src/ui/window.rs")),
            false
        ),
        ("window.rs".to_owned(), "src/ui".to_owned())
    );
    assert_eq!(
        editor::header_titles(
            Some(ws_root),
            Some(Path::new("/ws/area/src/ui/window.rs")),
            true
        ),
        ("• window.rs".to_owned(), "src/ui".to_owned())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/other/dir/note.md")), true),
        ("• note.md".to_owned(), "/other/dir".to_owned())
    );
    assert_eq!(
        editor::file_icon_name(Path::new("src"), true),
        "folder-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("src/main.rs"), false),
        "document-properties-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("config.toml"), false),
        "document-properties-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("README.md"), false),
        "text-x-generic-symbolic"
    );

    let real_file = root.join("demo.rs");
    fs::write(&real_file, "fn main() {}\n").unwrap();
    let dotted = root.join("./demo.rs");
    let link = root.join("demo-link.rs");
    std::os::unix::fs::symlink(&real_file, &link).unwrap();
    assert_eq!(
        editor::normalize_path(&dotted),
        editor::normalize_path(&real_file)
    );
    assert_eq!(
        editor::normalize_path(&link),
        editor::normalize_path(&real_file)
    );
    assert_eq!(
        editor::normalize_path(&root.join("missing/./sub/../file.rs")),
        root.join("missing/file.rs")
    );
    fs::write(&path, "initial").unwrap();
    assert_eq!(
        editor::write_if_current(&path, "old", "edit").unwrap(),
        Some("initial".into())
    );
    assert_eq!(
        editor::write_if_current(&path, "initial", "edit").unwrap(),
        None
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "edit");
    assert!(!editor::launch_external(None, &path).unwrap());
    let output = root.join("args");
    let command = [
        "sh".into(),
        "-c".into(),
        "printf '%s' \"$2\" > \"$1\"".into(),
        "editor".into(),
        output.display().to_string(),
    ];
    assert!(editor::launch_external(Some(&command), &path).unwrap());
    wait_until(|| fs::read_to_string(&output).ok().as_deref() == path.to_str());
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "fixture timed out");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn xvfb_vte_renders_and_commits_without_a_second_pty() {
    use vte4::prelude::*;
    if !initialize_test_gtk() {
        return;
    }
    let terminal = vte4::Terminal::new();
    let widget = gtk4::Window::builder()
        .default_width(700)
        .default_height(420)
        .child(&terminal)
        .build();
    widget.present();
    let context = glib::MainContext::default();
    let commits = Rc::new(RefCell::new(Vec::new()));
    terminal.connect_commit({
        let commits = commits.clone();
        move |_, value, _| commits.borrow_mut().push(value.to_owned())
    });
    let regex = vte4::Regex::for_match(terminal::PATH_PATTERN, 0x400).unwrap();
    terminal.match_add_regex(&regex, 0);
    terminal
        .feed(b"\x1b[?2004h\x1b]8;;file:///tmp/example.rs#L3\x1b\\example.rs:3\x1b]8;;\x1b\\\r\n");
    terminal.set_allow_hyperlink(true);
    terminal.paste_text("hello");
    wait_until(|| {
        while context.pending() {
            context.iteration(false);
        }
        terminal
            .text_format(vte4::Format::Text)
            .is_some_and(|value| value.contains("example.rs:3"))
    });
    assert!(
        terminal
            .check_hyperlink_at(
                terminal.char_width() as f64 * 2.0,
                terminal.char_height() as f64 * 0.5
            )
            .is_some()
    );
    assert!(commits.borrow().iter().any(|data| data.contains("hello")));
    let files = gtk4::gdk::FileList::from_array(&[gio::File::for_path("/tmp/sample ' file.rs")]);
    assert!(terminal::paste_files(&terminal, &files));
    let commits = commits.borrow();
    let pasted = commits.last().unwrap();
    let pasted = pasted
        .trim_start_matches("\x1b[200~")
        .trim_end_matches("\x1b[201~");
    assert_eq!(
        shell_words::split(pasted).unwrap(),
        ["/tmp/sample ' file.rs"]
    );
    assert!(terminal.pty().is_none());
    widget.close();
}
