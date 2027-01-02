use crate::{
    i18n::{self, Key, text},
    ui,
    window::{Window, clear, icon_button},
};
use anulus_core::{
    AccessMode, HistorySessionStatus, HostOverview, Role, SessionOverview, UndeliveredReceipt,
    WorkspaceOverview,
    agent::{PermissionMode, SessionState},
};
use gtk4::{glib, pango, prelude::*};
use std::{collections::BTreeSet, rc::Rc};

pub fn render(window: &Rc<Window>, overview: &HostOverview) {
    window.dismiss_history_popover();
    window.dismiss_session_context_popover();
    window.dismiss_workspace_context_popover();
    clear(&window.tree);

    if !overview.undelivered_receipts.is_empty() || !overview.pending_dispatches.is_empty() {
        let notices = ui::vbox(6, &["governance-notices"]);
        for receipt in &overview.undelivered_receipts {
            notices.append(&receipt_notice(window, receipt));
        }
        for pending in &overview.pending_dispatches {
            notices.append(&dispatch_notice(window, pending));
        }
        window.tree.append(&notices);
    }

    for (role, key) in [
        (Role::L1, Key::L1Section),
        (Role::L2Interactive, Key::L2Section),
        (Role::L3, Key::L3Section),
    ] {
        let section = ui::vbox(2, &["workspace-section"]);
        let caption = label(text(key));
        caption.add_css_class("section-caption");
        section.append(&caption);
        for workspace in overview
            .workspaces
            .iter()
            .filter(|workspace| workspace.role == role)
        {
            workspace_rows(window, overview, workspace, &section);
        }
        window.tree.append(&section);
    }
}

fn notice_shell(
    tone_class: &str,
    icon_name: &str,
    icon_class: &str,
    headline: &str,
    subtitle_text: &str,
    title_tip: &str,
    subtitle_tip: Option<&str>,
) -> (gtk4::Box, gtk4::Box) {
    let strip = ui::vbox(6, &["notice"]);
    strip.add_css_class(tone_class);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.add_css_class(icon_class);
    icon.set_valign(gtk4::Align::Center);
    let title = label(headline);
    title.add_css_class("notice-title");
    title.set_tooltip_text(Some(title_tip));
    header.append(&icon);
    header.append(&title);
    strip.append(&header);

    let subtitle = label(subtitle_text);
    subtitle.add_css_class("notice-subtitle");
    if let Some(tip) = subtitle_tip {
        subtitle.set_tooltip_text(Some(tip));
    }
    strip.append(&subtitle);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    strip.append(&actions);
    (strip, actions)
}

fn receipt_notice(window: &Rc<Window>, receipt: &UndeliveredReceipt) -> gtk4::Box {
    let headline = format!(
        "{} · {}",
        text(Key::ReceiptUndeliveredTitle),
        receipt.task_id
    );
    let subtitle_text = match receipt.brief_version {
        Some(version) => format!("{} · {version}", receipt.workspace),
        None => receipt.workspace.clone(),
    };
    let summary_tip = crate::worker::sanitize_credentials_in_error(receipt.summary.clone());
    let tooltip = if summary_tip.trim().is_empty() {
        headline.clone()
    } else {
        summary_tip
    };
    let (strip, actions) = notice_shell(
        "notice-receipt",
        "dialog-information-symbolic",
        "notice-accent-icon",
        &headline,
        &subtitle_text,
        &tooltip,
        Some(&tooltip),
    );
    if receipt
        .report_path
        .as_ref()
        .is_some_and(|path| !path.as_os_str().is_empty())
    {
        let view_btn = gtk4::Button::with_label(text(Key::ReceiptViewReportBtn));
        view_btn.add_css_class("compact-btn");
        let receipt_clone = receipt.clone();
        view_btn.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| window.open_receipt_report(&receipt_clone)
        ));
        actions.append(&view_btn);
    }
    let dismiss_btn = gtk4::Button::with_label(text(Key::ReceiptDismissBtn));
    dismiss_btn.add_css_class("compact-btn");
    dismiss_btn.add_css_class("suggested-action");
    let receipt_id = receipt.receipt_id.clone();
    dismiss_btn.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| window.dismiss_receipt(receipt_id.clone())
    ));
    actions.append(&dismiss_btn);
    strip
}

