use super::*;
use github_bot_core::planning::{build_plan, IssueRef, IssueSnapshot};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate as Reply,
};

const REPO: &str = "owner/repo";
const SECRET: &str = "private-fake-r6";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(format!(
            "r6-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("plan.json")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn plan(count: usize, blocked: bool) -> Plan {
    plan_for_source(count, blocked, "tasks.md")
}

fn plan_for_source(count: usize, blocked: bool, source: &str) -> Plan {
    let tasks = (1..=count)
        .map(|n| Task {
            id: format!("TASK-{n}"),
            title: format!("Task {n}"),
            source_file: source.into(),
            description: "body-private".into(),
            labels: vec!["bug".into()],
            ..Task::default()
        })
        .collect::<Vec<_>>();
    let resolved = (0..count)
        .map(|_| Resolved {
            assignees: vec!["dev".into()],
            ..Resolved::default()
        })
        .collect::<Vec<_>>();
    build_plan(
        REPO,
        source,
        &tasks,
        &resolved,
        &[],
        (!blocked).then_some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap()
}

#[tokio::test]
async fn approvals_and_exclusive_audit() {
    let dir = Fixture::new();
    let file = dir.file();
    let p = plan(2, false);
    let hash = p.plan_sha256();
    fs::write(&file, p.render_json()).unwrap();
    assert!(apply_plan(&file, hash, false, REPO)
        .await
        .unwrap_err()
        .contains("WRITE_REQUIRED"));
    assert!(Plan::load_approved(&file, hash, REPO).is_ok());
    for h in [
        "".into(),
        "0".repeat(64),
        hash.to_uppercase(),
        hash[1..].into(),
        format!("{hash}a"),
    ] {
        assert!(Plan::load_approved(&file, &h, REPO).is_err());
    }
    assert!(Plan::load_approved(&file, hash, "other/repo").is_err());
    fs::write(&file, p.render_json().replace("Task 1", "changed")).unwrap();
    assert!(Plan::load_approved(&file, hash, REPO)
        .unwrap_err()
        .contains("HASH_MISMATCH"));
    let blocked = plan(2, true);
    fs::write(&file, blocked.render_json()).unwrap();
    assert!(Plan::load_approved(&file, blocked.plan_sha256(), REPO)
        .unwrap_err()
        .contains("PLAN_BLOCKED"));
    open_audit(&file, hash).unwrap().write_all(b"old").unwrap();
    assert!(open_audit(&file, hash).is_err());
    assert_eq!(
        fs::read(dir.0.join(format!("audit-{}.jsonl", &hash[..8]))).unwrap(),
        b"old"
    );
}

fn created(n: usize) -> Value {
    json!({"number":n,"html_url":format!("https://github.com/{REPO}/issues/{n}"),"assignees":[{"login":"Dev"}],"labels":[{"name":"Bug"}],"body":SECRET})
}

#[test]
fn conflicts_and_response_checks() {
    assert!(parse_issue(json!({"number":1,"state":"open","html_url":"url"})).is_err());
    let p = plan(2, false);
    let item = &p.items()[1];
    let issue: IssueRef = serde_json::from_value(json!({"number":1,"body":item.body})).unwrap();
    assert!(p.has_conflict(&[issue], p.items()));
    let mut data = created(1);
    let row = verify(REPO, item, &data).unwrap();
    assert!(!row.to_string().contains(SECRET));
    assert!(row.get("error").is_none());
    for (field, code) in [
        ("labels", "LABEL_MISMATCH"),
        ("assignees", "ASSIGNEE_MISMATCH"),
    ] {
        data[field] = json!([]);
        assert!(verify(REPO, item, &data).unwrap()["error"]
            .as_str()
            .unwrap()
            .contains(code));
    }
}

#[derive(PartialEq)]
enum Mode {
    Normal,
    DropAssignee,
    Timeout,
    Concurrent,
}

async fn scenario(status: u16, appear: usize, mode: Mode) {
    run_scenario(status, appear, mode, "tasks.md", None).await;
}

async fn run_scenario(status: u16, appear: usize, mode: Mode, source: &str, body: Option<&str>) {
    let drop_assignee = mode == Mode::DropAssignee;
    let timeout = mode == Mode::Timeout;
    let dir = Fixture::new();
    let server = MockServer::start().await;
    let mut client = GitHubClient::new(SECRET).unwrap();
    client.base = server.uri();
    if timeout {
        client.http = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(Policy::none())
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
    }
    let p = plan_for_source(if status == 201 && !timeout { 2 } else { 3 }, false, source);
    for (suffix,reply) in [
        ("",Reply::new(200).set_body_json(json!({"full_name":REPO,"archived":false,"has_issues":true,"permissions":{"push":true}}))),
        ("/assignees/dev",Reply::new(204)),
        ("/labels",Reply::new(200).set_body_json(json!([{"name":"bug"}])))]{
        Mock::given(method("GET")).and(path(format!("/repos/{REPO}{suffix}"))).respond_with(reply).mount(&server).await;
    }
    let reads = AtomicUsize::new(0);
    let existing = json!([{"number":11,"state":"closed","html_url":"url","body":body.unwrap_or(&p.items()[0].body)}]);
    let endpoint = format!("/repos/{REPO}/issues");
    Mock::given(method("GET"))
        .and(path(endpoint.clone()))
        .respond_with(move |_: &wiremock::Request| {
            let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
            Reply::new(200).set_body_json(if n >= appear {
                existing.clone()
            } else {
                json!([])
            })
        })
        .mount(&server)
        .await;
    let writes = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .and(path(endpoint))
        .respond_with(move |req: &wiremock::Request| {
            let n = writes.fetch_add(1, Ordering::SeqCst) + 1;
            assert_eq!(
                req.body_json::<Value>().unwrap()["title"],
                format!("Task {n}")
            );
            if n == 2 && timeout {
                Reply::new(201)
                    .set_body_json(created(n))
                    .set_delay(Duration::from_secs(3))
            } else if n == 2 && status != 201 {
                Reply::new(status).set_body_string(SECRET)
            } else {
                let mut response = created(n);
                if drop_assignee {
                    response["assignees"] = json!([]);
                }
                Reply::new(201).set_body_json(response)
            }
        })
        .expect(if appear <= 2 {
            0
        } else if drop_assignee {
            1
        } else {
            2
        })
        .mount(&server)
        .await;
    let file = dir.file();
    let result = if mode == Mode::Concurrent {
        let (a, b) = tokio::join!(execute(&client, &p, &file), execute(&client, &p, &file));
        let (winner, loser) = if a.is_ok() { (a, b) } else { (b, a) };
        assert!(loser.unwrap_err().contains("AUDIT_OPEN"));
        winner
    } else {
        execute(&client, &p, &file).await
    };
    if appear == 1 {
        assert!(result.unwrap_err().contains("chạy lại plan"));
        return;
    }
    assert_eq!(
        result.unwrap(),
        status == 201 && appear > 2 && !drop_assignee && !timeout
    );
    let log =
        fs::read_to_string(dir.0.join(format!("audit-{}.jsonl", &p.plan_sha256()[..8]))).unwrap();
    assert!(!log.contains(SECRET) && !log.contains("body-private"));
    let rows: Vec<Value> = log
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), p.items().len());
    if appear == 2 {
        assert!(log.contains("DUPLICATE_MARKER"));
        return;
    }
    assert_eq!(rows[0]["issue_number"], 1);
    if drop_assignee {
        assert!(log.contains("ASSIGNEE_MISMATCH"));
        assert_eq!(rows[1]["action"], "not_attempted");
    } else if timeout {
        assert!(rows[1]["error"].as_str().unwrap().contains("NETWORK"));
        assert_eq!(rows[2]["action"], "not_attempted");
    } else if status == 201 {
        assert_eq!(rows[1]["issue_number"], 2);
    } else {
        assert!(rows[1]["error"]
            .as_str()
            .unwrap()
            .contains(&status.to_string()));
        assert_eq!(rows[2]["action"], "not_attempted");
    }
}

