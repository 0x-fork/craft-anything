//! One record for each HTTP call to an API backend. It is made where the call happens
//! ([`crate::http`]), so a caller can't skip it, and it never fails the call.

use crate::model::Usage;
use craft_anything_engine::ai_requests::{self, AiRequest, RequestResult, RequestType};
use craft_anything_engine::journal;
use craft_anything_evidence::ToolError;
use std::path::PathBuf;
use std::time::Instant;

/// What the caller of a request says about it.
#[derive(Debug, Clone, Default)]
pub struct Tag {
    /// The project whose journal gets the record; none keeps it out of every journal.
    pub project: Option<PathBuf>,
}

/// A call that is counted. The functions that send a request take `Option<Count>`: `None` is a
/// call that isn't counted, such as one to a server that isn't set up as an AI.
#[derive(Debug, Clone, Copy)]
pub struct Count<'a> {
    /// The backend's name in the settings.
    pub backend: &'a str,
    pub model: &'a str,
    pub tag: &'a Tag,
}

/// The tokens a service reported for a request; absent when it didn't say.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reported {
    /// Every input token, cached ones included.
    pub input: Option<u64>,
    pub output: Option<u64>,
}

impl Reported {
    /// From a stream's usage, whose `input_tokens` leaves out the cached ones. `said` is whether the
    /// service gave the input and the output count.
    pub(crate) fn from_usage(usage: Usage, said: (bool, bool)) -> Reported {
        let input = usage.input_tokens.saturating_add(usage.cache_read_tokens).saturating_add(usage.cache_write_tokens);
        Reported { input: said.0.then_some(input), output: said.1.then_some(usage.output_tokens) }
    }
}

/// A request in flight. It records itself once: when [`Call::finish`]ed, or as failed when
/// dropped before that.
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
    /// Call this as the request is sent.
    pub(crate) fn start(count: Option<Count<'_>>) -> Call {
        let open = count.map(|c| {
            let (_, date, time) = journal::now_utc();
            let record = AiRequest {
                started: format!("{date}T{time}Z"),
                backend: c.backend.to_string(),
                model: c.model.to_string(),
                request_type: RequestType::ModelReply,
                total_ms: 0,
                result: RequestResult::Failed,
                status: None,
                input_tokens: None,
                output_tokens: None,
            };
            Box::new(Open { record, project: c.tag.project.clone(), sent: Instant::now() })
        });
        Call { open }
    }

    /// The service answered with this HTTP status.
    pub(crate) fn answered(&mut self, status: u16) {
        if let Some(open) = &mut self.open {
            open.record.status = Some(status);
        }
    }

    pub(crate) fn tokens(&mut self, reported: Reported) {
        if let Some(open) = &mut self.open {
            open.record.input_tokens = reported.input;
            open.record.output_tokens = reported.output;
        }
    }

    /// The request ended with `result`. Only how it ended is kept, never the error's words.
    pub(crate) fn finish<T>(mut self, result: &Result<T, ToolError>) {
        self.close(if result.is_ok() { RequestResult::Success } else { RequestResult::Failed });
    }

    fn close(&mut self, result: RequestResult) {
        let Some(open) = self.open.take() else { return };
        let Open { mut record, project, sent } = *open;
        record.result = result;
        record.total_ms = u64::try_from(sent.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some(root) = project {
            ai_requests::record(&root, &record);
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.close(RequestResult::Failed);
    }
}