fn dispatch_notice(window: &Rc<Window>, pending: &anulus_core::PendingDispatch) -> gtk4::Box {
    let (headline, tip) = if pending.role == Role::L2Handoff {
        (
            format!("{} · {}", text(Key::HandoffLabel), pending.target),
            pending.task_id.as_str(),
        )
    } else {
        (
            format!("{} · {}", text(Key::DispatchLabel), pending.task_id),
            pending.target.as_str(),
        )
    };
    let subtitle_text = format!("{} · {}", i18n::role(pending.role), pending.target);
    let (strip, actions) = notice_shell(
        "notice-dispatch",
        "dialog-warning-symbolic",
        "warning-icon",
        &headline,
        &subtitle_text,
        tip,
        None,
    );
    for (key, allow) in [(Key::AllowBtn, true), (Key::DenyBtn, false)] {
        let button = gtk4::Button::with_label(text(key));
        button.add_css_class("compact-btn");
        if allow {
            button.add_css_class("suggested-action");
        }
        let job = pending.job_id.clone();
        button.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| window.confirm_dispatch(job.clone(), allow)
        ));
        actions.append(&button);
    }
    strip
}

fn add_activate_key_controller(widget: &impl IsA<gtk4::Widget>, on_activate: impl Fn() + 'static) {
    let key = gtk4::EventControllerKey::new();
    key.connect_key_pressed(move |_, key, _, _| {
        if matches!(
            key,
            gtk4::gdk::Key::Return | gtk4::gdk::Key::KP_Enter | gtk4::gdk::Key::space
        ) {
            on_activate();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    widget.add_controller(key);
}

fn workspace_rows(
    window: &Rc<Window>,
    overview: &HostOverview,
    workspace: &WorkspaceOverview,
    section: &gtk4::Box,
) {
    let mut open: Vec<&SessionOverview> = overview
        .sessions
        .iter()
        .filter(|session| session.workspace == workspace.id)
        .collect();
    open.sort_by_key(|session| session.role == Role::L2Handoff);
    let has_sessions = !open.is_empty();
    let is_collapsed = window.collapsed_workspaces.borrow().contains(&workspace.id);

    let head = ui::hbox(2, &["workspace-head"]);
    {
        let disclosure = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        disclosure.set_width_request(16);
        disclosure.set_hexpand(false);
        disclosure.set_valign(gtk4::Align::Center);
        disclosure.add_css_class("workspace-disclosure");
        if has_sessions {
            let (icon_name, tooltip_key) = if is_collapsed {
                ("pan-end-symbolic", Key::WorkspaceExpandTooltip)
            } else {
                ("pan-down-symbolic", Key::WorkspaceCollapseTooltip)
            };
            disclosure.add_css_class("workspace-disclosure-interactive");
            disclosure.set_focusable(true);
            disclosure.set_accessible_role(gtk4::AccessibleRole::Button);
            disclosure.set_tooltip_text(Some(text(tooltip_key)));
            disclosure.update_property(&[gtk4::accessible::Property::Label(text(tooltip_key))]);
            disclosure.set_cursor_from_name(Some("pointer"));
            let arrow = gtk4::Image::from_icon_name(icon_name);
            arrow.set_pixel_size(12);
            arrow.set_hexpand(true);
            arrow.set_halign(gtk4::Align::Center);
            arrow.set_valign(gtk4::Align::Center);
            arrow.add_css_class("workspace-disclosure-arrow");
            disclosure.append(&arrow);
            let ws_id = workspace.id.clone();
            let key_ws_id = ws_id.clone();
            let click = gtk4::GestureClick::new();
            click.connect_released(glib::clone!(
                #[weak]
                window,
                move |_, _, _, _| {
                    window.toggle_workspace_collapsed(&ws_id);
                }
            ));
            disclosure.add_controller(click);
            add_activate_key_controller(
                &disclosure,
                glib::clone!(
                    #[weak]
                    window,
                    move || window.toggle_workspace_collapsed(&key_ws_id)
                ),
            );
        }
        head.append(&disclosure);
    }

    let remote_only_peer = window.remote_only_workspace_peer(workspace.role, &workspace.id);
    let row = gtk4::Button::new();
    row.add_css_class("flat");
    row.add_css_class("workspace-root");
    row.set_hexpand(true);
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = gtk4::Image::from_icon_name("folder-symbolic");
    icon.set_pixel_size(14);
    icon.add_css_class("tree-icon-folder");
    content.append(&icon);
    let name = label(&workspace.id);
    name.add_css_class("workspace-name");
    content.append(&name);
    if let Some(peer_id) = remote_only_peer.as_deref() {
        let tag = gtk4::Label::new(Some(&format!("@{peer_id}")));
        tag.add_css_class("peer-tag");
        tag.add_css_class("dim-label");
        tag.set_valign(gtk4::Align::Center);
        tag.set_hexpand(false);
        content.append(&tag);
    }
    row.set_child(Some(&content));
    let row_tooltip = match remote_only_peer.as_deref() {
        Some(peer_id) => format!("{} · @{peer_id}", workspace.id),
        None => workspace.id.clone(),
    };
    row.set_tooltip_text(Some(&row_tooltip));
    row.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[strong]
        workspace,
        move |_| {
            window.browse_workspace(&workspace);
        }
    ));
    head.append(&row);

    let right_click = gtk4::GestureClick::builder().button(3).build();
    right_click.set_propagation_phase(gtk4::PropagationPhase::Bubble);
    let anchor = head.upcast_ref::<gtk4::Widget>().downgrade();
    let ws_for_menu = workspace.clone();
    right_click.connect_pressed(glib::clone!(
        #[weak]
        window,
        move |gesture, _, x, y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if let Some(anchor) = anchor.upgrade() {
                window.show_workspace_context_menu(&anchor, ws_for_menu.clone(), x, y);
            }
        }
    ));
    head.add_controller(right_click);

    let history = icon_button("document-open-recent-symbolic", Key::HistoryBtn);
    if let Some(icon) = history.child().and_downcast::<gtk4::Image>() {
        icon.set_pixel_size(13);
    }
    history.add_css_class("workspace-history-btn");
    history.set_valign(gtk4::Align::Center);
    history.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        history,
        #[strong]
        workspace,
        move |_| window.open_workspace_history(&workspace, &history)
    ));
    head.append(&history);

    let add = icon_button("list-add-symbolic", Key::NewSessionBtn);
    if let Some(icon) = add.child().and_downcast::<gtk4::Image>() {
        icon.set_pixel_size(13);
    }
    add.add_css_class("workspace-add-btn");
    add.set_valign(gtk4::Align::Center);
    add.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[strong]
        workspace,
        move |_| window.new_session(workspace.clone())
    ));
    head.append(&add);
    section.append(&head);

    if is_collapsed || !has_sessions {
        return;
    }

    let sessions = ui::vbox(2, &["workspace-sessions"]);
    let mut batched_ids = BTreeSet::new();
    let mut batch_widgets = Vec::new();
    if workspace.role == Role::L3 {
        for batch in &overview.batches {
            let members: Vec<&SessionOverview> = open
                .iter()
                .copied()
                .filter(|session| {
                    session.batch_id.as_deref() == Some(batch.batch_id.as_str())
                        && session.parent_session_id.as_deref()
                            == Some(batch.parent_session_id.as_str())
                })
                .collect();
            if !(members.len() > 1 || (batch.total > 1 && !members.is_empty())) {
                continue;
            }
            for member in &members {
                batched_ids.insert(member.session_id.as_str());
            }
            let all_verify =
                !members.is_empty() && members.iter().all(|member| member.role == Role::Verify);
            let title_text = batch_title(&batch.task_id, all_verify);
            let progress_text = format!("{}/{}", batch.completed, batch.total);
            let tip = batch_tooltip(&batch.task_id, batch.total, all_verify);

            let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            header.set_hexpand(true);
            let title_label = label(&title_text);
            title_label.add_css_class("batch-title");
            header.append(&title_label);
            let progress_label = gtk4::Label::new(Some(&progress_text));
            progress_label.add_css_class("batch-progress");
            progress_label.add_css_class("numeric");
            progress_label.set_valign(gtk4::Align::Center);
            header.append(&progress_label);
            if all_verify {
                let lock = gtk4::Image::from_icon_name("changes-prevent-symbolic");
                lock.set_pixel_size(12);
                lock.add_css_class("lock-icon");
                lock.set_valign(gtk4::Align::Center);
                header.append(&lock);
            }

            let detail = ui::vbox(2, &["batch-children"]);
            for member in members {
                let active_children = active_child_sessions(overview, &member.session_id);
                detail.append(&session_row(window, member, true, &active_children));
            }

            let expander = gtk4::Expander::new(None);
            expander.add_css_class("batch-row");
            expander.set_label_widget(Some(&header));
            expander.set_tooltip_text(Some(&tip));
            expander.set_child(Some(&detail));
            let key = (batch.parent_session_id.clone(), batch.batch_id.clone());
            expander.set_expanded(window.expanded.borrow().contains(&key));
            expander.connect_expanded_notify(glib::clone!(
                #[weak]
                window,
                move |expander| {
                    if expander.is_expanded() {
                        window.expanded.borrow_mut().insert(key.clone());
                    } else {
                        window.expanded.borrow_mut().remove(&key);
                    }
                }
            ));
            batch_widgets.push(expander);
        }
    }

    for session in open {
        if batched_ids.contains(session.session_id.as_str()) {
            continue;
        }
        let is_child = session.parent_session_id.is_some() && session.role != Role::L2Handoff;
        let active_children = active_child_sessions(overview, &session.session_id);
        sessions.append(&session_row(window, session, is_child, &active_children));
    }

    for expander in batch_widgets {
        sessions.append(&expander);
    }
    section.append(&sessions);
}

