use crate::config::PtyInject;
use std::{collections::VecDeque, io, time::Instant};

const MAX_ENVELOPE_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct InjectionQueue {
    pending: VecDeque<String>,
    pub(crate) pasted: Option<Pasted>,
    pub(crate) manual: bool,
}

pub(crate) struct Pasted {
    pub submit_after: Instant,
    pub input_revision: u64,
    pub paused: bool,
}

impl InjectionQueue {
    pub fn enqueue(&mut self, envelope: String, settings: &PtyInject) -> io::Result<()> {
        self.check(&envelope, settings)?;
        self.pending.push_back(envelope);
        Ok(())
    }

    pub(crate) fn check(&self, envelope: &str, settings: &PtyInject) -> io::Result<()> {
        if envelope.is_empty()
            || envelope.len() > MAX_ENVELOPE_BYTES
            || envelope
                .chars()
                .any(|char| char.is_control() || matches!(char, '\u{2028}' | '\u{2029}'))
            || settings.submit_byte == b'\n'
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a single PTY envelope without control characters or LF submission",
            ));
        }
        Ok(())
    }

    pub fn pending_inbox_count(&self) -> usize {
        self.pending.len()
    }

    pub fn force_next(&mut self) {
        self.manual = true;
    }

    pub(crate) fn front(&self) -> Option<&str> {
        self.pending.front().map(String::as_str)
    }

    pub(crate) fn submitted(&mut self) {
        self.pending.pop_front();
        self.pasted = None;
        self.manual = false;
    }
}
