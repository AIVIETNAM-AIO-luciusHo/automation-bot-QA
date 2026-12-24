use super::*;
use github_bot_core::{
    planning::{Action, Plan, PlanItem},
    sync::{MetaState, SyncPlan, SyncPlanItem, SyncStatus},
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
    let path = workspace_path(path)?;
    let client = GitHubClient::from_env()
        .and_then(|c| c.with_concurrency(1))
        .map_err(describe)?;
    execute(&client, &plan, &path).await
}

fn workspace_path(path: &Path) -> std::result::Result<std::path::PathBuf, String> {
    let path = path
        .canonicalize()
        .map_err(|_| "[INVALID_PLAN] Không xác nhận được đường dẫn plan.")?;
    if !path.starts_with(std::env::current_dir().map_err(|_| "[IO] Không đọc được workspace.")?)
    {
        return Err("[INVALID_PLAN] Plan nằm ngoài workspace.".into());
    }
    Ok(path)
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
        finish_row(&mut row, &item.task_id);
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

fn finish_row(row: &mut Value, task_id: &str) {
    row["task_id"] = json!(task_id);
    row["timestamp"] = json!(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs());
    for key in ["issue_number", "url", "assignees", "error"] {
        if row.get(key).is_none() {
            row[key] = Value::Null;
        }
    }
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

/// Ghi METADATA (title, assignees, labels) cho issue DRIFT theo `sync_plan.json` đã duyệt bằng hash.
/// Không sửa body, không đóng/xóa/mở lại, không tạo label; chỉ THÊM assignee/nhãn thiếu.
pub async fn apply_sync(
    path: &Path,
    hash: &str,
    write: bool,
    repo: &str,
) -> std::result::Result<bool, String> {
    if !write {
        return Err("[WRITE_REQUIRED] Cần --write để ghi GitHub.".into());
    }
    let plan = SyncPlan::load_approved(path, hash, repo)?;
    let path = workspace_path(path)?;
    if !plan.items().iter().any(SyncPlanItem::has_writes) {
        println!("Không có metadata nào cần ghi.");
        return Ok(true);
    }
    let client = GitHubClient::from_env()
        .and_then(|c| c.with_concurrency(1))
        .map_err(describe)?;
    execute_sync(&client, &plan, &path).await
}

async fn execute_sync(
    client: &GitHubClient,
    plan: &SyncPlan,
    path: &Path,
) -> std::result::Result<bool, String> {
    let (tasks, resolved): (Vec<_>, Vec<_>) = plan
        .items()
        .iter()
        .filter(|i| i.has_writes())
        .map(|i| {
            (
                Task {
                    id: i.task_id.clone(),
                    labels: i.add_labels.clone(),
                    ..Task::default()
                },
                Resolved {
                    assignees: i.add_assignees.clone(),
                    ..Resolved::default()
                },
            )
        })
        .unzip();
    // Nhãn phải tồn tại và assignee phải gán được; không để GitHub tự quyết với nhãn lạ.
    if let Some(d) = validate_against_github(client, plan.repo(), &tasks, &resolved)
        .await
        .first()
    {
        return Err(format!(
            "[{}] Không thể xác nhận plan với GitHub, hãy chạy lại sync.",
            d.code
        ));
    }
    let mut log = open_audit(path, plan.sync_sha256())?;
    let mut failed = false;
    for item in plan.items() {
        let mut row = if item.status != SyncStatus::Drift || !item.has_writes() {
            let action = if item.status == SyncStatus::Drift {
                "manual_only"
            } else {
                "no_change"
            };
            json!({"action": action, "issue_number": item.issue_number})
        } else if failed {
            json!({"action":"not_attempted","error":"STOPPED"})
        } else {
            match patch_one(client, plan.repo(), item).await {
                Ok(row) => row,
                Err(e) => {
                    json!({"action":"error","error":describe(e),"issue_number":item.issue_number})
                }
            }
        };
        finish_row(&mut row, &item.task_id);
        failed |= !row["error"].is_null();
        let saved = writeln!(log, "{row}").and_then(|()| log.flush());
        println!(
            "{} {} {}{}",
            item.task_id,
            match row["action"].as_str() {
                Some("updated") => "đã cập nhật",
                Some("already_applied") => "đã áp dụng trước đó",
                Some("no_change") => "không có gì để ghi",
                Some("manual_only") => "chỉ có việc xử lý tay (không ghi)",
                Some("not_attempted") => "chưa xử lý",
                _ => "lỗi",
            },
            row["url"].as_str().unwrap_or(""),
            row["error"].as_str().unwrap_or("")
        );
        for note in &item.manual {
            println!("  Cần xử lý tay: {note}");
        }
        if saved.is_err() {
            println!(
                "LỖI [AUDIT_WRITE] Audit thiếu dữ liệu, issue có thể đã sửa. Hãy chạy lại sync."
            );
            return Ok(false);
        }
    }
    if failed {
        println!("LỖI [APPLY_FAILED] Đã dừng, hãy kiểm tra issue và chạy lại sync.");
    }
    Ok(!failed)
}

/// Đọc lại issue và so với trạng thái trong plan rồi mới PATCH đúng các trường được duyệt.
async fn patch_one(client: &GitHubClient, repo: &str, item: &SyncPlanItem) -> Result<Value> {
    let (Some(number), Some(before), Some(after)) = (item.issue_number, &item.before, item.after())
    else {
        return Err(bad("Mục metadata thiếu dữ liệu."));
    };
    let current = MetaState::from(&client.get_issue_detail(repo, number).await?);
    if current.same_as(&after) {
        return Ok(json!({"action":"already_applied","issue_number":number}));
    }
    if !current.same_as(before) {
        return Err(error(
            "STALE",
            "Issue đã đổi so với plan, hãy chạy lại sync.",
        ));
    }
    let mut payload = serde_json::Map::new();
    if item.set_title.is_some() {
        payload.insert("title".into(), json!(after.title));
    }
    // PATCH thay toàn bộ tập: gửi hợp của phần hiện có và phần thiếu để giữ phần người dùng thêm.
    if !item.add_assignees.is_empty() {
        payload.insert("assignees".into(), json!(after.assignees));
    }
    if !item.add_labels.is_empty() {
        payload.insert("labels".into(), json!(after.labels));
    }
    #[cfg(not(test))]
    let base = "https://api.github.com";
    #[cfg(test)]
    let base = &client.base;
    let mut response = client
        .http
        .patch(format!("{base}{}/issues/{number}", repo_path(repo)?))
        .header(AUTHORIZATION, client.authorization.0.clone())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .json(&payload)
        .send()
        .await
        .map_err(network)?;
    let status = response.status().as_u16();
    if status != 200 {
        let code = match status {
            401 => "AUTH_FAILED",
            403 => "FORBIDDEN",
            404 => "NOT_FOUND",
            422 => "VALIDATION_FAILED",
            429 => "RATE_LIMITED",
            500..=599 => "SERVER_ERROR",
            300..=399 => "REDIRECT",
            _ => "UNEXPECTED_STATUS",
        };
        return Err(error(
            code,
            &format!("HTTP {status}, chưa xác nhận cập nhật issue."),
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(bad("Phản hồi quá lớn."));
        }
        body.extend_from_slice(&chunk);
    }
    let data: Value =
        serde_json::from_slice(&body).map_err(|_| bad("Phản hồi cập nhật sai JSON."))?;
    verify_patch(repo, number, &after, &data)
}

fn verify_patch(repo: &str, number: u64, after: &MetaState, data: &Value) -> Result<Value> {
    let url = format!("https://github.com/{repo}/issues/{number}");
    let detail =
        parse_issue_detail(data.clone())?.ok_or_else(|| bad("Phản hồi là pull request."))?;
    if detail.number != number
        || !data["html_url"]
            .as_str()
            .is_some_and(|u| u.eq_ignore_ascii_case(&url))
    {
        return Err(bad("Phản hồi không đúng issue."));
    }
    let mut row = json!({"action":"updated","issue_number":number,"url":url});
    row["error"] = match after.differs(&MetaState::from(&detail)) {
        Some("title") => json!("[TITLE_MISMATCH] Không xác nhận được tiêu đề."),
        Some("assignees") => json!("[ASSIGNEE_MISMATCH] Không xác nhận được phân công."),
        Some("labels") => json!("[LABEL_MISMATCH] Không xác nhận được nhãn."),
        Some(_) => json!("[STATE_CHANGED] Trạng thái issue đổi ngoài ý muốn."),
        None => Value::Null,
    };
    Ok(row)
}

#[cfg(test)]
#[path = "../sync_apply_tests.rs"]
mod sync_tests;
#[cfg(test)]
#[path = "../executor_tests.rs"]
mod tests;
