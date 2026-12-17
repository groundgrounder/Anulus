use crate::{
    i18n::{self, Key, text},
    window::{Window, clear, icon_button},
};
use anulus_core::{
    HistorySessionStatus, HostOverview, Role, SessionOverview, WorkspaceOverview,
    ledger::TaskStatus,
};
use gtk4::{glib, pango, prelude::*};
use std::rc::Rc;

pub fn render(window: &Rc<Window>, overview: &HostOverview) {
    window.dismiss_history_popover();
    clear(&window.tree);
    for pending in &overview.pending_dispatches {
        let strip = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        strip.add_css_class("notice");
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
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let warning = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        warning.add_css_class("warning-icon");
        warning.set_valign(gtk4::Align::Center);
        let label = label(&headline);
        label.add_css_class("notice-title");
        label.set_tooltip_text(Some(tip));
        header.append(&warning);
        header.append(&label);
        strip.append(&header);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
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
                move |_| {
                    window.confirm_dispatch(job.clone(), allow);
                }
            ));
            actions.append(&button);
        }
        strip.append(&actions);
        window.tree.append(&strip);
    }

    for (role, key) in [
        (Role::L1, Key::L1Section),
        (Role::L2Interactive, Key::L2Section),
        (Role::L3, Key::L3Section),
    ] {
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        section.add_css_class("workspace-section");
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

fn workspace_rows(
    window: &Rc<Window>,
    overview: &HostOverview,
    workspace: &WorkspaceOverview,
    section: &gtk4::Box,
) {
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    head.add_css_class("workspace-head");
    let id = workspace.id.clone();
    let row = gtk4::Button::new();
    row.add_css_class("flat");
    row.add_css_class("workspace-root");
    row.set_hexpand(true);
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = gtk4::Image::from_icon_name("folder-symbolic");
    icon.add_css_class("tree-icon");
    content.append(&icon);
    let name = label(&workspace.id);
    name.add_css_class("workspace-name");
    content.append(&name);
    row.set_child(Some(&content));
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
    let history = icon_button("document-open-recent-symbolic", Key::HistoryBtn);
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

    let mut open: Vec<&SessionOverview> = overview
        .sessions
        .iter()
        .filter(|session| session.workspace == id)
        .collect();
    open.sort_by_key(|session| session.role == Role::L2Handoff);
    let has_sessions = !open.is_empty();

    for session in open {
        section.append(&session_row(window, session, false));
        if workspace.role != Role::L2Interactive {
            continue;
        }
        let children: Vec<&SessionOverview> = overview
            .sessions
            .iter()
            .filter(|child| child.parent_session_id.as_deref() == Some(&session.session_id))
            .collect();
        let direct_children: Vec<&SessionOverview> = children
            .iter()
            .copied()
            .filter(|child| child.batch_id.is_none())
            .collect();
        let batches: Vec<_> = overview
            .batches
            .iter()
            .filter(|batch| batch.parent_session_id == session.session_id)
            .collect();
        if direct_children.is_empty() && batches.is_empty() {
            continue;
        }
        let nested = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        nested.add_css_class("child-sessions-group");
        for child in direct_children {
            nested.append(&session_row(window, child, true));
        }
        for batch in batches {
            let detail = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            detail.add_css_class("batch-children");
            for child in children
                .iter()
                .copied()
                .filter(|child| child.batch_id.as_deref() == Some(&batch.batch_id))
            {
                detail.append(&session_row(window, child, true));
            }
            let caption = batch_caption(batch.completed, batch.total);
            let expander = gtk4::Expander::new(Some(&caption));
            expander.add_css_class("batch-row");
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
            nested.append(&expander);
        }
        section.append(&nested);
    }

    let tasks: Vec<_> = overview
        .tasks
        .iter()
        .filter(|task| task.workspace == id)
        .collect();
    if !tasks.is_empty() {
        let task_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        task_group.add_css_class("task-group");
        if has_sessions {
            task_group.add_css_class("has-sessions");
        }
        for task in tasks {
            let (badge, tone) = if task.derived.awaiting_approval {
                (text(Key::ApprovalLabel), "attention")
            } else {
                (
                    i18n::status(task.derived.status),
                    task_status_class(task.derived.status),
                )
            };
            let item = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            item.add_css_class("task-row");
            let name = label(&task.title);
            name.add_css_class("task-name");
            name.set_tooltip_text(Some(&task.task_id));
            item.append(&name);
            let status = gtk4::Label::new(Some(badge));
            status.add_css_class("task-pill");
            status.add_css_class(tone);
            status.set_valign(gtk4::Align::Center);
            item.append(&status);
            if task.derived.status == TaskStatus::NeedsHuman {
                let button = icon_button("object-select-symbolic", Key::SignBtn);
                button.add_css_class("task-sign-btn");
                let workspace = task.workspace.clone();
                let task_id = task.task_id.clone();
                button.connect_clicked(glib::clone!(
                    #[weak]
                    window,
                    move |_| {
                        window.sign_off(workspace.clone(), task_id.clone());
                    }
                ));
                item.append(&button);
            }
            task_group.append(&item);
        }
        section.append(&task_group);
    }
}

fn task_status_class(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Running => "running",
        TaskStatus::NeedsHuman | TaskStatus::Rework | TaskStatus::Blocked => "attention",
        TaskStatus::Completed => "completed",
        TaskStatus::Pending | TaskStatus::PendingVerification => "inactive",
    }
}

