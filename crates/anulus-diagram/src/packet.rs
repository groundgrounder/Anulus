//! Mermaid `packet-beta` / `packet`（网络/协议位段图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::ops::Range;

/// 协议包总位宽上限，防止恶意极大位段导致布局爆炸。
pub const MAX_PACKET_BITS: u32 = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketField {
    pub start_bit: u32,
    pub end_bit: u32,
    pub label: String,
    pub source_range: Range<usize>,
}

impl PacketField {
    pub const fn bit_len(&self) -> u32 {
        self.end_bit - self.start_bit + 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub fields: Vec<PacketField>,
    pub total_bits: u32,
    pub source_range: Range<usize>,
}

impl PacketDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for field in &mut self.fields {
            field.source_range = map(field.source_range.clone());
        }
    }
}

pub(crate) fn is_packet_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("packet-beta" | "packet")
    )
}

pub(crate) fn parse(source: &str) -> Result<PacketDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut fields: Vec<PacketField> = Vec::new();
    let mut next_bit: u32 = 0;
    let mut max_end: u32 = 0;
    let mut in_acc_descr = false;

    for raw in lines(source) {
        let line = statement(raw, &mut directive);
        if line.text.is_empty() {
            continue;
        }
        if in_acc_descr {
            if line.text.contains('}') {
                in_acc_descr = false;
            }
            continue;
        }

        if header_range.is_none() {
            let rest = strip_keyword(line.text, "packet-beta")
                .or_else(|| strip_keyword(line.text, "packet"))
                .ok_or_else(|| line.error("expected_packet_header"))?;
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_packet_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_packet_title"));
            }
            let parsed = unquote_packet_label(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_packet_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        let Some(colon) = outside_quotes(line.text, ":") else {
            return Err(line.error("expected_packet_field_colon"));
        };
        let spec = line.text[..colon].trim();
        let raw_label = line.text[colon + 1..].trim();
        if spec.is_empty() {
            return Err(line.error("missing_packet_bit_range"));
        }
        if raw_label.is_empty() {
            return Err(line.error("empty_packet_field_label"));
        }
        let label = unquote_packet_label(raw_label, line)?;
        if label.is_empty() {
            return Err(line.error("empty_packet_field_label"));
        }

        let (start_bit, end_bit) = parse_bit_spec(spec, next_bit, line)?;
        if end_bit >= MAX_PACKET_BITS {
            return Err(syntax(line.range(), "packet_bit_limit_exceeded"));
        }
        if fields
            .iter()
            .any(|f| start_bit <= f.end_bit && f.start_bit <= end_bit)
        {
            return Err(syntax(line.range(), "overlapping_packet_bits"));
        }
        next_bit = end_bit + 1;
        max_end = max_end.max(end_bit);
        fields.push(PacketField {
            start_bit,
            end_bit,
            label,
            source_range: line.range(),
        });
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_packet_header"));
    };
    if fields.is_empty() {
        return Err(syntax(header_range, "empty_packet_diagram"));
    }

    fields.sort_by_key(|f| f.start_bit);
    let total_bits = max_end + 1;

    Ok(PacketDiagram {
        title,
        title_range,
        fields,
        total_bits,
        source_range: header_range.start..source.len(),
    })
}

fn parse_bit_spec(spec: &str, next_bit: u32, line: Line<'_>) -> Result<(u32, u32), DiagramError> {
    if let Some(rest) = spec.strip_prefix('+') {
        let digits = rest.trim();
        let count: u32 = digits
            .parse()
            .map_err(|_| line.error("invalid_packet_bit_increment"))?;
        if count == 0 {
            return Err(line.error("zero_packet_bit_increment"));
        }
        if count > MAX_PACKET_BITS {
            return Err(line.error("packet_bit_limit_exceeded"));
        }
        let end = next_bit
            .checked_add(count)
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| line.error("packet_bit_limit_exceeded"))?;
        return Ok((next_bit, end));
    }

    if let Some((left, right)) = spec.split_once('-') {
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() || right.is_empty() || right.contains('-') {
            return Err(line.error("invalid_packet_bit_range"));
        }
        let start: u32 = left
            .parse()
            .map_err(|_| line.error("invalid_packet_bit_number"))?;
        let end: u32 = right
            .parse()
            .map_err(|_| line.error("invalid_packet_bit_number"))?;
        if start > end {
            return Err(line.error("reversed_packet_bit_range"));
        }
        return Ok((start, end));
    }

    let bit: u32 = spec
        .parse()
        .map_err(|_| line.error("invalid_packet_bit_number"))?;
    Ok((bit, bit))
}

fn unquote_packet_label(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(after_open) = trimmed.strip_prefix(open) {
            let Some(inner) = after_open.strip_suffix(close) else {
                return Err(line.error("unclosed_packet_quote"));
            };
            return Ok(unescape(inner).trim().to_owned());
        }
    }
    Ok(unescape(trimmed).trim().to_owned())
}