pub fn active_child_sessions<'a>(
    overview: &'a HostOverview,
    parent_session_id: &str,
) -> Vec<&'a SessionOverview> {
    overview
        .sessions
        .iter()
        .filter(|child| {
            child.parent_session_id.as_deref() == Some(parent_session_id)
                && child.protocol.exit.is_none()
                && child.protocol.state != SessionState::Exited
        })
        .collect()
}

const ACTIVE_CHILDREN_SUMMARY_LIMIT: usize = 3;

pub fn format_active_children_summary(children: &[&SessionOverview]) -> String {
    if children.is_empty() {
        return String::new();
    }
    let mut names: Vec<String> = children
        .iter()
        .take(ACTIVE_CHILDREN_SUMMARY_LIMIT)
        .map(|child| session_display_name(child, true))
        .collect();
    if let Some(rest) = children
        .len()
        .checked_sub(names.len())
        .filter(|rest| *rest > 0)
    {
        names.push(format!("+{rest}"));
    }
    let joined = names.join(text(Key::SidebarActiveChildrenSeparator));
    let detail = i18n::parenthesized(&joined);
    i18n::colon_pair(
        Key::SidebarActiveChildrenLabel,
        &format!("{}{detail}", children.len()),
    )
}

pub fn session_state(session: &SessionOverview) -> (Key, &'static str) {
    if !session.protocol.pending_approvals.is_empty() {
        (Key::ApprovalLabel, "attention")
    } else if session.waiting_reply {
        (Key::ReplyLabel, "attention")
    } else if session.protocol.exit.is_some() || session.protocol.state == SessionState::Exited {
        (Key::ExitedLabel, "inactive")
    } else if session.protocol.state == SessionState::AwaitingApproval {
        (Key::ChatUserInputAwaitingLabel, "attention")
    } else if session.protocol.state == SessionState::Ready {
        (Key::ReadyLabel, "ready")
    } else {
        (Key::RunningLabel, "running")
    }
}