pub fn session_state(session: &SessionOverview) -> (Key, &'static str) {
    if !session.protocol.pending_approvals.is_empty() {
        (Key::ApprovalLabel, "attention")
    } else if session.waiting_reply {
        (Key::ReplyLabel, "attention")
    } else if session.protocol.exit.is_some() {
        (Key::ExitedLabel, "inactive")
    } else {
        (Key::RunningLabel, "running")
    }
}

pub fn label(value: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(value));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label
}

fn session_row(window: &Rc<Window>, session: &SessionOverview, child: bool) -> gtk4::Button {
    let row = gtk4::Button::new();
    row.add_css_class("flat");
    row.add_css_class("session-row");
    if child {
        row.add_css_class("child-session");
    }
    if window.active.borrow().as_ref() == Some(&session.session_id) {
        row.add_css_class("selected-session");
    }
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name = session_display_name(session, child);
    let name_label = label(&name);
    name_label.add_css_class("session-name");
    content.append(&name_label);

    let (state, class) = session_state(session);
    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pill.set_valign(gtk4::Align::Center);
    pill.add_css_class("status-pill");
    pill.add_css_class(class);
    let lamp = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    lamp.set_valign(gtk4::Align::Center);
    lamp.add_css_class("lamp");
    lamp.add_css_class(class);
    let state_label = gtk4::Label::new(Some(text(state)));
    state_label.add_css_class("status-pill-text");
    pill.append(&lamp);
    pill.append(&state_label);
    content.append(&pill);

    if session.protocol.pending_inbox_count > 0 {
        let inbox = gtk4::Label::new(Some(&session.protocol.pending_inbox_count.to_string()));
        inbox.set_tooltip_text(Some(text(Key::ChatQueuedBadgeLabel)));
        inbox.add_css_class("inbox-badge");
        inbox.add_css_class("numeric");
        inbox.set_valign(gtk4::Align::Center);
        content.append(&inbox);
    }
    row.set_child(Some(&content));
    let id = session.session_id.clone();
    row.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| window.select(&id)
    ));
    row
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
        return match detail {
            Some(detail) => format!("{} · {detail}", text(Key::HandoffLabel)),
            None => text(Key::HandoffLabel).to_owned(),
        };
    }
    match &session.task_id {
        Some(task) if session.role == Role::Verify => {
            format!("{} · {}", text(Key::VerifyLabel), task)
        }
        Some(task) if child => session.cwd.file_name().map_or_else(
            || task.clone(),
            |name| format!("{task} · {}", name.to_string_lossy()),
        ),
        Some(task) => task.clone(),
        None => session.engine.clone(),
    }
}

pub fn batch_caption(completed: usize, total: usize) -> String {
    format!("{} {completed}/{total}", text(Key::BatchLabel))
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
