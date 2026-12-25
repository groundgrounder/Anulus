use crate::{
    guardrails::BriefVersion,
    paths::{OPEN_NOFOLLOW_NONBLOCK, identifier},
};
use chrono::NaiveDate;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const MAX_LIGHT_HEADER_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum HeaderKind<'a> {
    Brief {
        tier: &'a str,
    },
    Report {
        artifact_version: &'a str,
        status: &'a str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct LightHeader<'a> {
    pub task_id: &'a str,
    pub brief_version: BriefVersion,
    pub date: NaiveDate,
    pub kind: HeaderKind<'a>,
}

fn valid_field(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control) && !value.contains('·')
}

pub(crate) fn validate_report_artifact(artifact_version: &str) -> io::Result<()> {
    if !valid_field(artifact_version) {
        return Err(invalid("invalid report header fields"));
    }
    Ok(())
}

/// Prepend the header and a blank line. Returns whether the file changed.
/// The original bytes, including any opening heading and newline style, are retained.
pub fn ensure_light_header(path: &Path, header: LightHeader<'_>) -> io::Result<bool> {
    let line = match header.kind {
        HeaderKind::Brief { tier } if valid_field(tier) => {
            format!(
                "> {} · {} · {tier} · {}\n\n",
                header.task_id, header.brief_version, header.date
            )
        }
        HeaderKind::Report {
            artifact_version,
            status,
        } if valid_field(status) => {
            validate_report_artifact(artifact_version)?;
            format!(
                "> {} · {} · {artifact_version} · {} · {status}\n\n",
                header.task_id, header.brief_version, header.date
            )
        }
        _ => return Err(invalid("invalid light header fields")),
    };
    if !identifier(header.task_id) || header.date.to_string().len() != 10 {
        return Err(invalid("invalid task ID or date"));
    }

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    loop {
        let pre = fs::symlink_metadata(path)?;
        if !pre.is_file() {
            return Err(invalid("light header requires a regular file"));
        }
        if pre.len() > MAX_LIGHT_HEADER_BYTES {
            return Err(invalid("light header document exceeds 4 MiB limit"));
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
            .open(path)?;
        file.lock()?;
        let metadata = file.metadata()?;
        let current = fs::symlink_metadata(path)?;
        if !metadata.is_file() || !current.is_file() {
            return Err(invalid("light header requires a regular file"));
        }
        if (current.dev(), current.ino()) != (metadata.dev(), metadata.ino()) {
            // Another caller installed a newer version while this one waited.
            continue;
        }
        if metadata.len() > MAX_LIGHT_HEADER_BYTES {
            return Err(invalid("light header document exceeds 4 MiB limit"));
        }
        let mut body = Vec::new();
        (&file)
            .take(MAX_LIGHT_HEADER_BYTES + 1)
            .read_to_end(&mut body)?;
        if body.len() as u64 > MAX_LIGHT_HEADER_BYTES {
            return Err(invalid("light header document exceeds 4 MiB limit"));
        }
        let text = std::str::from_utf8(&body).map_err(|_| invalid("document is not UTF-8"))?;
        if text
            .lines()
            .next()
            .is_some_and(|first| has_header(first, header.kind))
        {
            return Ok(false);
        }
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        let body = if let Some(text) = text.strip_prefix('\u{feff}') {
            temporary.write_all("\u{feff}".as_bytes())?;
            text.as_bytes()
        } else {
            &body
        };
        temporary.write_all(line.as_bytes())?;
        temporary.write_all(body)?;
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        File::open(parent)?.sync_all()?;
        return Ok(true);
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn has_header(line: &str, kind: HeaderKind<'_>) -> bool {
    let Some(line) = line.trim_start_matches('\u{feff}').strip_prefix("> ") else {
        return false;
    };
    let fields: Vec<_> = line.split(" · ").collect();
    let expected_fields = match kind {
        HeaderKind::Brief { .. } => 4,
        HeaderKind::Report { .. } => 5,
    };
    fields.len() == expected_fields
        && identifier(fields[0])
        && fields[1].parse::<BriefVersion>().is_ok()
        && !fields[2].trim().is_empty()
        && fields[3].len() == 10
        && NaiveDate::parse_from_str(fields[3], "%Y-%m-%d").is_ok()
        && fields.get(4).is_none_or(|status| !status.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::{HeaderKind, has_header};

    #[test]
    fn recognizes_real_headers_without_treating_arbitrary_quotes_as_metadata() {
        let brief = HeaderKind::Brief { tier: "严格" };
        let report = HeaderKind::Report {
            artifact_version: "artifact",
            status: "待验收",
        };
        assert!(has_header(
            "\u{feff}> TASK-1 · v2 · 严格 · 2026-05-12",
            brief
        ));
        assert!(!has_header(
            "> TASK-1 · v2 · artifact · 2026-05-12 · 待验收",
            brief
        ));
        assert!(has_header(
            "> TASK-1 · v2 · artifact · 2026-05-12 · 待验收",
            report
        ));
        assert!(!has_header("> TASK-1 · v2 · 严格 · 2026-05-12", report));
        assert!(!has_header("> TASK-1 · v0 · 严格 · 2026-05-12", brief));
        assert!(!has_header(
            "> TASK-1 · v2 · artifact · 2026-02-30 · 待验收",
            report
        ));
        assert!(!has_header(
            "> A quotation · with · several · separators",
            brief
        ));
    }
}
