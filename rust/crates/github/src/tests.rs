use super::*;
use github_bot_core::{parse_markdown, resolve_task, Directory};
use serde_json::json;
use wiremock::{
    matchers::{method, path, query_param},
    Mock, MockServer, ResponseTemplate as Reply,
};

const TOKEN: &str = "fake-r5-private-123";
const REPO: &str = "owner/repo";
const NEXT: &str = r#"<https://foreign.invalid/other?page=2>; rel="next""#;

async fn setup() -> (MockServer, GitHubClient) {
    let server = MockServer::start().await;
    assert!(server.address().ip().is_loopback());
    let mut client = GitHubClient::new(TOKEN).unwrap();
    client.base = server.uri();
    (server, client)
}
async fn mount(server: &MockServer, suffix: &str, reply: Reply) {
    Mock::given(method("GET"))
        .and(path(format!("/repos/{REPO}{suffix}")))
        .respond_with(reply)
        .mount(server)
        .await;
}
fn repo() -> Value {
    json!({"full_name":"Owner/Repo","archived":false,"has_issues":true,"permissions":{"triage":true}})
}

#[tokio::test]
async fn validate_and_cache_logins() {
    let dir =
        Directory::from_text("members:\n  TV01: {display_name: An, github: dev-one}").unwrap();
    let (mut tasks, _) = parse_markdown("## TASK-1: A\n## TASK-2: B", "tasks.md");
    assert_eq!(tasks.len(), 2);
    for task in &mut tasks {
        task.assignees = vec!["An".into()];
        task.labels = vec!["STRASSE".into()];
    }
    let resolved: Vec<_> = tasks.iter().map(|t| resolve_task(t, &dir, false)).collect();
    for success in [true, false] {
        let (server, client) = setup().await;
        mount(&server, "", Reply::new(200).set_body_json(repo())).await;
        mount(
            &server,
            "/assignees/dev-one",
            Reply::new(if success { 204 } else { 404 }),
        )
        .await;
        mount(
            &server,
            "/labels",
            Reply::new(200).set_body_json(if success {
                json!([{"name":"Straße"}])
            } else {
                json!([])
            }),
        )
        .await;
        let diags = validate_against_github(&client, REPO, &tasks, &resolved).await;
        if success {
            assert!(diags.is_empty())
        } else {
            assert_eq!(
                diags.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
                [
                    "NOT_ASSIGNABLE",
                    "NOT_ASSIGNABLE",
                    "LABEL_MISSING",
                    "LABEL_MISSING"
                ]
            );
            assert_eq!(diags[2].task_id.as_deref(), Some("TASK-1"));
        }
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 3);
        for r in requests {
            assert_eq!(r.method, "GET");
            assert!(r.headers["authorization"] == format!("Bearer {TOKEN}"));
            assert_eq!(r.headers["accept-encoding"], "identity");
        }
    }
}

