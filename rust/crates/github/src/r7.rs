use super::*;
use github_bot_core::{
    parse_markdown,
    planning::{build_plan, IssueSnapshot},
    Resolved, Task,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Mutex as Log,
};
const REPO: &str = "owner/repo";

#[derive(Debug, Default)]
pub(super) struct Server {
    delay: u64,
    status: u16,
    mixed_delay: Option<u64>,
    attempts: AtomicUsize,
    starts: Log<Vec<Instant>>,
    active: AtomicUsize,
    peak: AtomicUsize,
}
struct Flight<'a>(&'a AtomicUsize);
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Server {
    pub(super) async fn request(&self, path: &str) -> Response {
        let n = {
            let mut log = self.starts.lock().unwrap();
            log.push(Instant::now());
            log.len()
        };
        let _flight = Flight(&self.active);
        self.peak
            .fetch_max(self.active.fetch_add(1, SeqCst) + 1, SeqCst);
        let mut headers = HeaderMap::new();
        let (status, body) = if path == "/repos/owner/repo" {
            (
                200,
                r#"{"full_name":"owner/repo","archived":false,"has_issues":true,"permissions":{"push":true}}"#,
            )
        } else if self.mixed_delay.is_some() && path.ends_with("/dev-0") {
            if self.attempts.fetch_add(1, SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
                headers.insert("retry-after", HeaderValue::from_static("0"));
                (429, "")
            } else {
                (401, "")
            }
        } else if let Some(ms) = self.mixed_delay.filter(|_| path.ends_with("/dev-1")) {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            headers.insert(
                "retry-after",
                HeaderValue::from_static("18446744073709551615"),
            );
            (429, "")
        } else if self.status == 500 && path.ends_with("/dev-0") {
            tokio::time::sleep(Duration::from_millis(10)).await;
            (401, "")
        } else if self.status == 500 && path.ends_with("/dev-1") {
            (500, "")
        } else if n == 2 && self.status >= 400 && self.status != 404 {
            headers.insert("retry-after", HeaderValue::from_static("0"));
            (self.status, "")
        } else if path.contains("/labels?") && self.status != 404 {
            (200, r#"[{"name":"backend"}]"#)
        } else if path.contains("/assignees/") {
            (if self.status == 404 { 404 } else { 204 }, "")
        } else {
            (200, "[]")
        };
        if status < 400 || status == 404 {
            tokio::time::sleep(Duration::from_millis(self.delay)).await;
        }
        Response {
            status,
            headers,
            body: body.as_bytes().to_vec(),
        }
    }
}
pub(super) fn client(limit: u8, status: u16, delay: u64) -> GitHubClient {
    let mut c = GitHubClient::new("offline")
        .unwrap()
        .with_concurrency(limit)
        .unwrap();
    c.fake = Some(Arc::new(Server {
        delay,
        status,
        ..Default::default()
    }));
    c
}
fn data(size: usize, count: usize) -> (Vec<Task>, Vec<Resolved>) {
    let text = (1..=size)
        .map(|i| format!("## TASK-{i}: A\n- Nhãn: backend\n\n"))
        .collect::<String>();
    let (tasks, _) = parse_markdown(&text, "tasks.md");
    assert_eq!(tasks.len(), size);
    let resolved = (0..size)
        .map(|i| Resolved {
            assignees: (i % count..count)
                .step_by(size)
                .map(|j| format!("dev-{j}"))
                .collect(),
            collaborators: vec![],
            diagnostics: vec![],
        })
        .collect();
    (tasks, resolved)
}
#[tokio::test]
async fn deterministic_and_bounded() {
    let (tasks, resolved) = data(80, 40);
    let mut baseline = None;
    for limit in [1, 8, 32] {
        let c = client(limit, 404, 2);
        let d = validate_against_github(&c, REPO, &tasks, &resolved).await;
        assert_eq!(d.len(), 160);
        let plan = build_plan(
            REPO,
            "tasks.md",
            &tasks,
            &resolved,
            &d,
            Some(IssueSnapshot {
                repo: REPO,
                issues: &[],
            }),
            80,
        )
        .unwrap();
        let actual = (
            serde_json::to_value(d).unwrap(),
            plan.plan_sha256().to_owned(),
        );
        assert_eq!(&actual, baseline.get_or_insert(actual.clone()));
        let s = c.fake.unwrap();
        assert_eq!(s.peak.load(SeqCst), usize::from(limit));
        assert_eq!(s.starts.lock().unwrap().len(), 42);
    }
}
#[tokio::test]
async fn shared_pause_and_fail_fast() {
    let (tasks, resolved) = data(20, 20);
    for status in [403, 429, 401] {
        let c = client(2, status, 5);
        let d = validate_against_github(&c, REPO, &tasks, &resolved).await;
        let s = c.fake.unwrap();
        let starts = s.starts.lock().unwrap();
        if status == 401 {
            assert_eq!(d[0].code, "AUTH_FAILED");
            assert!(starts.len() <= 3);
        } else {
            assert!(d.is_empty());
            assert_eq!(starts.len(), 23);
            assert!(starts[2] - starts[1] >= Duration::from_millis(100));
        }
    }
}
#[test]
fn shutdown_drops_reads() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let c = client(8, 0, 10);
    let s = c.fake.clone().unwrap();
    rt.block_on(async {
        let (tasks, resolved) = data(20, 20);
        let handle =
            tokio::spawn(async move { validate_against_github(&c, REPO, &tasks, &resolved).await });
        while s.active.load(SeqCst) < 2 {
            assert!(!handle.is_finished());
            tokio::task::yield_now().await;
        }
    });
    drop(rt);
    assert_eq!(s.active.load(SeqCst), 0);
}
#[tokio::test]
#[ignore]
async fn benchmark_r7() {
    println!("task login c1 c8 c32 (ms)");
    for size in [10, 100, 1000] {
        for count in [1, 5, 20] {
            let (tasks, resolved) = data(size, count);
            print!("{size} {count}");
            for limit in [1, 8, 32] {
                let c = client(limit, 0, 20);
                let start = std::time::Instant::now();
                let d = validate_against_github(&c, REPO, &tasks, &resolved).await;
                let issues = c.list_issues(REPO).await.unwrap();
                print!(" {:.1}", start.elapsed().as_secs_f64() * 1000.);
                assert!(d.is_empty() && issues.is_empty());
                assert_eq!(c.fake.unwrap().starts.lock().unwrap().len(), count + 3);
            }
            println!();
        }
    }
}

