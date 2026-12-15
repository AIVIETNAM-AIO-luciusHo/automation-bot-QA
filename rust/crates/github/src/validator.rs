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
    let mut cache = HashMap::new();
    for (task, r) in eligible.clone() {
        for login in &r.assignees {
            let key = login.to_ascii_lowercase();
            let allowed = match cache.get(&key) {
                Some(&allowed) => allowed,
                None => {
                    let allowed = client.can_assign(repo, login).await.map_err(|mut err| {
                        err.message = format!(
                            "{}: kiểm tra assignee {login:?} thất bại. {}",
                            task.id, err.message
                        );
                        err
                    })?;
                    cache.insert(key, allowed);
                    allowed
                }
            };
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
    if eligible.clone().any(|(task, _)| !task.labels.is_empty()) {
        let names = client.label_names(repo).await?;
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