#[tokio::test]
async fn fail_closed() {
    for (reply, code) in [
        (Reply::new(404), "REPO_NOT_FOUND"),
        (Reply::new(403), "FORBIDDEN"),
        (
            Reply::new(200).set_body_json(json!({"full_name":"other/repo"})),
            "BAD_RESPONSE",
        ),
        (
            Reply::new(200).set_body_json(json!({"full_name":REPO,"archived":true})),
            "REPO_READONLY",
        ),
        (
            Reply::new(200).set_body_json(json!({"full_name":REPO,"archived":false})),
            "ISSUES_DISABLED",
        ),
    ] {
        let (server, client) = setup().await;
        mount(&server, "", reply).await;
        let d = validate_against_github(&client, REPO, &[], &[]).await;
        assert_eq!(d[0].code, code);
    }
    let (server, client) = setup().await;
    for name in ["owner/..", "a//b", "a/b?x", "a/b#", "https://other.invalid"] {
        assert_eq!(
            client.get_repo(name).await.unwrap_err().code,
            "INVALID_REPO"
        );
    }
    assert!(client.can_assign(REPO, "../bad").await.is_err());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rate_limits() {
    for (status, key, value, attempts, wait) in [
        (403, "x-ratelimit-remaining", "0", 1, None),
        (429, "retry-after", "9999", 1, Some(9999)),
        (403, "retry-after", "0", 3, Some(0)),
    ] {
        let (server, client) = setup().await;
        mount(&server, "", Reply::new(status).insert_header(key, value)).await;
        let e = client.get_repo(REPO).await.unwrap_err();
        assert_eq!(e.code, "RATE_LIMITED");
        assert_eq!(e.retry_after, wait);
        assert_eq!(server.received_requests().await.unwrap().len(), attempts);
    }
}

#[tokio::test]
async fn next_uses_only_trusted_endpoint() {
    let (server, client) = setup().await;
    for (page, name) in [("1", "a"), ("2", "b")] {
        let mut reply = Reply::new(200).set_body_json(json!([{"name":name}]));
        if page == "1" {
            reply = reply.insert_header("Link", NEXT)
        }
        Mock::given(path("/repos/owner/repo/labels"))
            .and(query_param("page", page))
            .respond_with(reply)
            .mount(&server)
            .await;
    }
    assert_eq!(
        client.label_names(REPO).await.unwrap(),
        HashSet::from(["a".into(), "b".into()])
    );
}

#[tokio::test]
async fn page_and_total_limits() {
    for (size, count, code) in [(2, 10, "TOO_MANY_PAGES"), (MAX_BODY, 6, "BAD_RESPONSE")] {
        let (server, client) = setup().await;
        mount(
            &server,
            "/labels",
            Reply::new(200)
                .insert_header("Link", NEXT)
                .set_body_string(format!("[]{}", " ".repeat(size - 2))),
        )
        .await;
        assert_eq!(client.label_names(REPO).await.unwrap_err().code, code);
        assert_eq!(server.received_requests().await.unwrap().len(), count);
    }
}

#[tokio::test]
async fn malformed_lists() {
    for body in [
        "{",
        "{}",
        "[null]",
        r#"[{"name":4}]"#,
        &format!("[]{}", " ".repeat(MAX_BODY)),
    ] {
        let (server, client) = setup().await;
        mount(&server, "/labels", Reply::new(200).set_body_string(body)).await;
        assert_eq!(
            client.label_names(REPO).await.unwrap_err().code,
            "BAD_RESPONSE"
        );
    }
}

#[tokio::test]
async fn issue_schema_and_pr_filter() {
    for number in [None, Some(json!(0)), Some(json!("1")), Some(json!(1))] {
        let (server, client) = setup().await;
        let mut rows = vec![];
        for pr in [json!(null), json!({}), json!(false), json!({"url":"pr"})] {
            let mut row = json!({"state":"closed","html_url":"url","body":null,"pull_request":pr});
            if let Some(n) = &number {
                row["number"] = n.clone()
            }
            rows.push(row);
        }
        mount(&server, "/issues", Reply::new(200).set_body_json(rows)).await;
        let result = client.list_issues(REPO).await;
        if number == Some(json!(1)) {
            assert_eq!(result.unwrap().len(), 3)
        } else {
            assert_eq!(result.unwrap_err().code, "BAD_RESPONSE")
        }
        assert!(server.received_requests().await.unwrap()[0]
            .url
            .query()
            .unwrap()
            .contains("state=all"));
    }
}

#[tokio::test]
async fn redirect_and_echo() {
    let sink = MockServer::start().await;
    for (status, code) in [
        (302, "REDIRECT"),
        (401, "AUTH_FAILED"),
        (429, "RATE_LIMITED"),
        (200, "BAD_RESPONSE"),
    ] {
        let (server, client) = setup().await;
        mount(
            &server,
            "",
            Reply::new(status)
                .insert_header("Location", sink.uri())
                .insert_header("Retry-After", TOKEN)
                .set_body_string(TOKEN),
        )
        .await;
        let err = client.get_repo(REPO).await.unwrap_err();
        assert_eq!(err.code, code);
        let debug = format!("{client:?} {err:?} {}", err.message);
        assert!(debug.contains("[REDACTED]") && !debug.contains(TOKEN));
        println!("{debug}");
    }
    assert!(sink.received_requests().await.unwrap().is_empty());
}

#[test]
fn captured_output_hides_token() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::redirect_and_echo", "--nocapture"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("[REDACTED]"));
    for stream in [output.stdout, output.stderr] {
        assert!(!String::from_utf8_lossy(&stream).contains(TOKEN))
    }
}

