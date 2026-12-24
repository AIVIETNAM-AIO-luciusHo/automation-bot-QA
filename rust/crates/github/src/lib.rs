use caseless::Caseless;
use github_bot_core::{planning::IssueRef, sync::IssueDetail, valid_login};
use reqwest::{
    header::{HeaderMap, HeaderValue, AUTHORIZATION, LINK},
    redirect::Policy,
};
use serde_json::Value;
use std::{
    collections::HashSet,
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod executor;
pub use executor::{apply_plan, apply_sync};
mod validator;
pub use validator::validate_against_github;
#[cfg(test)]
mod r7;
#[cfg(test)]
mod tests;

const MAX_BODY: usize = 2_000_000;
const MAX_TOTAL: usize = 10_000_000;
const MAX_PAGES: usize = 10;

#[derive(Debug)]
pub struct GitHubError {
    pub code: &'static str,
    pub message: String,
    pub retry_after: Option<u64>,
}
type Result<T> = std::result::Result<T, GitHubError>;

fn error(code: &'static str, message: &str) -> GitHubError {
    GitHubError {
        code,
        message: message.into(),
        retry_after: None,
    }
}
fn bad(reason: &str) -> GitHubError {
    error("BAD_RESPONSE", reason)
}
fn network(_: reqwest::Error) -> GitHubError {
    error("NETWORK", "Lỗi kết nối hoặc hết thời gian chờ GitHub.")
}

#[derive(Clone)]
struct Secret(HeaderValue);
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}
use std::sync::Arc;
use tokio::{
    sync::{Mutex, Semaphore},
    time::Instant,
};

#[derive(Debug)]
struct ReadState {
    remaining: usize,
    until: Instant,
    stopped_at: Option<usize>,
}

#[derive(Debug)]
struct Reads {
    slots: Semaphore,
    limit: usize,
    state: Mutex<ReadState>,
}
impl Reads {
    fn new(limit: usize) -> Self {
        Self {
            slots: Semaphore::new(limit),
            limit,
            state: Mutex::new(ReadState {
                remaining: 2048,
                until: Instant::now(),
                stopped_at: None,
            }),
        }
    }
    async fn enter(&self, index: usize) -> Result<tokio::sync::SemaphorePermit<'_>> {
        let permit = self
            .slots
            .acquire()
            .await
            .map_err(|_| error("RATE_LIMITED", "Đã dừng đọc GitHub."))?;
        loop {
            let mut state = self.state.lock().await;
            if state.stopped_at.is_some_and(|cutoff| index >= cutoff) {
                return Err(error("RATE_LIMITED", "Đã dừng đọc GitHub."));
            }
            let until = state.until;
            if until <= Instant::now() {
                state.remaining = state
                    .remaining
                    .checked_sub(1)
                    .ok_or_else(|| error("REQUEST_LIMIT", "Vượt giới hạn 2048 GET."))?;
                return Ok(permit);
            }
            drop(state);
            tokio::time::sleep_until(until).await;
        }
    }
}
#[derive(Clone, Debug)]
pub struct GitHubClient {
    reads: Arc<Reads>,
    source_index: usize,
    #[cfg(test)]
    fake: Option<Arc<r7::Server>>,
    http: reqwest::Client,
    authorization: Secret,
    #[cfg(test)]
    base: String,
}
struct Response {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

fn repo_path(repo: &str) -> Result<String> {
    if let Some((owner, name)) = repo.split_once('/') {
        if valid_login(owner)
            && (1..=100).contains(&name.len())
            && !matches!(name, "." | "..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Ok(format!("/repos/{repo}"));
        }
    }
    Err(error("INVALID_REPO", "OWNER/REPO sai định dạng."))
}

fn wait(headers: &HeaderMap) -> Option<u64> {
    if let Some(value) = headers.get("retry-after") {
        return value.to_str().ok()?.trim().parse().ok();
    }
    let reset: u64 = headers
        .get("x-ratelimit-reset")?
        .to_str()
        .ok()?
        .parse()
        .ok()?;
    Some(reset.saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs()))
}

fn fold(name: &str) -> String {
    name.chars().default_case_fold().collect()
}