#[tokio::test]
async fn wire_success() {
    scenario(201, usize::MAX, Mode::Normal).await;
}
#[tokio::test]
async fn wire_stale() {
    scenario(201, 1, Mode::Normal).await;
}
#[tokio::test]
async fn wire_race() {
    scenario(201, 2, Mode::Normal).await;
}
#[tokio::test]
async fn wire_partial_failure() {
    for status in [403, 422, 429, 500, 503] {
        scenario(status, usize::MAX, Mode::Normal).await;
    }
}

#[test]
fn only_executor_can_write() {
    fn scan(dir: &Path, posts: &mut Vec<PathBuf>, patches: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                scan(&file, posts, patches);
                continue;
            }
            if file.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let code = fs::read_to_string(&file)
                .unwrap()
                .split_whitespace()
                .collect::<String>();
            for forbidden in [
                ".put(",
                ".delete(",
                "::PUT",
                "::DELETE",
                "\"PUT\"",
                "\"DELETE\"",
            ] {
                assert!(!code.contains(forbidden), "{file:?} {forbidden}");
            }
            for pattern in [".post(", "::POST", "\"POST\""] {
                posts.extend(code.matches(pattern).map(|_| file.clone()));
            }
            // PATCH chỉ để cập nhật metadata issue (M4b), cũng chỉ trong executor.
            for pattern in [".patch(", "::PATCH", "\"PATCH\""] {
                patches.extend(code.matches(pattern).map(|_| file.clone()));
            }
        }
    }
    let (mut posts, mut patches) = (vec![], vec![]);
    for dir in ["src", "../cli/src", "../core/src"] {
        scan(Path::new(dir), &mut posts, &mut patches);
    }
    assert_eq!(posts, [PathBuf::from("src/executor.rs")]);
    assert_eq!(patches, [PathBuf::from("src/executor.rs")]);
}

#[tokio::test]
async fn wire_dropped_assignee() {
    scenario(201, usize::MAX, Mode::DropAssignee).await;
}

