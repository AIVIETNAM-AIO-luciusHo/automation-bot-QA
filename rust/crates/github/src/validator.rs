use super::{bad, error, fold, GitHubClient, GitHubError, Result};
use github_bot_core::{Diagnostic, Level, Resolved, Task};
use std::collections::HashMap;

fn block(err: GitHubError, task: Option<&Task>) -> Diagnostic {
    Diagnostic {
        code: err.code.into(),
        level: Level::Error,
        line: None,
        message: Some(err.message),
        task_id: task.map(|t| t.id.clone()),
    }
}

pub async fn validate_against_github(
    client: &GitHubClient,
    repo: &str,
    tasks: &[Task],
    resolved: &[Resolved],
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let Err(err) = check(client, repo, tasks, resolved, &mut diagnostics).await {
        diagnostics.push(block(err, None));
    }
    diagnostics
}

async fn check(
    client: &GitHubClient,
    repo: &str,
    tasks: &[Task],
    resolved: &[Resolved],
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
    if tasks.len() != resolved.len() {
        return Err(error("INVALID_INPUT", "Thiếu kết quả phân giải nhiệm vụ."));
    }
    let info = client.get_repo(repo).await?.ok_or_else(|| {
        error(
            "REPO_NOT_FOUND",
            "Repo không tồn tại hoặc không có quyền truy cập.",
        )
    })?;
    if !info["full_name"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(repo))
    {
        return Err(bad("Repo thiếu hoặc sai full_name."));
    }
    if info.get("disabled").is_some_and(|v| !v.is_boolean()) {
        return Err(bad("Trường disabled phải là boolean."));
    }
    if info["archived"] != false || info["disabled"] == true {
        return Err(error(
            "REPO_READONLY",
            "Repo bị lưu trữ, vô hiệu hóa hoặc thiếu archived.",
        ));
    }
    if info["has_issues"] != true {
        return Err(error(
            "ISSUES_DISABLED",
            "Repo tắt Issues hoặc thiếu has_issues.",
        ));
    }
    let eligible = tasks.iter().zip(resolved).filter(|(_, r)| !r.blocked());
    let perms = &info["permissions"];
    if eligible.clone().any(|(_, r)| !r.assignees.is_empty())
        && perms["push"] != true
        && perms["triage"] != true
    {
        return Err(error(
            "NO_ASSIGN_PERMISSION",
            "Token thiếu quyền push/triage để phân công.",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut jobs = Vec::new();
    for (_, r) in eligible.clone() {
        for login in &r.assignees {
            if seen.insert(login.to_ascii_lowercase()) {
                jobs.push(Some(login.clone()));
            }
        }
    }
    if eligible.clone().any(|(task, _)| !task.labels.is_empty()) {
        jobs.push(None);
    }
    enum Checked {
        Login(String, bool),
        Labels(std::collections::HashSet<String>),
    }
    let mut cache = HashMap::new();
    let mut labels = None;
    let mut running = tokio::task::JoinSet::new();
    let mut jobs = jobs.into_iter().enumerate();
    let mut handles = std::collections::BTreeMap::new();
    let mut failure = None;
    loop {
        while failure.is_none() && running.len() < client.reads.limit {
            let Some((index, job)) = jobs.next() else {
                break;
            };
            let mut client = client.clone();
            client.source_index = index;
            let repo = repo.to_owned();
            let handle = running.spawn(async move {
                let result = match job {
                    Some(login) => client
                        .can_assign(&repo, &login)
                        .await
                        .map(|ok| Checked::Login(login.to_ascii_lowercase(), ok)),
                    None => client.label_names(&repo).await.map(Checked::Labels),
                };
                (index, result)
            });
            handles.insert(index, handle);
        }
        let Some(result) = running.join_next().await else {
            break;
        };
        let (index, result) = match result {
            Ok(row) => row,
            Err(e) if e.is_cancelled() && failure.is_some() => continue,
            Err(_) => return Err(error("READ_FAILED", "Tác vụ đọc GitHub bị gián đoạn.")),
        };
        if handles.remove(&index).is_none() {
            continue;
        }
        match result {
            Ok(Checked::Login(key, ok)) => {
                cache.insert(key, ok);
            }
            Ok(Checked::Labels(names)) => labels = Some(names),
            Err(err) => {
                // Dừng cấp việc. Chỉ giữ GET đứng trước lỗi để chọn lỗi đầu theo nguồn.
                for (_, handle) in handles.split_off(&index) {
                    handle.abort();
                }
                failure = Some(err);
            }
        }
        if handles.is_empty() {
            if let Some(err) = failure {
                return Err(err);
            }
        }
    }
    // Phát lỗi theo thứ tự task và trường trong nguồn, độc lập với lịch GET.
    for (task, r) in eligible.clone() {
        for login in &r.assignees {
            let allowed = cache[&login.to_ascii_lowercase()];
            if !allowed {
                diagnostics.push(block(
                    error(
                        "NOT_ASSIGNABLE",
                        &format!(
                            "{}: '{login}' không thể được assign trong '{repo}'.",
                            task.id
                        ),
                    ),
                    Some(task),
                ))
            }
        }
    }
    if let Some(names) = labels {
        for (task, _) in eligible {
            for label in &task.labels {
                if !names.contains(&fold(label)) {
                    let shown: String = label.chars().take(50).collect();
                    diagnostics.push(block(
                        error(
                            "LABEL_MISSING",
                            &format!("{}: label '{shown}' không tồn tại trong '{repo}'.", task.id),
                        ),
                        Some(task),
                    ))
                }
            }
        }
    }
    Ok(())
}