// Chỉ đọc quan hệ, không dùng URL do máy chủ gửi làm đích chứa Authorization.
fn has_next(headers: &HeaderMap) -> Result<bool> {
    for value in headers.get_all(LINK) {
        for link in value
            .to_str()
            .map_err(|_| bad("Link không phải ASCII."))?
            .split(',')
        {
            let (target, params) = link
                .trim()
                .split_once('>')
                .filter(|(s, _)| s.starts_with('<'))
                .ok_or_else(|| bad("Link sai định dạng."))?;
            if target.len() == 1 {
                return Err(bad("Link thiếu URL."));
            }
            let rel = params
                .split(';')
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("rel"))
                .ok_or_else(|| bad("Link thiếu rel."))?
                .1;
            if rel
                .trim()
                .trim_matches('"')
                .split_whitespace()
                .any(|r| r.eq_ignore_ascii_case("next"))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl GitHubClient {
    pub fn from_env() -> Result<Self> {
        Self::new(&std::env::var("GITHUB_TOKEN").unwrap_or_default())
    }
    fn new(token: &str) -> Result<Self> {
        let token = token.trim();
        if token.is_empty() {
            return Err(error(
                "NO_TOKEN",
                "Thiếu GITHUB_TOKEN trong biến môi trường.",
            ));
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| error("INVALID_TOKEN", "GITHUB_TOKEN không hợp lệ."))?;
        value.set_sensitive(true);
        let http = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(Policy::none())
            .timeout(Duration::from_secs(10))
            .user_agent("github-automation-bot")
            .build()
            .map_err(network)?;
        Ok(Self {
            http,
            reads: Arc::new(Reads::new(8)),
            source_index: usize::MAX,
            #[cfg(test)]
            fake: None,
            authorization: Secret(value),
            #[cfg(test)]
            base: "https://api.github.com".into(),
        })
    }

    pub fn with_concurrency(mut self, limit: u8) -> Result<Self> {
        if !(1..=32).contains(&limit) {
            return Err(error("INVALID_INPUT", "Số GET đồng thời phải từ 1 đến 32."));
        }
        self.reads = Arc::new(Reads::new(limit.into()));
        Ok(self)
    }

    async fn request(&self, path: &str) -> Result<Response> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return Ok(fake.request(path).await);
        }
        #[cfg(not(test))]
        let base = "https://api.github.com";
        #[cfg(test)]
        let base = &self.base;
        let mut response = self
            .http
            .get(format!("{base}{path}"))
            .header(AUTHORIZATION, self.authorization.0.clone())
            .header("Accept", "application/vnd.github+json")
            .header("Accept-Encoding", "identity")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(network)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            return Err(error(
                "REDIRECT",
                "GitHub chuyển hướng, repo có thể đã đổi tên hoặc chuyển chủ.",
            ));
        }
        let headers = std::mem::take(response.headers_mut());
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            if chunk.len() > MAX_BODY - body.len() {
                return Err(bad("Phản hồi vượt 2.000.000 byte."));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response {
            status,
            headers,
            body,
        })
    }

    async fn get(&self, path: &str) -> Result<Response> {
        let mut retries = 0;
        loop {
            let _permit = self.reads.enter(self.source_index).await?;
            let Response {
                status,
                headers,
                body,
            } = self.request(path).await?;
            match status {
                200 | 204 | 404 => {
                    return Ok(Response {
                        status,
                        headers,
                        body,
                    })
                }
                401 => return Err(error("AUTH_FAILED", "GitHub từ chối xác thực.")),
                403 | 429
                    if status == 429
                        || headers.contains_key("retry-after")
                        || headers
                            .get("x-ratelimit-remaining")
                            .is_some_and(|h| h == "0")
                        || serde_json::from_slice::<Value>(&body)
                            .ok()
                            .is_some_and(|v| {
                                v["message"]
                                    .as_str()
                                    .is_some_and(|m| m.to_ascii_lowercase().contains("rate limit"))
                            }) =>
                {
                    let retry_after = wait(&headers);
                    if let Some(delay @ 0..=2) = retry_after.filter(|_| retries < 2) {
                        let until = Instant::now()
                            + Duration::from_millis((delay * 1000).max(100 << retries));
                        let mut state = self.reads.state.lock().await;
                        state.until = state.until.max(until);
                        retries += 1;
                        continue;
                    }
                    // Vẫn cho phép các GET đứng trước hoàn tất để chọn lỗi theo nguồn.
                    let mut state = self.reads.state.lock().await;
                    let cutoff = state.stopped_at.get_or_insert(self.source_index);
                    *cutoff = (*cutoff).min(self.source_index);
                    let message = match retry_after {
                        Some(s) => format!("Bị giới hạn tốc độ, chờ {s} giây trước khi thử lại."),
                        None => "Bị giới hạn tốc độ, chưa rõ thời gian chờ.".into(),
                    };
                    return Err(GitHubError {
                        code: "RATE_LIMITED",
                        message,
                        retry_after,
                    });
                }
                403 => return Err(error("FORBIDDEN", "Token không đủ quyền.")),
                500..=599 => return Err(error("SERVER_ERROR", "Lỗi máy chủ GitHub.")),
                _ => {
                    return Err(error(
                        "UNEXPECTED_STATUS",
                        "Trạng thái HTTP không mong đợi.",
                    ))
                }
            }
        }
    }

    pub async fn get_repo(&self, repo: &str) -> Result<Option<Value>> {
        let response = self.get(&repo_path(repo)?).await?;
        if response.status == 404 {
            return Ok(None);
        }
        let data = serde_json::from_slice::<Value>(&response.body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| bad("Repo phải là JSON object."))?;
        Ok(Some(data))
    }

    pub async fn can_assign(&self, repo: &str, login: &str) -> Result<bool> {
        if !valid_login(login) {
            return Err(error("INVALID_LOGIN", "Login sai định dạng."));
        }
        match self
            .get(&format!("{}/assignees/{login}", repo_path(repo)?))
            .await?
            .status
        {
            204 => Ok(true),
            404 => Ok(false),
            _ => Err(error(
                "UNEXPECTED_STATUS",
                "Kiểm tra assignee cần HTTP 204 hoặc 404.",
            )),
        }
    }

    async fn pages(&self, path: String, mut visit: impl FnMut(Value) -> Result<()>) -> Result<()> {
        let mut total = 0;
        for page in 1..=MAX_PAGES {
            let response = self.get(&format!("{path}per_page=100&page={page}")).await?;
            if response.status == 404 {
                return Err(error("NOT_FOUND", "Không đọc được danh sách."));
            }
            total += response.body.len();
            if total > MAX_TOTAL {
                return Err(bad("Tổng kích thước danh sách vượt 10.000.000 byte."));
            }
            let rows: Vec<Value> = serde_json::from_slice(&response.body)
                .map_err(|_| bad("Cần một mảng JSON hợp lệ."))?;
            let full = rows.len() >= 100;
            for row in rows {
                if !row.is_object() {
                    return Err(bad("Phần tử danh sách phải là object."));
                }
                visit(row)?;
            }
            if !has_next(&response.headers)? && !full {
                return Ok(());
            }
        }
        Err(error(
            "TOO_MANY_PAGES",
            "Vượt 10 trang, danh sách chưa đầy đủ.",
        ))
    }
    pub async fn label_names(&self, repo: &str) -> Result<HashSet<String>> {
        let mut names = HashSet::new();
        self.pages(format!("{}/labels?", repo_path(repo)?), |row| {
            names.insert(parse_label(&row)?);
            Ok(())
        })
        .await?;
        Ok(names)
    }
    pub async fn list_issues(&self, repo: &str) -> Result<Vec<IssueRef>> {
        let mut issues = Vec::new();
        self.pages(format!("{}/issues?state=all&", repo_path(repo)?), |row| {
            if let Some(issue) = parse_issue(row)? {
                issues.push(issue);
            }
            Ok(())
        })
        .await?;
        Ok(issues)
    }

    /// GET một issue (title/state/assignees/labels); PR hoặc phản hồi sai là lỗi. Dùng để đọc lại trước khi ghi.
    pub async fn get_issue_detail(&self, repo: &str, number: u64) -> Result<IssueDetail> {
        let response = self
            .get(&format!("{}/issues/{number}", repo_path(repo)?))
            .await?;
        if response.status != 200 {
            return Err(error("NOT_FOUND", "Không đọc được issue."));
        }
        let row: Value =
            serde_json::from_slice(&response.body).map_err(|_| bad("Phản hồi issue sai JSON."))?;
        parse_issue_detail(row)?.ok_or_else(|| bad("Mục này là pull request."))
    }

    /// Như `list_issues` nhưng kèm title/state/assignees/labels, cho báo cáo đồng bộ chỉ đọc.
    pub async fn list_issue_details(&self, repo: &str) -> Result<Vec<IssueDetail>> {
        let mut issues = Vec::new();
        self.pages(format!("{}/issues?state=all&", repo_path(repo)?), |row| {
            if let Some(issue) = parse_issue_detail(row)? {
                issues.push(issue);
            }
            Ok(())
        })
        .await?;
        Ok(issues)
    }
}

