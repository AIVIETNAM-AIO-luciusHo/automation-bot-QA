use super::*;
use github_bot_core::{
    planning::{Action, Plan, PlanItem},
    Resolved, Task,
};
use serde_json::json;
use std::{fs::File, io::Write, path::Path};

pub async fn apply_plan(
    path: &Path,
    hash: &str,
    write: bool,
    repo: &str,
) -> std::result::Result<bool, String> {
    if !write {
        return Err("[WRITE_REQUIRED] Cần --write để ghi GitHub.".into());
    }
    let plan = Plan::load_approved(path, hash, repo)?;
    let path = path
        .canonicalize()
        .map_err(|_| "[INVALID_PLAN] Không xác nhận được đường dẫn plan.")?;
    if !path.starts_with(std::env::current_dir().map_err(|_| "[IO] Không đọc được workspace.")?)
    {
        return Err("[INVALID_PLAN] Plan nằm ngoài workspace.".into());
    }
    let client = GitHubClient::from_env()
        .and_then(|c| c.with_concurrency(1))
        .map_err(describe)?;
    execute(&client, &plan, &path).await
}

fn describe(e: GitHubError) -> String {
    format!("[{}] {}", e.code, e.message)
}

async fn execute(
    client: &GitHubClient,
    plan: &Plan,
    path: &Path,
) -> std::result::Result<bool, String> {
    let repo = plan.repo();
    let (tasks, resolved): (Vec<_>, Vec<_>) = plan
        .items()
        .iter()
        .filter(|i| i.action == Action::Create)
        .map(|i| {
            (
                Task {
                    id: i.task_id.clone(),
                    labels: i.labels.clone(),
                    ..Task::default()
                },
                Resolved {
                    assignees: i.assignees.clone(),
                    ..Resolved::default()
                },
            )
        })
        .unzip();
    if let Some(d) = validate_against_github(client, repo, &tasks, &resolved)
        .await
        .first()
    {
        return Err(format!(
            "[{}] Không thể xác nhận plan với GitHub, hãy chạy lại plan.",
            d.code
        ));
    }
    let issues = client.list_issues(repo).await.map_err(describe)?;
    if plan.has_conflict(&issues, plan.items()) {
        return Err("[STALE_PLAN] Đã có issue cùng khóa, hãy chạy lại plan.".into());
    }
    run_tasks(plan, path, |item| create(client, plan, item)).await
}

async fn run_tasks<'a, F: std::future::Future<Output = Result<Value>>>(
    plan: &'a Plan,
    path: &Path,
    mut create_one: impl FnMut(&'a PlanItem) -> F,
) -> std::result::Result<bool, String> {
    let mut log = open_audit(path, plan.plan_sha256())?;
    let mut failed = false;
    for item in plan.items() {
        let mut row = if failed {
            json!({"action":"not_attempted","error":"STOPPED"})
        } else if item.action == Action::Skip {
            json!({"action":"skip_existing","issue_number":item.issue_number})
        } else {
            match create_one(item).await {
                Ok(row) => row,
                Err(e) => json!({"action":"error","error":describe(e)}),
            }
        };
        row["task_id"] = json!(item.task_id);
        row["timestamp"] = json!(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs());
        for key in ["issue_number", "url", "assignees", "error"] {
            if row.get(key).is_none() {
                row[key] = Value::Null;
            }
        }
        failed |= !row["error"].is_null();
        let saved = writeln!(log, "{row}").and_then(|()| log.flush());
        println!(
            "{} {} {} {}",
            item.task_id,
            match row["action"].as_str() {
                Some("created") => "đã tạo",
                Some("skip_existing") => "bỏ qua issue đã có",
                Some("not_attempted") => "chưa xử lý",
                _ => "lỗi",
            },
            row["url"].as_str().unwrap_or(""),
            row["error"].as_str().unwrap_or("")
        );
        if saved.is_err() {
            println!(
                "LỖI [AUDIT_WRITE] Audit thiếu dữ liệu, issue có thể đã tạo. Hãy chạy lại plan."
            );
            return Ok(false);
        }
    }
    if failed {
        println!("LỖI [APPLY_FAILED] Đã dừng, hãy kiểm tra issue và chạy lại plan.");
    }
    Ok(!failed)
}