#[test]
fn offline_schema() {
    assert!(parse_label(&json!({"name":false})).is_err());
    assert_eq!(parse_label(&json!({"name":"Straße"})).unwrap(), "strasse");
    let mut row = json!({"state":"open","html_url":"url","body":null});
    assert!(parse_issue(row.clone()).is_err());
    row["number"] = json!(1);
    for pr in [json!(null), json!({}), json!(true), json!("bad")] {
        row["pull_request"] = pr;
        assert_eq!(parse_issue(row.clone()).unwrap().unwrap().number, 1);
    }
    row["pull_request"] = json!({"url":"pr"});
    assert!(parse_issue(row).unwrap().is_none());
}

#[test]
fn offline_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(LINK, HeaderValue::from_static(NEXT));
    assert!(has_next(&headers).unwrap());
    headers.insert(LINK, HeaderValue::from_static("broken"));
    assert!(has_next(&headers).is_err());
    headers.insert("retry-after", HeaderValue::from_static("9999"));
    assert_eq!(wait(&headers), Some(9999));
    headers.insert("retry-after", HeaderValue::from_static(TOKEN));
    assert_eq!(wait(&headers), None);
}

#[tokio::test]
async fn offline_redaction() {
    let client = GitHubClient::new(TOKEN).unwrap();
    let err = client.get_repo("a/..").await.unwrap_err();
    let invalid = GitHubClient::new(&format!("{TOKEN}\ninvalid")).unwrap_err();
    let output = format!("{client:?} {err:?} {invalid:?}");
    assert!(output.contains("[REDACTED]") && !output.contains(TOKEN));
    println!("{output}");
}

#[tokio::test]
async fn issue_details_schema_get_only_and_pr_filter() {
    let issue = |extra: Value| {
        let mut row = json!({
            "number": 7, "state": "closed", "html_url": "url", "body": "b", "title": "Tiêu đề",
            "assignees": [{"login": "dev-one"}], "labels": [{"name": "Backend"}]
        });
        for (key, value) in extra.as_object().unwrap() {
            row[key] = value.clone();
        }
        row
    };
    let (server, client) = setup().await;
    mount(
        &server,
        "/issues",
        Reply::new(200).set_body_json(vec![
            issue(json!({})),
            issue(json!({"number": 8, "pull_request": {"url": "pr"}})),
        ]),
    )
    .await;
    let rows = client.list_issue_details(REPO).await.unwrap();
    assert_eq!(rows.len(), 1);
    let first = &rows[0];
    assert_eq!((first.number, first.state.as_str()), (7, "closed"));
    assert_eq!(
        (first.title.as_str(), first.body.as_str()),
        ("Tiêu đề", "b")
    );
    assert_eq!(first.assignees, ["dev-one"]);
    assert_eq!(first.labels, ["Backend"]);
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method.as_str() == "GET"));
    assert!(requests[0].url.query().unwrap().contains("state=all"));

    for bad in [
        json!({"title": null}),
        json!({"assignees": null}),
        json!({"assignees": [{"login": 4}]}),
        json!({"labels": [{"name": false}]}),
        json!({"labels": "x"}),
    ] {
        let (server, client) = setup().await;
        mount(
            &server,
            "/issues",
            Reply::new(200).set_body_json(vec![issue(bad)]),
        )
        .await;
        assert_eq!(
            client.list_issue_details(REPO).await.unwrap_err().code,
            "BAD_RESPONSE"
        );
    }
}
