use super::*;
use github_bot_core::{
    parse_markdown,
    planning::{build_plan, IssueSnapshot},
    resolve_task,
    sync::{build_sync_report, IssueDetail},
    Directory,
};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate as Reply,
};

const REPO: &str = "owner/repo";
const SECRET: &str = "private-fake-m4b";
const MARKDOWN: &str = "## TASK-1: Một\n- Phụ trách: TV01\n- Labels: backend\n\n## TASK-2: Hai\n- Phụ trách: TV01\n- Labels: backend\n";

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(format!(
            "m4b-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("sync_plan.json")
    }
    fn audit(&self, plan: &SyncPlan) -> Vec<Value> {
        let file = self
            .0
            .join(format!("audit-{}.jsonl", &plan.sync_sha256()[..8]));
        fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Issue đúng như bot đã tạo (từ plan với repo trống), rồi để test chỉnh.
fn created() -> Vec<IssueDetail> {
    let directory =
        Directory::from_text("members:\n  TV01: {display_name: An, github: dev-one}").unwrap();
    let (tasks, diags) = parse_markdown(MARKDOWN, "tasks.md");
    assert!(diags.is_empty());
    let resolved: Vec<_> = tasks
        .iter()
        .map(|t| resolve_task(t, &directory, false))
        .collect();
    let plan = build_plan(
        REPO,
        "tasks.md",
        &tasks,
        &resolved,
        &[],
        Some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap();
    plan.items()
        .iter()
        .enumerate()
        .map(|(n, item)| IssueDetail {
            number: n as u64 + 1,
            state: "open".into(),
            title: item.title.clone(),
            body: item.body.clone(),
            assignees: item.assignees.clone(),
            labels: item.labels.clone(),
        })
        .collect()
}

fn sync_plan(issues: &[IssueDetail]) -> SyncPlan {
    let directory =
        Directory::from_text("members:\n  TV01: {display_name: An, github: dev-one}").unwrap();
    let (tasks, _) = parse_markdown(MARKDOWN, "tasks.md");
    let resolved: Vec<_> = tasks
        .iter()
        .map(|t| resolve_task(t, &directory, false))
        .collect();
    build_sync_report(REPO, "tasks.md", &tasks, &resolved, issues)
        .unwrap()
        .to_plan()
}

/// Issue 1 lệch: title cũ, thiếu assignee/nhãn của bot, có assignee/nhãn người dùng thêm.
fn drifted() -> Vec<IssueDetail> {
    let mut issues = created();
    issues[0].title = "Tiêu đề cũ".into();
    issues[0].assignees = vec!["human".into()];
    issues[0].labels = vec!["triage".into()];
    issues
}

fn issue_json(issue: &IssueDetail) -> Value {
    json!({
        "number": issue.number, "state": issue.state, "title": issue.title, "body": "x",
        "html_url": format!("https://github.com/{REPO}/issues/{}", issue.number),
        "assignees": issue.assignees.iter().map(|l| json!({"login": l})).collect::<Vec<_>>(),
        "labels": issue.labels.iter().map(|n| json!({"name": n})).collect::<Vec<_>>(),
    })
}

async fn mount_get(server: &MockServer, suffix: &str, reply: Reply) {
    Mock::given(method("GET"))
        .and(path(format!("/repos/{REPO}{suffix}")))
        .respond_with(reply)
        .mount(server)
        .await;
}

async fn server(current: &[IssueDetail], labels: Value) -> (MockServer, GitHubClient) {
    server_with(current, labels, 204).await
}

async fn server_with(
    current: &[IssueDetail],
    labels: Value,
    assignee: u16,
) -> (MockServer, GitHubClient) {
    let server = MockServer::start().await;
    let mut client = GitHubClient::new(SECRET).unwrap();
    client.base = server.uri();
    mount_get(&server, "", Reply::new(200).set_body_json(json!({"full_name":REPO,"archived":false,"has_issues":true,"permissions":{"push":true}}))).await;
    mount_get(&server, "/assignees/dev-one", Reply::new(assignee)).await;
    mount_get(&server, "/labels", Reply::new(200).set_body_json(labels)).await;
    for issue in current {
        mount_get(
            &server,
            &format!("/issues/{}", issue.number),
            Reply::new(200).set_body_json(issue_json(issue)),
        )
        .await;
    }
    (server, client)
}

/// PATCH giả: ghi lại body, trả issue sau khi áp dụng đúng như yêu cầu.
async fn mount_patch(
    server: &MockServer,
    number: u64,
    reply: impl Fn(&Value) -> Reply + Send + Sync + 'static,
) -> Arc<Mutex<Vec<Value>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    Mock::given(method("PATCH"))
        .and(path(format!("/repos/{REPO}/issues/{number}")))
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = req.body_json().unwrap();
            let response = reply(&body);
            log.lock().unwrap().push(body);
            response
        })
        .mount(server)
        .await;
    seen
}