pub fn label(value: &str) -> gtk4::Label {
    ui::ellipsized_label(Some(value), &[], 0.0, true, pango::EllipsizeMode::End)
}

pub fn is_session_read_only(session: &SessionOverview) -> bool {
    session.role == Role::Verify || session.protocol.access_mode == AccessMode::ReadOnly
}

fn session_tooltip(session: &SessionOverview, name: &str, state_key: Key) -> String {
    let mut parts = vec![name.to_owned()];
    if let Some(leaf) = session
        .cwd
        .file_name()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "/" && *value != ".")
    {
        parts.push(leaf.to_owned());
    }
    parts.push(text(state_key).to_owned());
    if is_session_read_only(session) {
        parts.push(text(Key::ReadOnlyLabel).to_owned());
        let perm_key = match session.protocol.permission_mode {
            PermissionMode::Interactive => Key::ChatPermissionAsk,
            PermissionMode::AutoApprove => Key::ChatPermissionAuto,
        };
        parts.push(text(perm_key).to_owned());
    }
    if session.protocol.pending_inbox_count > 0 {
        parts.push(format!(
            "{} {}",
            session.protocol.pending_inbox_count,
            text(Key::UnreadReceiptsSuffix)
        ));
    }
    parts.join(" · ")
}

fn session_row(
    window: &Rc<Window>,
    session: &SessionOverview,
    child: bool,
    active_children: &[&SessionOverview],
) -> gtk4::Box {
    let row = ui::hbox(0, &["session-row"]);
    row.set_focusable(true);
    row.set_accessible_role(gtk4::AccessibleRole::Button);
    row.set_cursor_from_name(Some("pointer"));
    if child {
        row.add_css_class("child-session");
    }
    if window.active.borrow().as_ref() == Some(&session.session_id) {
        row.add_css_class("selected-session");
    }
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    content.set_hexpand(true);
    let name = session_display_name(session, child);
    let (state, class) = session_state(session);
    if class == "inactive" {
        row.add_css_class("exited-session");
    }

    let lamp_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    lamp_slot.set_size_request(14, 14);
    lamp_slot.set_hexpand(false);
    lamp_slot.set_valign(gtk4::Align::Center);
    lamp_slot.set_halign(gtk4::Align::Center);
    lamp_slot.add_css_class("session-lamp-slot");
    let lamp = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    lamp.set_hexpand(true);
    lamp.set_halign(gtk4::Align::Center);
    lamp.set_valign(gtk4::Align::Center);
    lamp.add_css_class("lamp");
    lamp.add_css_class(class);
    lamp_slot.append(&lamp);
    content.append(&lamp_slot);

    let name_label = label(&name);
    name_label.add_css_class("session-name");
    content.append(&name_label);

    let children_summary = if active_children.is_empty() {
        None
    } else {
        Some(format_active_children_summary(active_children))
    };
    if let Some(summary) = children_summary.as_deref() {
        let badge = ui::hbox(3, &["child-sessions-badge"]);
        badge.set_valign(gtk4::Align::Center);
        let dot = ui::hbox(0, &["child-sessions-dot"]);
        dot.set_valign(gtk4::Align::Center);
        if active_children
            .iter()
            .any(|child| session_state(child).1 == "attention")
        {
            dot.add_css_class("attention");
        }
        badge.append(&dot);
        let count = gtk4::Label::new(Some(&active_children.len().to_string()));
        count.add_css_class("child-sessions-count");
        count.add_css_class("numeric");
        count.set_valign(gtk4::Align::Center);
        badge.append(&count);
        badge.set_tooltip_text(Some(summary));
        badge.update_property(&[gtk4::accessible::Property::Label(summary)]);
        content.append(&badge);
    }

    if is_session_read_only(session) {
        let lock = gtk4::Image::from_icon_name("changes-prevent-symbolic");
        lock.set_pixel_size(12);
        lock.add_css_class("lock-icon");
        lock.set_valign(gtk4::Align::Center);
        lock.set_tooltip_text(Some(text(Key::ReadOnlyLabel)));
        content.append(&lock);
    }

    if class == "attention" {
        let pill = gtk4::Label::new(Some(text(state)));
        pill.add_css_class("status-pill");
        pill.add_css_class("status-pill-text");
        pill.add_css_class(class);
        pill.set_valign(gtk4::Align::Center);
        content.append(&pill);
    }

    if session.protocol.pending_inbox_count > 0 {
        let inbox = gtk4::Label::new(Some(&session.protocol.pending_inbox_count.to_string()));
        inbox.set_tooltip_text(Some(text(Key::ChatQueuedBadgeLabel)));
        inbox.add_css_class("inbox-badge");
        inbox.add_css_class("numeric");
        inbox.set_valign(gtk4::Align::Center);
        content.append(&inbox);
    }

    let peer_id = window.session_peer_id(&session.session_id);
    if let Some(peer_id) = peer_id.as_deref() {
        let tag = gtk4::Label::new(Some(&format!("@{peer_id}")));
        tag.add_css_class("peer-tag");
        tag.add_css_class("dim-label");
        tag.set_valign(gtk4::Align::Center);
        tag.set_hexpand(false);
        content.append(&tag);
    }

    let mut tooltip = session_tooltip(session, &name, state);
    if let Some(peer_id) = peer_id.as_deref() {
        tooltip.push_str(" · @");
        tooltip.push_str(peer_id);
    }
    if let Some(summary) = children_summary.as_deref() {
        tooltip.push_str(" · ");
        tooltip.push_str(summary);
    }
    row.set_tooltip_text(Some(&tooltip));
    row.update_property(&[gtk4::accessible::Property::Label(&tooltip)]);
    row.append(&content);
    let id = session.session_id.clone();
    let key_id = id.clone();
    let click = gtk4::GestureClick::builder().button(1).build();
    click.connect_released(glib::clone!(
        #[weak]
        window,
        move |_, _, _, _| {
            if !window.has_open_session_context_popover() {
                window.select(&key_id);
            }
        }
    ));
    row.add_controller(click);
    add_activate_key_controller(
        &row,
        glib::clone!(
            #[weak]
            window,
            move || window.select(&id)
        ),
    );
    let click = gtk4::GestureClick::builder().button(3).build();
    click.set_propagation_phase(gtk4::PropagationPhase::Bubble);
    let anchor = row.upcast_ref::<gtk4::Widget>().downgrade();
    let target_id = session.session_id.clone();
    click.connect_pressed(glib::clone!(
        #[weak]
        window,
        move |gesture, _, x, y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if let Some(anchor) = anchor.upgrade() {
                window.show_session_context_menu(&anchor, target_id.clone(), x, y);
            }
        }
    ));
    row.add_controller(click);
    row
}

