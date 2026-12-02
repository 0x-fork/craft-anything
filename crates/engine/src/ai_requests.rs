//! The record of one request to an AI backend: the AI layer writes it to the project journal, and
//! `project_ai_requests_show` reads it back. It holds no prompt or reply text, header, key,
//! address or error message.

use crate::journal;
use craft_anything_evidence::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// What a request was for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestType {
    #[default]
    ModelReply,
}

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestResult {
    Success,
    Failed,
}

/// One finished request. A value that isn't known is absent, never zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRequest {
    /// When it was sent, UTC.
    pub started: String,
    /// The backend's name in the settings.
    pub backend: String,
    pub model: String,
    #[serde(rename = "type")]
    pub request_type: RequestType,
    pub total_ms: u64,
    pub result: RequestResult,
    /// The HTTP status, when the service answered.
    pub status: Option<u16>,
    /// Every input token the service reported, cached ones included.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// Append `request` to the journal of the project at `root`. Best effort, as any journal entry: it
/// never fails, and it doesn't wait for the session.
pub fn record(root: &Path, request: &AiRequest) {
    match serde_json::to_value(request) {
        Ok(entry) => journal::append(root, journal::AI_REQUEST, entry),
        Err(e) => log::warn!("couldn't record a request: {e}"),
    }
}

/// The request records of a project.
#[derive(Debug, Default)]
pub struct Recorded {
    /// Newest first.
    pub requests: Vec<AiRequest>,
    /// Journal entries, or whole journal days, that couldn't be read.
    pub unreadable: u64,
}

/// Read the request records of the days in `days` (oldest first, as [`journal::days`] lists them).
/// `check` is asked before each day, so a long journal can be stopped.
pub fn read(root: &Path, days: &[String], mut check: impl FnMut() -> Result<(), ToolError>) -> Result<Recorded, ToolError> {
    let mut found = Recorded::default();
    for day in days.iter().rev() {
        check()?;
        let Ok(bytes) = std::fs::read(journal::journal_dir(root).join(format!("{day}.jsonl"))) else {
            found.unreadable = found.unreadable.saturating_add(1);
            continue;
        };
        for line in bytes.split(|b| *b == b'\n').rev().filter(|line| !line.trim_ascii().is_empty()) {
            let Ok(entry) = serde_json::from_slice::<Value>(line) else {
                found.unreadable = found.unreadable.saturating_add(1);
                continue;
            };
            if entry.get("kind").and_then(Value::as_str) != Some(journal::AI_REQUEST) {
                continue;
            }
            match serde_json::from_value(entry) {
                Ok(request) => found.requests.push(request),
                Err(_) => found.unreadable = found.unreadable.saturating_add(1),
            }
        }
    }
    Ok(found)
}