fn open_audit(path: &Path, hash: &str) -> std::result::Result<File, String> {
    let audit = path.with_file_name(format!("audit-{}.jsonl", &hash[..8]));
    File::create_new(audit)
        .map_err(|_| "[AUDIT_OPEN] Audit đã tồn tại hoặc không tạo được, chưa ghi GitHub.".into())
}

async fn create(client: &GitHubClient, plan: &Plan, item: &PlanItem) -> Result<Value> {
    let repo = plan.repo();
    let issues = client.list_issues(repo).await?;
    if plan.has_conflict(&issues, std::slice::from_ref(item)) {
        return Err(error(
            "DUPLICATE_MARKER",
            "Marker vừa xuất hiện, hãy chạy lại plan.",
        ));
    }
    #[cfg(not(test))]
    let base = "https://api.github.com";
    #[cfg(test)]
    let base = &client.base;
    let payload = json!({
        "title": item.title, "body": item.body,
        "assignees": item.assignees, "labels": item.labels
    });
    let mut response = client
        .http
        .post(format!("{base}{}/issues", repo_path(repo)?))
        .header(AUTHORIZATION, client.authorization.0.clone())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .json(&payload)
        .send()
        .await
        .map_err(network)?;
    let status = response.status().as_u16();
    check_status(status)?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(bad("Phản hồi quá lớn."));
        }
        body.extend_from_slice(&chunk);
    }
    let data = serde_json::from_slice(&body).map_err(|_| bad("Phản hồi tạo issue sai JSON."))?;
    verify(repo, item, &data)
}

fn check_status(status: u16) -> Result<()> {
    if status != 201 {
        let code = match status {
            401 => "AUTH_FAILED",
            403 => "FORBIDDEN",
            422 => "VALIDATION_FAILED",
            429 => "RATE_LIMITED",
            500..=599 => "SERVER_ERROR",
            300..=399 => "REDIRECT",
            _ => "UNEXPECTED_STATUS",
        };
        return Err(error(
            code,
            &format!("HTTP {status}, chưa xác nhận tạo issue."),
        ));
    }
    Ok(())
}

fn verify(repo: &str, item: &PlanItem, data: &Value) -> Result<Value> {
    let number = data["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| bad("Số issue không hợp lệ."))?;
    // Không đưa URL hoặc thông báo tùy ý từ máy chủ vào audit.
    let url = format!("https://github.com/{repo}/issues/{number}");
    if !data["html_url"]
        .as_str()
        .is_some_and(|u| u.eq_ignore_ascii_case(&url))
    {
        return Err(bad("URL issue không khớp."));
    }
    let actual = data["assignees"].as_array().and_then(|rows| {
        rows.iter()
            .map(|a| a["login"].as_str().filter(|s| valid_login(s)))
            .collect::<Option<Vec<_>>>()
    });
    let labels = data["labels"].as_array().and_then(|rows| {
        rows.iter()
            .map(parse_label)
            .collect::<Result<HashSet<_>>>()
            .ok()
    });
    let mut row = json!({"action":"created","issue_number":number,"url":url});
    if actual
        .as_ref()
        .map(|v| v.iter().map(|a| fold(a)).collect::<HashSet<_>>())
        != Some(item.assignees.iter().map(|a| fold(a)).collect())
    {
        row["error"] = json!("[ASSIGNEE_MISMATCH] Không xác nhận được phân công.");
    } else {
        row["assignees"] = json!(actual);
    }
    if labels != Some(item.labels.iter().map(|l| fold(l)).collect()) && row.get("error").is_none() {
        row["error"] = json!("[LABEL_MISMATCH] Không xác nhận được nhãn.");
    }
    Ok(row)
}

#[cfg(test)]
#[path = "../executor_tests.rs"]
mod tests;