fn applied(base: &IssueDetail, body: &Value) -> Value {
    let mut issue = base.clone();
    if let Some(title) = body["title"].as_str() {
        issue.title = title.into();
    }
    for (field, target) in [
        ("assignees", &mut issue.assignees),
        ("labels", &mut issue.labels),
    ] {
        if let Some(list) = body[field].as_array() {
            *target = list.iter().map(|v| v.as_str().unwrap().into()).collect();
        }
    }
    issue_json(&issue)
}

fn methods(requests: &[wiremock::Request]) -> Vec<String> {
    requests.iter().map(|r| r.method.to_string()).collect()
}

#[tokio::test]
async fn patches_exact_metadata_and_keeps_human_additions() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    let item = &plan.items()[0];
    assert_eq!(item.status, SyncStatus::Drift);
    assert!(plan.items()[1].before.is_none() && !plan.items()[1].has_writes());
    let (server, client) = server(&issues, json!([{"name":"backend"},{"name":"triage"}])).await;
    let base = issues[0].clone();
    let seen = mount_patch(&server, 1, move |body| {
        Reply::new(200).set_body_json(applied(&base, body))
    })
    .await;
    assert_eq!(execute_sync(&client, &plan, &dir.file()).await, Ok(true));
    // Chỉ title/assignees/labels, không body, giữ phần người dùng thêm (hợp, không thay).
    assert_eq!(
        *seen.lock().unwrap(),
        [json!({
            "title": item.set_title.clone().unwrap(),
            "assignees": ["human", "dev-one"],
            "labels": ["triage", "backend"],
        })]
    );
    let requests = server.received_requests().await.unwrap();
    assert!(methods(&requests)
        .iter()
        .all(|m| m == "GET" || m == "PATCH"));
    assert_eq!(
        methods(&requests).iter().filter(|m| *m == "PATCH").count(),
        1
    );
    let rows = dir.audit(&plan);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["action"], "updated");
    assert_eq!(rows[0]["issue_number"], 1);
    assert_eq!(rows[1]["action"], "no_change");
    let log = serde_json::to_string(&rows).unwrap();
    assert!(!log.contains(SECRET) && !log.contains("Tiêu đề cũ"));
}

#[tokio::test]
async fn stale_issue_stops_without_patch() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    let mut moved = issues.clone();
    moved[0].title = "Người dùng vừa sửa".into();
    let (server, client) = server(&moved, json!([{"name":"backend"},{"name":"triage"}])).await;
    let seen = mount_patch(&server, 1, |_| Reply::new(500)).await;
    assert_eq!(execute_sync(&client, &plan, &dir.file()).await, Ok(false));
    assert!(seen.lock().unwrap().is_empty());
    let rows = dir.audit(&plan);
    assert!(rows[0]["error"].as_str().unwrap().contains("STALE"));
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn rerun_after_apply_is_idempotent() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    // Trạng thái đã ở "sau": không PATCH, ghi already_applied.
    let mut after = issues.clone();
    let state = plan.items()[0].after().unwrap();
    (after[0].title, after[0].assignees, after[0].labels) =
        (state.title, state.assignees, state.labels);
    let (server, client) = server(&after, json!([{"name":"backend"},{"name":"triage"}])).await;
    let seen = mount_patch(&server, 1, |_| Reply::new(500)).await;
    assert_eq!(execute_sync(&client, &plan, &dir.file()).await, Ok(true));
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(dir.audit(&plan)[0]["action"], "already_applied");
    // Và một lần sync mới trên trạng thái đã áp dụng không còn mục nào để ghi.
    let fresh = sync_plan(&after);
    assert!(fresh.items().iter().all(|i| !i.has_writes()));
}

#[tokio::test]
async fn missing_label_or_assignee_blocks_before_any_patch() {
    for (labels, assignee) in [
        (json!([{"name":"triage"}]), 204), // thiếu nhãn `backend`: PATCH sẽ làm GitHub tự tạo nhãn
        (json!([{"name":"backend"},{"name":"triage"}]), 404), // assignee không gán được
    ] {
        let dir = Dir::new();
        let issues = drifted();
        let plan = sync_plan(&issues);
        let (server, client) = server_with(&issues, labels, assignee).await;
        let seen = mount_patch(&server, 1, |_| Reply::new(200)).await;
        let err = execute_sync(&client, &plan, &dir.file()).await.unwrap_err();
        assert!(err.contains("chạy lại sync"), "{err}");
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0, "chưa tạo audit");
    }
}

