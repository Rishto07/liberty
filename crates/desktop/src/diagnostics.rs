//! Sanitized in-memory diagnostics ring buffer. Never logs prompts, source code, responses, or credentials.
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_DIAGNOSTICS: usize = 64;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiagnosticEntry {
    pub timestamp_ms: u64,
    pub level: &'static str,
    pub component: &'static str,
    pub message: String,
}

#[derive(Clone, Default)]
pub struct DiagnosticLog {
    entries: Arc<Mutex<VecDeque<DiagnosticEntry>>>,
}

/// Redacts common bearer/token patterns and enforces a bounded message length.
pub fn sanitize_message(raw: &str) -> String {
    let mut out = raw.replace(['\r', '\n'], " ");
    let lower = out.to_ascii_lowercase();
    for marker in ["bearer ", "liberty_local_token=", "liberty_handoff_token="] {
        if let Some(pos) = lower.find(marker) {
            let start = pos + marker.len();
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '"' || c == '\'')
                .map_or(out.len(), |i| start + i);
            out.replace_range(start..end, "[REDACTED]");
            return sanitize_truncate(&out);
        }
    }
    sanitize_truncate(&out)
}

fn sanitize_truncate(s: &str) -> String {
    const MAX_LEN: usize = 240;
    if s.chars().count() <= MAX_LEN {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(MAX_LEN).collect();
        t.push('…');
        t
    }
}

impl DiagnosticLog {
    pub fn record(&self, level: &'static str, component: &'static str, message: impl AsRef<str>) {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let entry = DiagnosticEntry {
            timestamp_ms,
            level,
            component,
            message: sanitize_message(message.as_ref()),
        };
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_DIAGNOSTICS {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    pub fn info(&self, component: &'static str, message: impl AsRef<str>) {
        self.record("info", component, message);
    }

    pub fn warn(&self, component: &'static str, message: impl AsRef<str>) {
        self.record("warn", component, message);
    }

    pub fn error(&self, component: &'static str, message: impl AsRef<str>) {
        self.record("error", component, message);
    }

    pub fn snapshot(&self) -> Vec<DiagnosticEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}
