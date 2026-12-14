//! Recognize active approval dialogs from the visible terminal viewport.

use crate::engines::EngineAdapter;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum ApprovalTarget {
    Command(String),
    Tool(String),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum ApprovalFrame {
    None,
    Uncertain,
    Active {
        target: ApprovalTarget,
        single_selected: bool,
        confirm: u8,
        cancel: u8,
    },
}

pub fn detect(adapter: EngineAdapter, screen: &vt100::Screen) -> ApprovalFrame {
    // Scrollback can be displayed by a consumer, but cannot authorize a key.
    if screen.scrollback() != 0 {
        return ApprovalFrame::Uncertain;
    }
    let (_, columns) = screen.size();
    let raw: Vec<_> = screen.rows(0, columns).collect();
    let lines: Vec<_> = raw.iter().map(|line| trim_frame(line)).collect();
    match adapter {
        EngineAdapter::Agy => {
            if let Some(start) = lines
                .iter()
                .rposition(|line| *line == "Requesting permission for:")
            {
                let body = &lines[start + 1..];
                let Some(question) = body.iter().position(|line| *line == "Run this command?")
                else {
                    return ApprovalFrame::Uncertain;
                };
                let command = one_line(&body[..question]);
                if (start + 1..start + 1 + question).any(|row| screen.row_wrapped(row as u16)) {
                    return ApprovalFrame::Uncertain;
                }
                menu(
                    &body[question + 1..],
                    command.map(ApprovalTarget::Command),
                    "1. Yes, run command",
                    "No, cancel",
                    ">",
                    b'\r',
                )
            } else if let Some(question) = lines
                .iter()
                .rposition(|line| *line == "Allow calling this tool?")
            {
                let name = lines[..question].iter().rev().find(|line| !line.is_empty());
                let target = name
                    .filter(|_| lines[..question].contains(&"MCP"))
                    .map(|name| ApprovalTarget::Tool((*name).into()));
                menu(
                    &lines[question + 1..],
                    target,
                    "1. Yes, allow tool call",
                    "No, deny tool call",
                    ">",
                    b'\r',
                )
            } else if lines.contains(&"MCP")
                && lines
                    .iter()
                    .any(|line| line.contains("Yes, allow tool call"))
            {
                ApprovalFrame::Uncertain
            } else {
                ApprovalFrame::None
            }
        }
        EngineAdapter::Codex => {
            let Some(start) = lines
                .iter()
                .rposition(|line| *line == "Would you like to run the following command?")
            else {
                return ApprovalFrame::None;
            };
            let body = &lines[start + 1..];
            let Some((index, command)) = body
                .iter()
                .enumerate()
                .find_map(|(index, line)| line.strip_prefix("$ ").map(|command| (index, command)))
            else {
                return ApprovalFrame::Uncertain;
            };
            if screen.row_wrapped((start + index + 1) as u16)
                || !body[index + 1..]
                    .iter()
                    .find(|line| !line.is_empty())
                    .is_some_and(|line| {
                        line.trim_start_matches('›')
                            .trim_start()
                            .starts_with("1. Yes, proceed (y)")
                    })
                || !body.contains(&"Press enter to confirm or esc to cancel")
            {
                return ApprovalFrame::Uncertain;
            }
            menu(
                &body[index + 1..],
                Some(ApprovalTarget::Command(command.into())),
                "1. Yes, proceed (y)",
                "No, and tell Codex",
                "›",
                b'y',
            )
        }
        EngineAdapter::Omp => {
            let Some(start) = lines
                .iter()
                .rposition(|line| line.starts_with("Allow tool: "))
            else {
                return ApprovalFrame::None;
            };
            let body = &lines[start + 1..];
            let command = body.first().and_then(|line| line.strip_prefix("Command: "));
            let label = lines[start]
                .strip_prefix("Allow tool: ")
                .unwrap_or_default()
                .split_whitespace()
                .next()
                .unwrap_or_default();
            let target = if let Some(command) = command {
                if screen.row_wrapped((start + 1) as u16)
                    || body[1..]
                        .iter()
                        .find(|line| !line.is_empty())
                        .is_none_or(|line| line.trim_start_matches('❯').trim_start() != "Approve")
                {
                    return ApprovalFrame::Uncertain;
                }
                Some(ApprovalTarget::Command(command.into()))
            } else if body
                .iter()
                .find(|line| !line.is_empty())
                .is_some_and(|line| line.trim_start_matches('❯').trim_start() == "Approve")
            {
                Some(ApprovalTarget::Tool(label.into()))
            } else {
                None
            };
            menu(body, target, "Approve", "Deny", "❯", b'\r')
        }
        EngineAdapter::Configured => ApprovalFrame::None,
    }
}

fn trim_frame(line: &str) -> &str {
    line.trim()
        .trim_matches(['╭', '╰', '╮', '╯', '│', '─', '├', '┤'])
        .trim()
}

fn one_line(lines: &[&str]) -> Option<String> {
    let mut nonblank = lines.iter().copied().filter(|line| !line.is_empty());
    let line = nonblank.next()?;
    nonblank.next().is_none().then(|| line.to_owned())
}

fn menu(
    lines: &[&str],
    target: Option<ApprovalTarget>,
    allow: &str,
    deny: &str,
    marker: &str,
    key: u8,
) -> ApprovalFrame {
    let Some(target) = target else {
        return ApprovalFrame::Uncertain;
    };
    let Some(allow_index) = lines
        .iter()
        .position(|line| line.trim_start_matches(marker).trim_start() == allow)
    else {
        return ApprovalFrame::Uncertain;
    };
    let suffix = &lines[allow_index + 1..];
    if !suffix.iter().any(|line| line.contains(deny)) {
        return ApprovalFrame::Uncertain;
    }
    let selected = lines[allow_index].starts_with(marker);
    if selected && suffix.iter().any(|line| line.starts_with(marker)) {
        return ApprovalFrame::Uncertain;
    }
    if !selected && !suffix.iter().any(|line| line.starts_with(marker)) {
        return ApprovalFrame::Uncertain;
    }
    ApprovalFrame::Active {
        target,
        single_selected: selected,
        confirm: key,
        cancel: 0x1b,
    }
}
