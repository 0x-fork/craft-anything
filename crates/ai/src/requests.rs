//! One record for each HTTP call to an API backend. Recording never fails the call.

use crate::model::Usage;
use craft_anything_engine::ai_requests::{self, AiRequest, RequestResult, RequestType};
use craft_anything_engine::journal;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::Mutex;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

const RATE_WINDOW: Duration = Duration::from_secs(60);
const KEPT: usize = 50;

/// One table for the whole process, so every chat, build and worker on a backend counts together.
static TABLE: Mutex<Table> = Mutex::new(Table { starts: BTreeMap::new(), newest: None, finished: VecDeque::new() });

#[derive(Debug)]
struct Table {
    starts: BTreeMap<String, VecDeque<Instant>>,
    newest: Option<String>,
    finished: VecDeque<AiRequest>,
}

fn table() -> craft_anything_platform::sync::MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The requests of this process to API backends. Other apps and processes aren't in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub newest: Option<String>,
    /// For each backend that sent a request: how many started in the 60 seconds before.
    pub rates: BTreeMap<String, usize>,
    pub finished: Vec<AiRequest>,
}

pub fn live(now: Instant) -> Live {
    let table = table();
    let within = |at: &&Instant| **at <= now && now.duration_since(**at) < RATE_WINDOW;
    Live {
        newest: table.newest.clone(),
        rates: table.starts.iter().map(|(backend, at)| (backend.clone(), at.iter().filter(within).count())).collect(),
        finished: table.finished.iter().cloned().collect(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tag {
    pub request_type: RequestType,
    pub retry: bool,
    pub held: Duration,
    pub project: Option<PathBuf>,
}

impl Tag {
    pub fn of(request_type: RequestType) -> Tag {
        Tag { request_type, ..Tag::default() }
    }

    pub fn to(&self, request_type: RequestType) -> Tag {
        Tag { request_type, retry: false, held: Duration::ZERO, ..self.clone() }
    }

    pub fn again(&self) -> Tag {
        Tag { retry: true, held: Duration::ZERO, ..self.clone() }
    }

    pub fn held_for(&self, more: Duration) -> Tag {
        Tag { held: self.held.saturating_add(more), ..self.clone() }
    }
}

/// The send functions take `Option<Count>`: `None` is a call that isn't counted.
#[derive(Debug, Clone, Copy)]
pub struct Count<'a> {
    pub backend: &'a str,
    pub model: &'a str,
    pub tag: &'a Tag,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Reported {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

impl Reported {
    /// `Usage::input_tokens` leaves out the cached ones, so they are added back.
    pub(crate) fn from_usage(usage: Usage, said: (bool, bool)) -> Reported {
        let input = usage.input_tokens.saturating_add(usage.cache_read_tokens).saturating_add(usage.cache_write_tokens);
        Reported { input: said.0.then_some(input), output: said.1.then_some(usage.output_tokens) }
    }
}

/// Records itself once: when finished, or as failed if dropped first.
#[derive(Debug)]
pub struct Call {
    open: Option<Box<Open>>,
}

#[derive(Debug)]
struct Open {
    record: AiRequest,
    project: Option<PathBuf>,
    sent: Instant,
}

impl Call {
    pub(crate) fn start(count: Option<Count<'_>>) -> Call {
        let open = count.map(|c| {
            let (_, date, time) = journal::now_utc();
            let record = AiRequest {
                started: format!("{date}T{time}Z"),
                backend: c.backend.to_string(),
                model: c.model.to_string(),
                request_type: c.tag.request_type,
                retry: c.tag.retry,
                held_ms: millis(c.tag.held),
                first_data_ms: None,
                first_text_ms: None,
                total_ms: 0,
                result: RequestResult::Failed,
                status: None,
                retry_after_secs: None,
                input_tokens: None,
                output_tokens: None,
            };
            let sent = Instant::now();
            let mut table = table();
            let starts = table.starts.entry(record.backend.clone()).or_default();
            while starts.front().is_some_and(|at| sent.duration_since(*at) >= RATE_WINDOW) {
                starts.pop_front();
            }
            starts.push_back(sent);
            table.newest = Some(record.backend.clone());
            Box::new(Open { record, project: c.tag.project.clone(), sent })
        });
        Call { open }
    }

    pub(crate) fn retried(&mut self) {
        if let Some(open) = &mut self.open {
            open.record.retry = true;
        }
    }

    pub(crate) fn answered(&mut self, status: u16) {
        if let Some(open) = &mut self.open {
            open.record.status = Some(status);
        }
    }

    pub(crate) fn first_data(&mut self) {
        if let Some(open) = &mut self.open {
            open.record.first_data_ms.get_or_insert(millis(open.sent.elapsed()));
        }
    }

    pub(crate) fn first_text(&mut self) {
        if let Some(open) = &mut self.open {
            open.record.first_text_ms.get_or_insert(millis(open.sent.elapsed()));
        }
    }

    pub(crate) fn retry_after(&mut self, secs: u64) {
        if let Some(open) = &mut self.open {
            open.record.retry_after_secs = Some(secs);
        }
    }

    pub(crate) fn tokens(&mut self, reported: Reported) {
        if let Some(open) = &mut self.open {
            open.record.input_tokens = reported.input;
            open.record.output_tokens = reported.output;
        }
    }

    pub(crate) fn finish<T>(mut self, result: &Result<T, ToolError>) {
        let refused = self.open.as_ref().is_some_and(|open| open.record.status == Some(429));
        let how = match result {
            Ok(_) => RequestResult::Success,
            Err(e) if e.code == ErrorCode::Cancelled => RequestResult::Stopped,
            Err(e) if refused => {
                // Some services give the time only in their message.
                if let Some(open) = &mut self.open
                    && open.record.retry_after_secs.is_none()
                {
                    open.record.retry_after_secs = crate::failure::retry_after(&e.message);
                }
                RequestResult::RateLimited
            }
            Err(_) => RequestResult::Failed,
        };
        self.close(how);
    }

    fn close(&mut self, result: RequestResult) {
        let Some(open) = self.open.take() else { return };
        let Open { mut record, project, sent } = *open;
        record.result = result;
        record.total_ms = millis(sent.elapsed());
        if let Some(root) = project {
            ai_requests::record(&root, &record);
        }
        let mut table = table();
        table.finished.push_front(record);
        table.finished.truncate(KEPT);
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

impl Drop for Call {
    fn drop(&mut self) {
        self.close(RequestResult::Failed);
    }
}