#[tokio::test]
async fn budget_counts_retries_and_is_shared() {
    let c = client(8, 429, 1);
    c.reads.state.lock().await.remaining = 2;
    c.get_repo(REPO).await.unwrap();
    let err = c.clone().can_assign(REPO, "dev").await.unwrap_err();
    assert_eq!(err.code, "REQUEST_LIMIT");
    assert_eq!(c.fake.unwrap().starts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn first_fatal_by_source_even_if_slower() {
    let (tasks, resolved) = data(40, 40);
    for limit in [1, 8, 32] {
        let c = client(limit, 500, 1);
        let d = validate_against_github(&c, REPO, &tasks, &resolved).await;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code, "AUTH_FAILED");
        assert!(c.fake.unwrap().starts.lock().unwrap().len() <= 1 + usize::from(limit));
    }
}

#[tokio::test]
async fn mixed_retry_order() {
    let (tasks, resolved) = data(2, 2);
    let mut baseline = None;
    for limit in [1, 8, 32] {
        for delay in [1, 150] {
            let mut c = client(limit, 0, 1);
            Arc::get_mut(c.fake.as_mut().unwrap()).unwrap().mixed_delay = Some(delay);
            let d = validate_against_github(&c, REPO, &tasks, &resolved).await;
            assert_eq!(d.len(), 1);
            assert_eq!(d[0].code, "AUTH_FAILED");
            let actual = serde_json::to_value(d).unwrap();
            assert_eq!(&actual, baseline.get_or_insert(actual.clone()));
        }
    }
}