pub(crate) fn parse_issue_detail(row: Value) -> Result<Option<IssueDetail>> {
    let Some(issue) = parse_issue(row.clone())? else {
        return Ok(None);
    };
    let names = |field: &str, key: &str| -> Result<Vec<String>> {
        row[field]
            .as_array()
            .ok_or_else(|| bad("Issue thiếu danh sách assignees hoặc labels."))?
            .iter()
            .map(|x| {
                x[key]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| bad("Assignee/nhãn phải có tên là chuỗi."))
            })
            .collect()
    };
    Ok(Some(IssueDetail {
        number: issue.number,
        state: row["state"].as_str().unwrap_or_default().to_owned(),
        title: row["title"]
            .as_str()
            .ok_or_else(|| bad("Issue thiếu title."))?
            .to_owned(),
        body: issue.body.unwrap_or_default(),
        assignees: names("assignees", "login")?,
        labels: names("labels", "name")?,
    }))
}

fn parse_label(row: &Value) -> Result<String> {
    row["name"]
        .as_str()
        .map(fold)
        .ok_or_else(|| bad("Tên nhãn phải là chuỗi."))
}

fn parse_issue(row: Value) -> Result<Option<IssueRef>> {
    if row["pull_request"]
        .as_object()
        .is_some_and(|obj| !obj.is_empty())
    {
        return Ok(None);
    }
    if !matches!(row["state"].as_str(), Some("open" | "closed")) || !row["html_url"].is_string() {
        return Err(bad("Issue thiếu hoặc sai state/html_url."));
    }
    if row.get("body").is_none() {
        return Err(bad("Thiếu body nên không thể kiểm tra marker."));
    }
    let issue: IssueRef =
        serde_json::from_value(row).map_err(|_| bad("Issue thiếu hoặc sai number/body."))?;
    if issue.number == 0 {
        return Err(bad("Số issue phải dương."));
    }
    Ok(Some(issue))
}