pub fn normalized_brief_version(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(suffix) = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
    {
        if suffix.is_empty() {
            None
        } else {
            Some(format!("v{suffix}"))
        }
    } else {
        Some(format!("v{trimmed}"))
    }
}

pub fn session_display_name(session: &SessionOverview, child: bool) -> String {
    if let Some(custom) = session
        .label
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return custom.to_owned();
    }
    if session.role == Role::L2Handoff {
        let detail = if child {
            Some(session.workspace.as_str())
        } else {
            session
                .handoff_origin
                .as_deref()
                .or(session.task_id.as_deref())
        };
        return match detail.map(str::trim).filter(|value| !value.is_empty()) {
            Some(detail) => format!("{} · {detail}", text(Key::HandoffLabel)),
            None => text(Key::HandoffLabel).to_owned(),
        };
    }
    if matches!(session.role, Role::L3 | Role::Verify)
        && let Some(raw_task) = session
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    {
        let engine = session.engine.trim();
        let mut parts = Vec::new();
        if session.role == Role::Verify {
            parts.push(text(Key::VerifyLabel));
        }
        parts.push(raw_task);
        if !engine.is_empty() {
            parts.push(engine);
        }
        let base = parts.join(" · ");
        if let Some(version) = normalized_brief_version(session.brief_version.as_deref()) {
            return format!("{base} ({version})");
        }
        return base;
    }
    if let Some(title) = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return title.to_owned();
    }
    session.engine.clone()
}