#[tokio::test]
async fn offline_partial_failure_stops_and_preserves_audit() {
    let p = plan(3, false);
    for (status, code) in [
        (403, "FORBIDDEN"),
        (422, "VALIDATION_FAILED"),
        (429, "RATE_LIMITED"),
        (500, "SERVER_ERROR"),
        (503, "SERVER_ERROR"),
        (201, "ASSIGNEE_MISMATCH"),
    ] {
        let dir = Fixture::new();
        let audit = dir.0.join(format!("audit-{}.jsonl", &p.plan_sha256()[..8]));
        let mut calls = 0;
        let ok = run_tasks(&p, &dir.file(), |item| {
            calls += 1;
            assert_eq!(item.task_id, format!("TASK-{calls}"));
            let mut data = created(calls);
            let response = if calls == 1 {
                verify(REPO, item, &data)
            } else {
                let first: Value = serde_json::from_slice(&fs::read(&audit).unwrap()).unwrap();
                assert_eq!(first["issue_number"], 1);
                data["assignees"] = json!([]);
                check_status(status).and_then(|()| verify(REPO, item, &data))
            };
            std::future::ready(response)
        })
        .await
        .unwrap();
        assert!(!ok);
        assert_eq!(calls, 2);
        let log = fs::read_to_string(audit).unwrap();
        assert!(!log.contains(SECRET) && !log.contains("body-private"));
        let rows: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert!(rows[1]["error"].as_str().unwrap().contains(code));
        assert_eq!(rows[2]["action"], "not_attempted");
    }
}

#[tokio::test]
async fn offline_concurrent_apply_only_one_writer() {
    let dir = Fixture::new();
    let file = dir.file();
    let p = plan(2, false);
    let calls = AtomicUsize::new(0);
    let in_flight = AtomicUsize::new(0);
    let apply = || {
        run_tasks(&p, &file, |item| async {
            assert_eq!(in_flight.fetch_add(1, Ordering::SeqCst), 0);
            tokio::task::yield_now().await;
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            in_flight.fetch_sub(1, Ordering::SeqCst);
            verify(REPO, item, &created(n))
        })
    };
    let (a, b) = tokio::join!(apply(), apply());
    let results = [a, b];
    assert_eq!(results.iter().filter(|r| **r == Ok(true)).count(), 1);
    assert!(results
        .iter()
        .any(|r| r.as_ref().is_err_and(|e| e.contains("AUDIT_OPEN"))));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn wire_timeout_no_retry() {
    scenario(201, usize::MAX, Mode::Timeout).await;
}

#[tokio::test]
async fn wire_concurrent_apply() {
    scenario(201, usize::MAX, Mode::Concurrent).await;
}

fn marker_cases() -> Vec<(&'static str, String)> {
    use github_bot_core::planning::marker;
    let m = marker("tasks.md", "TASK-1");
    let source = "Cà phê.md";
    let cafe = marker(source, "TASK-1");
    vec![
        (source, format!("{cafe}\u{0338}")),
        (source, format!("{cafe}\u{0301}")),
        (source, format!("\u{0338}{cafe}\u{0338}")),
        (source, format!("\u{0301}{cafe}\u{0301}")),
        (source, format!("{cafe}≯")),
        ("tasks.md", m.to_uppercase()),
        ("tasks.md", m.replace("github", "GitHub")),
        ("tasks.md", m.replace("task_id", "TASK_ID")),
        ("tasks.md", m.replace("v1", "V1")),
        ("tasks.md", m.replace("TASK-1", "TASK-1")),
        ("tasks.md", m.replace("source", "ſource")),
        ("tasks.md", marker("TASKS.md", "task-1")),
        ("tasks.md", format!("```md\n{m}\n```")),
        ("tasks.md", format!("`{m}`")),
        ("tasks.md", format!("trước {m} sau")),
        ("tasks.md", format!("<!-- {m} -->")),
        (
            "tasks.md",
            format!("{}\n{m}\n{m}", marker("tasks.md", "TASK-99")),
        ),
        ("Cà Straße.md", marker("CA\u{300} STRASSE.MD", "TASK-1")),
        ("tasks.md", marker("other.md", "TASK-1")),
    ]
}

#[test]
fn conflicts_anywhere_in_issue_body() {
    for (source, body) in marker_cases() {
        let p = plan_for_source(1, false, source);
        let issue = IssueRef {
            number: 1,
            body: Some(body),
            pull_request: Value::Null,
        };
        assert!(p.has_conflict(&[issue], p.items()));
    }
}

#[tokio::test]
async fn wire_markers_prevent_all_posts() {
    for (source, body) in marker_cases() {
        for appear in [1, 2] {
            run_scenario(201, appear, Mode::Normal, source, Some(&body)).await;
        }
    }
}

#[tokio::test]
async fn offline_cancel_preflight_before_audit() {
    let dir = Fixture::new();
    let file = dir.file();
    let p = plan(2, false);
    let c = crate::r7::client(1, 0, 1000);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), execute(&c, &p, &file))
            .await
            .is_err()
    );
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}
