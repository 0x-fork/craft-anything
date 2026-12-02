//! AI work against a stand-in server, then what the live table and `project_ai_requests_show` say.

use super::*;
use crate::requests::live;
use craft_anything_engine::ai_requests::{AiRequest, RequestType};
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::{CallOptions, Caller};

const PROMPT: &str = "zebra-prompt-9137";
const REPLY: &str = "walrus-reply-4482";
const KEY: &str = "sk-narwhal-key-7761";

fn hub_with_project() -> (AiHub, tempfile::TempDir, tempfile::TempDir) {
    let (h, config) = hub();
    let dir = tempfile::tempdir().unwrap();
    let project = Project::create(&dir.path().join("p.cany"), "Requests", Purpose::Education).unwrap();
    h.engine.session().open_project(project).unwrap();
    (h, config, dir)
}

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

fn replies(shown: &Value) -> Vec<Value> {
    shown["requests"].as_array().unwrap().iter().filter(|r| r["type"] == "model_reply").cloned().collect()
}

// The live table is shared by every test in the process, so each test names its own backend.
fn live_of(backend: &str) -> Vec<AiRequest> {
    live(Instant::now()).finished.into_iter().filter(|r| r.backend == backend).collect()
}

fn model_list() -> String {
    json!({"data":[{"id":"only-model"}]}).to_string()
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
    assert_eq!(shown["by_type"]["model_reply"], 1, "{shown}");
    let record = &replies(&shown)[0];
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
    assert_eq!(shown["by_type"]["model_reply"], 2, "the counts are of all records: {shown}");
    assert!(shown["request_count"].as_u64().unwrap() >= 2, "{shown}");
    assert_eq!(shown["requests"].as_array().unwrap().len(), 1, "the output is bounded");
    assert_eq!(shown["next_offset"], 1);
    let failed = &shown["requests"][0];
    assert_eq!((&failed["result"], &failed["status"]), (&json!("failed"), &json!(500)), "newest first: {failed}");
    assert!(!shown.to_string().contains("walrus-error-text"), "{shown}");
    let older = &replies(&show(&h, json!({})))[1];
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
    assert_eq!((&shown["by_type"]["model_reply"], &shown["partial"], &shown["unreadable_entries"]), (&json!(1), &json!(true), &json!(1)), "{shown}");
    assert_eq!(show(&h, json!({"day": "2001-01-01"}))["request_count"], 0);
}

#[test]
fn every_call_to_a_backend_is_counted_with_its_type() {
    let (url, _) = mock(vec![
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "application/json", model_list()),
        (200, "text/event-stream", reply(true)),
    ]);
    let (h, _config, _dir) = hub_with_project();
    // A budget of one token: with three messages, there is enough history to summarise.
    let config = BackendConfig {
        name: "Requests-types".into(),
        kind: BackendKind::OpenaiCompatible,
        model: "m".into(),
        base_url: Some(url),
        ssh_host: None,
        enabled: true,
    };
    h.add_backend_with(BackendEntry { config, options: BackendOptions { context_tokens: Some(1), ..Default::default() } }, None).unwrap();
    let mut chat = h.start(Some("Requests-types"), false).unwrap();
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);

    let shown = show(&h, json!({}));
    assert_eq!((&shown["by_type"]["model_reply"], &shown["by_type"]["summary"]), (&json!(3), &json!(1)), "{shown}");
    assert!(shown["by_type"]["context_size"].as_u64().unwrap() >= 1, "{shown}");

    h.list_models("Requests-types").unwrap();
    assert_eq!(live_of("Requests-types")[0].request_type, RequestType::ModelList);
    h.test_backend("Requests-types").unwrap();
    assert_eq!(live_of("Requests-types")[0].request_type, RequestType::ConnectionTest);
    assert_eq!(show(&h, json!({}))["request_count"], shown["request_count"]);
    let (reached, _config) = hub();
    add(&reached, "Requests-reach", BackendKind::OpenaiCompatible, &serve("200 OK", r#"{"data":[{"id":"only-model"}]}"#), None);
    assert!(reached.check_reachability()[0].1.is_ok());
    assert_eq!(live_of("Requests-reach")[0].request_type, RequestType::ConnectionTest);
}

#[test]
fn a_resend_within_a_turn_and_a_retried_turn_are_marked_as_retries() {
    let no_tools = json!({"error":{"message":"this model does not support tools"}}).to_string();
    let busy = json!({"error":{"message":"busy"}}).to_string();
    let (url, _) = mock(vec![
        (400, "application/json", no_tools),
        (200, "text/event-stream", reply(true)),
        (500, "application/json", busy),
        (200, "text/event-stream", reply(true)),
    ]);
    let (h, _config) = hub();
    add(&h, "Requests-resend", BackendKind::OpenaiCompatible, &url, None);
    let mut chat = h.start(Some("Requests-resend"), false).unwrap();
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);
    chat.retry(PROMPT);
    let deadline = Instant::now() + Duration::from_secs(20);
    while chat.is_busy() && Instant::now() < deadline {
        chat.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let made: Vec<(Option<u16>, bool)> =
        live_of("Requests-resend").iter().filter(|r| r.request_type == RequestType::ModelReply).map(|r| (r.status, r.retry)).collect();
    // Newest first: the retried turn, the one that failed, the resend without tools and the refusal.
    assert_eq!(made, [(Some(200), true), (Some(500), false), (Some(200), true), (Some(400), false)]);
}

#[test]
fn requests_outside_a_project_stay_in_memory_and_share_their_backends_count() {
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true)), (200, "text/event-stream", reply(true))]);
    let (h, _config) = hub();
    add(&h, "Requests-outside", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-outside");
    ask(&h, "Requests-outside");
    let made = live_of("Requests-outside");
    assert_eq!(made.iter().filter(|r| r.request_type == RequestType::ModelReply).count(), 2, "two chats, one table: {made:?}");
    let now = live(Instant::now());
    assert_eq!(now.rates.get("Requests-outside"), Some(&made.len()));

    let dir = tempfile::tempdir().unwrap();
    h.engine.session().open_project(Project::create(&dir.path().join("late.cany"), "Late", Purpose::Education).unwrap()).unwrap();
    assert_eq!(show(&h, json!({}))["request_count"], 0, "nothing was saved for them");
}

#[test]
fn looking_up_a_server_that_isnt_set_up_yet_is_not_counted() {
    let (url, _) = mock(vec![(200, "application/json", model_list())]);
    let (h, _config) = hub();
    h.add_server("Requests-added", &url, None, None).unwrap();
    assert_eq!(live_of("Requests-added"), []);
}

#[test]
fn the_tool_runs_in_clean_room_mode() {
    assert!(craft_anything_engine::clean_room::allows("project_ai_requests_show"));
}