pub fn batch_title(task_id: &str, is_all_verify: bool) -> String {
    let prefix = if is_all_verify {
        text(Key::VerifyLabel)
    } else {
        text(Key::BatchParallelLabel)
    };
    format!("{prefix} · {task_id}")
}

pub fn batch_tooltip(task_id: &str, total: usize, is_all_verify: bool) -> String {
    let (prefix, unit) = if is_all_verify {
        (text(Key::VerifyLabel), text(Key::BatchVerifyUnit))
    } else {
        (text(Key::BatchParallelLabel), text(Key::BatchMembersUnit))
    };
    format!(
        "{prefix} · {task_id}{}",
        i18n::parenthesized(&format!("{total} {unit}"))
    )
}

pub fn history_status_text(status: HistorySessionStatus) -> &'static str {
    match status {
        HistorySessionStatus::Running => text(Key::RunningLabel),
        HistorySessionStatus::Exited => text(Key::ExitedLabel),
        HistorySessionStatus::Interrupted => text(Key::HistoryStatusInterrupted),
        HistorySessionStatus::Failed => text(Key::HistoryStatusFailed),
    }
}

pub fn format_history_time(updated_at_ms: i64, now_ms: i64) -> String {
    let diff_secs = (now_ms.saturating_sub(updated_at_ms)).max(0) / 1_000;
    if diff_secs < 60 {
        return text(Key::HistoryTimeJustNow).to_owned();
    }
    if diff_secs < 3_600 {
        return format!("{} {}", diff_secs / 60, text(Key::HistoryTimeMinutesAgo));
    }
    let dt = glib::DateTime::from_unix_utc(updated_at_ms / 1_000)
        .ok()
        .and_then(|utc| utc.to_local().ok());
    let now = glib::DateTime::from_unix_utc(now_ms / 1_000)
        .ok()
        .and_then(|utc| utc.to_local().ok());
    if let (Some(dt), Some(now)) = (dt, now) {
        let same_year = dt.year() == now.year();
        let same_day = same_year && dt.day_of_year() == now.day_of_year();
        if same_day {
            if diff_secs < 3 * 3_600 {
                return format!("{} {}", diff_secs / 3_600, text(Key::HistoryTimeHoursAgo));
            }
            return format!(
                "{} {:02}:{:02}",
                text(Key::HistoryTimeToday),
                dt.hour(),
                dt.minute()
            );
        }
        let yesterday = now.add_days(-1).ok();
        if let Some(yest) = yesterday
            && dt.year() == yest.year()
            && dt.day_of_year() == yest.day_of_year()
        {
            return text(Key::HistoryTimeYesterday).to_owned();
        }
        if same_year {
            return format!("{:02}-{:02}", dt.month(), dt.day_of_month());
        }
        return format!("{}-{:02}-{:02}", dt.year(), dt.month(), dt.day_of_month());
    }
    format!(
        "{} {}",
        (diff_secs / 3_600).max(1),
        text(Key::HistoryTimeHoursAgo)
    )
}
