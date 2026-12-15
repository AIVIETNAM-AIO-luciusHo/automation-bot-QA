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
    let tasks = (1..=count)
        .map(|n| Task {
            id: format!("TASK-{n}"),
            title: format!("Task {n}"),
            source_file: "tasks.md".into(),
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
        "tasks.md",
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

async fn scenario(status: u16, appear: usize, drop_assignee: bool) {
    let dir = Fixture::new();
    let server = MockServer::start().await;
    let mut client = GitHubClient::new(SECRET).unwrap();
    client.base = server.uri();
    let p = plan(if status == 201 { 2 } else { 3 }, false);
    for (suffix,reply) in [
        ("",Reply::new(200).set_body_json(json!({"full_name":REPO,"archived":false,"has_issues":true,"permissions":{"push":true}}))),
        ("/assignees/dev",Reply::new(204)),
        ("/labels",Reply::new(200).set_body_json(json!([{"name":"bug"}])))]{
        Mock::given(method("GET")).and(path(format!("/repos/{REPO}{suffix}"))).respond_with(reply).mount(&server).await;
    }
    let reads = AtomicUsize::new(0);
    let existing =
        json!([{"number":11,"state":"closed","html_url":"url","body":p.items()[0].body}]);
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
            if n == 2 && status != 201 {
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
    let result = execute(&client, &p, &dir.file()).await;
    if appear == 1 {
        assert!(result.unwrap_err().contains("chạy lại plan"));
        return;
    }
    assert_eq!(
        result.unwrap(),
        status == 201 && appear > 2 && !drop_assignee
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
    scenario(201, usize::MAX, false).await;
}
#[tokio::test]
async fn wire_stale() {
    scenario(201, 1, false).await;
}
#[tokio::test]
async fn wire_race() {
    scenario(201, 2, false).await;
}
#[tokio::test]
async fn wire_partial_failure() {
    for status in [403, 422, 500, 503] {
        scenario(status, usize::MAX, false).await;
    }
}

#[test]
fn only_executor_can_write() {
    fn scan(dir: &Path, posts: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                scan(&file, posts);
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
                ".patch(",
                ".delete(",
                "::PUT",
                "::PATCH",
                "::DELETE",
                "\"PUT\"",
                "\"PATCH\"",
                "\"DELETE\"",
            ] {
                assert!(!code.contains(forbidden), "{file:?} {forbidden}");
            }
            for pattern in [".post(", "::POST", "\"POST\""] {
                posts.extend(code.matches(pattern).map(|_| file.clone()));
            }
        }
    }
    let mut posts = vec![];
    for dir in ["src", "../cli/src", "../core/src"] {
        scan(Path::new(dir), &mut posts);
    }
    assert_eq!(posts, [PathBuf::from("src/executor.rs")]);
}

#[tokio::test]
async fn wire_dropped_assignee() {
    scenario(201, usize::MAX, true).await;
}
