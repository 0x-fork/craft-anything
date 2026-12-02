//! Seam A of the request records: AI work in a project against a stand-in server, then what
//! `project_ai_requests_show` returns.

use super::*;
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::{CallOptions, Caller};

const PROMPT: &str = "zebra-prompt-9137";
const REPLY: &str = "walrus-reply-4482";
const KEY: &str = "sk-narwhal-key-7761";

/// A hub with a project open, and the temporary folders it lives in.
fn hub_with_project() -> (AiHub, tempfile::TempDir, tempfile::TempDir) {
    let (h, config) = hub();
    let dir = tempfile::tempdir().unwrap();
    let project = Project::create(&dir.path().join("p.cany"), "Requests", Purpose::Education).unwrap();
    h.engine.session().open_project(project).unwrap();
    (h, config, dir)
}

/// One chat reply, with the service's token counts when `usage` says so.
fn reply(usage: bool) -> String {
    let mut chunks = vec![json!({"choices":[{"delta":{"content":REPLY}}]}), json!({"choices":[{"delta":{},"finish_reason":"stop"}]})];
    if usage {
        chunks.push(json!({"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":8}}));
    }
    chat_sse(&chunks)
}

fn ask(h: &AiHub, backend: &str) {
    let mut chat = h.start(Some(backend), false).unwrap();
    run(&mut chat, PROMPT);
}

fn show(h: &AiHub, params: Value) -> Value {
    h.engine.call("project_ai_requests_show", params, CallOptions::new(Caller::Cli)).unwrap().to_json()["result"].clone()
}

fn journal_files(project: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(project.join("journal")).unwrap().map(|f| f.unwrap().path()).collect()
}

#[test]
fn a_model_reply_in_a_project_is_recorded_and_read_by_the_tool() {
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true))]);
    let (h, _config, dir) = hub_with_project();
    add(&h, "Requests-ok", BackendKind::OpenaiCompatible, &url, Some(KEY));
    ask(&h, "Requests-ok");

    let shown = show(&h, json!({}));
    assert_eq!(shown["request_count"], 1, "{shown}");
    let record = &shown["requests"][0];
    assert_eq!(record["backend"], "Requests-ok", "{record}");
    assert_eq!(record["type"], "model_reply");
    assert_eq!(record["result"], "success");
    assert_eq!(record["status"], 200);
    assert_eq!((&record["input_tokens"], &record["output_tokens"]), (&json!(120), &json!(8)));
    assert!(record["started"].as_str().is_some_and(|s| s.ends_with('Z')) && record["total_ms"].is_u64(), "{record}");
    assert!(shown["covers"].as_str().unwrap().contains("finished requests"), "{shown}");
    assert_eq!(shown["partial"], false);

    // The records alone: other journal entries keep the prompt, but a request record never does.
    let root = dir.path().join("p.cany");
    let records: String = journal_files(&root)
        .iter()
        .flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(str::to_string).collect::<Vec<_>>())
        .filter(|line| serde_json::from_str::<Value>(line).unwrap()["kind"] == "ai_request")
        .collect();
    assert!(!records.is_empty());
    for secret in [PROMPT, REPLY, KEY, url.as_str(), "127.0.0.1"] {
        assert!(!records.contains(secret), "{secret} in {records}");
    }
}

#[test]
fn a_failed_request_and_unreported_tokens_are_recorded_as_such() {
    let refused = json!({"error":{"message":"walrus-error-text"}}).to_string();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(false)), (500, "application/json", refused)]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-bad", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-bad");
    ask(&h, "Requests-bad");

    let shown = show(&h, json!({"limit": 1}));
    assert_eq!(shown["request_count"], 2, "the count is of all records: {shown}");
    assert_eq!(shown["requests"].as_array().unwrap().len(), 1, "the output is bounded");
    assert_eq!(shown["next_offset"], 1);
    let failed = &shown["requests"][0];
    assert_eq!((&failed["result"], &failed["status"]), (&json!("failed"), &json!(500)), "newest first: {failed}");
    assert!(!shown.to_string().contains("walrus-error-text"), "{shown}");
    let older = &show(&h, json!({"offset": 1}))["requests"][0];
    assert_eq!(older["result"], "success");
    assert!(older["input_tokens"].is_null() && older["output_tokens"].is_null(), "unknown, not zero: {older}");
}

#[test]
fn the_tool_says_when_there_are_no_records_or_some_cannot_be_read() {
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true))]);
    let (h, _config, dir) = hub_with_project();
    let empty = show(&h, json!({}));
    assert_eq!(empty["request_count"], 0);
    assert!(empty["message"].as_str().unwrap().contains("No AI requests"), "{empty}");

    add(&h, "Requests-torn", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-torn");
    let file = journal_files(&dir.path().join("p.cany")).remove(0);
    let day = file.file_stem().unwrap().to_str().unwrap().to_string();
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("{\"kind\":\"ai_request\",\"backend\":\n");
    std::fs::write(&file, text).unwrap();
    let shown = show(&h, json!({"day": day}));
    assert_eq!((&shown["request_count"], &shown["partial"], &shown["unreadable_entries"]), (&json!(1), &json!(true), &json!(1)), "{shown}");
    assert_eq!(show(&h, json!({"day": "2001-01-01"}))["request_count"], 0);
}

#[test]
fn the_tool_runs_in_clean_room_mode() {
    assert!(craft_anything_engine::clean_room::allows("project_ai_requests_show"));
}