#[tokio::test]
async fn failure_stops_remaining_and_is_audited() {
    for (status, code) in [
        (422, "VALIDATION_FAILED"),
        (403, "FORBIDDEN"),
        (500, "SERVER_ERROR"),
        (307, "REDIRECT"),
    ] {
        let dir = Dir::new();
        let mut issues = drifted();
        issues[1].title = "Cũ hai".into();
        let plan = sync_plan(&issues);
        let (server, client) = server(&issues, json!([{"name":"backend"},{"name":"triage"}])).await;
        let seen = mount_patch(&server, 1, move |_| {
            Reply::new(status).set_body_string(SECRET)
        })
        .await;
        let second = mount_patch(&server, 2, |_| Reply::new(200)).await;
        assert_eq!(execute_sync(&client, &plan, &dir.file()).await, Ok(false));
        assert_eq!(seen.lock().unwrap().len(), 1, "không retry");
        assert!(second.lock().unwrap().is_empty());
        let rows = dir.audit(&plan);
        assert!(
            rows[0]["error"].as_str().unwrap().contains(code),
            "{rows:?}"
        );
        assert_eq!(rows[1]["action"], "not_attempted");
        assert!(!serde_json::to_string(&rows).unwrap().contains(SECRET));
    }
}

#[tokio::test]
async fn server_dropping_requested_metadata_is_reported() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    let (server, client) = server(&issues, json!([{"name":"backend"},{"name":"triage"}])).await;
    let base = issues[0].clone();
    mount_patch(&server, 1, move |body| {
        let mut body = body.clone();
        body["assignees"] = json!(["human"]); // GitHub bỏ assignee của bot
        Reply::new(200).set_body_json(applied(&base, &body))
    })
    .await;
    assert_eq!(execute_sync(&client, &plan, &dir.file()).await, Ok(false));
    assert!(dir.audit(&plan)[0]["error"]
        .as_str()
        .unwrap()
        .contains("ASSIGNEE_MISMATCH"));
}

#[test]
fn approval_gates_run_before_any_network() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    let hash = plan.sync_sha256().to_owned();
    fs::write(dir.file(), plan.render_json()).unwrap();
    let load = |h: &str, repo: &str| SyncPlan::load_approved(&dir.file(), h, repo);
    assert!(load(&hash, REPO).is_ok());
    for bad in [
        "".to_owned(),
        "0".repeat(64),
        hash.to_uppercase(),
        hash[1..].to_owned(),
        format!("{hash}a"),
    ] {
        assert!(load(&bad, REPO).is_err());
    }
    assert!(load(&hash, "other/repo")
        .unwrap_err()
        .contains("REPO_MISMATCH"));
    // Sửa một ký tự dù hash trong file vẫn là hash cũ.
    fs::write(
        dir.file(),
        plan.render_json().replace("Tiêu đề cũ", "Tiêu đề khác"),
    )
    .unwrap();
    assert!(load(&hash, REPO).unwrap_err().contains("HASH_MISMATCH"));
    // Plan tự cập nhật hash vẫn cần operator duyệt đúng hash đó (hash cũ bị từ chối).
    let edited = plan.render_json().replace("Tiêu đề cũ", "Tiêu đề khác");
    let fixed = edited.replace(&hash, &"a".repeat(64));
    fs::write(dir.file(), fixed).unwrap();
    assert!(load(&hash, REPO).is_err());
}

#[tokio::test]
async fn write_flag_and_wrong_hash_never_reach_the_network() {
    let dir = Dir::new();
    let issues = drifted();
    let plan = sync_plan(&issues);
    fs::write(dir.file(), plan.render_json()).unwrap();
    let hash = plan.sync_sha256();
    assert!(apply_sync(&dir.file(), hash, false, REPO)
        .await
        .unwrap_err()
        .contains("WRITE_REQUIRED"));
    for bad in ["0".repeat(64), String::new()] {
        let err = apply_sync(&dir.file(), &bad, true, REPO).await.unwrap_err();
        assert!(
            err.contains("HASH_MISMATCH") || err.contains("INVALID_HASH"),
            "{err}"
        );
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "không tạo audit");
}

#[tokio::test]
async fn conflict_or_orphan_anywhere_rejects_the_whole_plan() {
    let dir = Dir::new();
    for extra in ["conflict", "orphan"] {
        let mut issues = drifted();
        if extra == "conflict" {
            issues.push(IssueDetail {
                number: 9,
                ..issues[1].clone()
            }); // marker trùng
        } else {
            issues.push(IssueDetail {
                number: 9,
                body: github_bot_core::planning::marker("tasks.md", "TASK-9"),
                ..issues[1].clone()
            });
        }
        let plan = sync_plan(&issues);
        fs::write(dir.file(), plan.render_json()).unwrap();
        let err = apply_sync(&dir.file(), plan.sync_sha256(), true, REPO)
            .await
            .unwrap_err();
        assert!(err.contains("PLAN_BLOCKED"), "{extra}: {err}");
    }
}

#[tokio::test]
async fn plan_without_writes_needs_neither_token_nor_network() {
    let dir = Dir::new();
    let plan = sync_plan(&created());
    fs::write(dir.file(), plan.render_json()).unwrap();
    assert_eq!(
        apply_sync(&dir.file(), plan.sync_sha256(), true, REPO).await,
        Ok(true)
    );
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}
