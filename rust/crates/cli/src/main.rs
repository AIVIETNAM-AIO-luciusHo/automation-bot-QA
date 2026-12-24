use std::{fmt::Write, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use github_bot_core::{
    load_members, parse_markdown, read_markdown, resolve_task, Diagnostic, Level,
};
use github_bot_github::{validate_against_github, GitHubClient};

#[derive(Parser)]
#[command(version, about = "Công cụ xử lý nhiệm vụ Markdown")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Làm việc với nhiệm vụ Markdown.
    Issues {
        #[command(subcommand)]
        command: IssuesCommand,
    },
}

#[derive(Subcommand)]
enum IssuesCommand {
    /// Lập kế hoạch, chỉ đọc GitHub.
    Plan {
        #[arg(long)]
        input: PathBuf,
        /// Số GET đồng thời (1–32).
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=32))]
        concurrency: u8,
        #[arg(long)]
        members: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        output_dir: PathBuf,
    },
    /// So task với issue đã tạo, chỉ đọc GitHub: báo UNCHANGED/DRIFT/CONFLICT/MISSING/ORPHAN.
    Sync {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        members: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        output_dir: PathBuf,
    },
    /// Ghi METADATA (title, assignees, labels) theo sync_plan.json đã duyệt bằng hash. Không sửa body.
    SyncApply {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long, default_value = "")]
        approve_hash: String,
        #[arg(long)]
        write: bool,
    },
    /// Tạo issue theo kế hoạch đã duyệt.
    Apply {
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long, default_value = "")]
        approve_hash: String,
        #[arg(long)]
        write: bool,
    },
    /// Kiểm tra nhiệm vụ Markdown, mặc định ngoại tuyến.
    Validate {
        #[arg(long)]
        input: PathBuf,
        /// Số GET đồng thời (1–32).
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=32))]
        concurrency: u8,
        #[arg(long)]
        members: Option<PathBuf>,
        #[arg(long)]
        check_github: bool,
        #[arg(long)]
        repo: Option<String>,
    },
}

const SYNC_FILES: [&str; 3] = ["SYNC_REPORT.md", "sync_report.json", "sync_plan.json"];

fn show(message: &str) -> String {
    let mut shown = String::new();
    for c in message.chars() {
        match c {
            c if c.is_control() => write!(shown, "\\x{:02x}", c as u32).unwrap(),
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                write!(shown, "\\u{:04x}", c as u32).unwrap()
            }
            _ => shown.push(c),
        }
    }
    shown
}

#[test]
fn show_preserves_quotes_and_escapes_terminal_controls() {
    assert_eq!(
        show("'An'\x1b\r\u{009b}\u{202e}"),
        r"'An'\x1b\x0d\x9b\u202e"
    );
}

fn report(diags: &[Diagnostic], kind: &str) -> usize {
    let mut count = 0;
    for d in diags {
        let level = match d.level {
            Level::Error => {
                count += 1;
                kind
            }
            Level::Warning => "WARNING",
        };
        let line = d.line.map(|n| format!(" dòng {n}")).unwrap_or_default();
        let message = d.message.as_deref().unwrap_or_default();
        let prefix = d
            .task_id
            .as_ref()
            .map(|id| format!("{id}: "))
            .unwrap_or_default();
        let detail = message.strip_prefix(&prefix).unwrap_or(message);
        println!(
            "{level}{line} [{}] {}",
            d.code,
            show(&format!("{prefix}{detail}"))
        );
    }
    count
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            println!("LỖI {message}");
            ExitCode::from(2)
        }
    }
}

async fn run() -> Result<bool, String> {
    let Command::Issues { command } = Cli::parse().command;
    let mut sync = false;
    let (input, members, repo, check_github, output, concurrency) = match command {
        IssuesCommand::Apply {
            plan,
            repo,
            approve_hash,
            write,
        } => return github_bot_github::apply_plan(&plan, &approve_hash, write, &repo).await,
        IssuesCommand::SyncApply {
            plan,
            repo,
            approve_hash,
            write,
        } => return github_bot_github::apply_sync(&plan, &approve_hash, write, &repo).await,
        IssuesCommand::Sync {
            input,
            members,
            repo,
            output_dir,
        } => {
            sync = true;
            (input, Some(members), Some(repo), false, Some(output_dir), 8)
        }
        IssuesCommand::Validate {
            input,
            concurrency,
            members,
            repo,
            check_github,
        } => (input, members, repo, check_github, None, concurrency),
        IssuesCommand::Plan {
            input,
            concurrency,
            members,
            repo,
            output_dir,
        } => (
            input,
            Some(members),
            Some(repo),
            true,
            Some(output_dir),
            concurrency,
        ),
    };
    let repo = repo.unwrap_or_default();
    if check_github && (repo.is_empty() || members.is_none()) {
        return Err("[MISSING_ARGS] --check-github cần --repo OWNER/REPO và --members.".into());
    }
    let root = std::path::Path::new(".");
    let text = read_markdown(root, &input).map_err(|e| format!("[{}] {e}", e.code()))?;
    let directory = members
        .map(|p| load_members(root, &p))
        .transpose()
        .map_err(|e| format!("[{}] {e}", e.code()))?;
    let source = if output.is_some() {
        let root = root
            .canonicalize()
            .map_err(|_| "[IO] Không đọc được workspace.")?;
        root.join(&input)
            .strip_prefix(root)
            .ok()
            .and_then(|p| p.to_str())
            .ok_or("[INVALID_SOURCE] Sai đường dẫn nguồn.")?
            .to_owned()
    } else {
        input.to_string_lossy().into_owned()
    };
    let (tasks, diags) = parse_markdown(&text, &source);
    let errors = report(&diags, "ERROR");
    let mut warnings = diags.len() - errors;
    let mut blocks = 0;
    let mut resolved = Vec::new();
    if let Some(directory) = directory {
        for task in &tasks {
            let r = resolve_task(task, &directory, false);
            let count = report(&r.diagnostics, "BLOCK");
            blocks += count;
            warnings += r.diagnostics.len() - count;
            resolved.push(r);
        }
    }
    if output.is_some() && errors > 0 {
        return Ok(false);
    }
    if sync {
        use github_bot_core::sync::{build_sync_report, SyncStatus};
        let dir = output.expect("sync luôn có output-dir");
        check_output(&dir, &SYNC_FILES).map_err(|_| {
            "[OUTPUT_ERROR] Thư mục đầu ra không hợp lệ (ngoài workspace hoặc symlink)."
        })?;
        let client = GitHubClient::from_env().map_err(|e| format!("[{}] {}", e.code, e.message))?;
        // Chỉ GET. Không đọc được danh sách đầy đủ thì không báo cáo (fail closed).
        let issues = client
            .list_issue_details(&repo)
            .await
            .map_err(|e| format!("[{}] {}", e.code, e.message))?;
        let report = build_sync_report(&repo, &source, &tasks, &resolved, &issues)
            .map_err(|e| format!("[SYNC_ERROR] {e}"))?;
        let plan = report.to_plan();
        write_files(
            &dir,
            &[
                (SYNC_FILES[0], report.render_md()),
                (SYNC_FILES[1], report.render_json()),
                (SYNC_FILES[2], plan.render_json()),
            ],
        )
        .map_err(|_| "[OUTPUT_ERROR] Không ghi được artifact mới trong workspace.")?;
        println!(
            "{} task, {} UNCHANGED, {} DRIFT, {} CONFLICT, {} MISSING, {} ORPHAN.",
            tasks.len(),
            report.count(SyncStatus::Unchanged),
            report.count(SyncStatus::Drift),
            report.count(SyncStatus::Conflict),
            report.count(SyncStatus::Missing),
            report.count(SyncStatus::Orphan),
        );
        println!("sync_sha256: {}", plan.sync_sha256());
        return Ok(report.is_clean() && blocks == 0);
    }
    if check_github {
        let client = GitHubClient::from_env()
            .and_then(|c| c.with_concurrency(concurrency))
            .map_err(|e| format!("[{}] {}", e.code, e.message))?;
        let mut diagnostics = validate_against_github(&client, &repo, &tasks, &resolved).await;
        blocks += report(&diagnostics, "BLOCK");
        if let Some(dir) = output {
            use github_bot_core::planning::{build_plan, Action, IssueSnapshot};
            let issues = if diagnostics.iter().any(|d| d.task_id.is_none()) {
                None
            } else {
                match client.list_issues(&repo).await {
                    Ok(rows) => Some(rows),
                    Err(e) => {
                        println!("BLOCK [{}] {}", e.code, e.message);
                        diagnostics.push(Diagnostic {
                            code: e.code.into(),
                            level: Level::Error,
                            line: None,
                            task_id: None,
                            message: Some(e.message),
                        });
                        None
                    }
                }
            };
            let snapshot = issues.as_deref().map(|issues| IssueSnapshot {
                repo: &repo,
                issues,
            });
            let plan = build_plan(
                &repo,
                &source,
                &tasks,
                &resolved,
                &diagnostics,
                snapshot,
                50,
            )
            .map_err(|e| format!("[PLAN_ERROR] {e}"))?;
            save(&dir, &plan)
                .map_err(|_| "[OUTPUT_ERROR] Không ghi được artifact mới trong workspace.")?;
            let count = |a| plan.items().iter().filter(|i| i.action == a).count();
            println!(
                "{} task, {} CREATE, {} SKIP, {} BLOCK.\nplan_sha256: {}",
                tasks.len(),
                count(Action::Create),
                count(Action::Skip),
                count(Action::Block),
                plan.plan_sha256()
            );
            return Ok(count(Action::Block) == 0 && blocks == 0 && issues.is_some());
        }
    }
    println!(
        "{} task, {errors} lỗi, {warnings} cảnh báo, {blocks} BLOCK.",
        tasks.len()
    );
    Ok(errors + blocks == 0)
}

fn save(dir: &std::path::Path, plan: &github_bot_core::planning::Plan) -> std::io::Result<()> {
    write_files(
        dir,
        &[
            ("PREVIEW.md", plan.render_md()),
            ("plan.json", plan.render_json()),
        ],
    )
}

/// Kiểm (và nếu `create` thì tạo) thư mục đầu ra trong workspace; từ chối symlink và thành phần lạ.
fn output_dir(dir: &std::path::Path, create: bool) -> std::io::Result<std::path::PathBuf> {
    use std::{fs, path::Component};
    let mut current = std::env::current_dir()?.canonicalize()?;
    let target = current.join(dir);
    let relative = target
        .strip_prefix(&current)
        .map_err(std::io::Error::other)?;
    for part in relative.components() {
        match part {
            Component::Normal(name) => current.push(name),
            Component::CurDir => continue,
            _ => return Err(std::io::ErrorKind::InvalidInput.into()),
        }
        if current.is_symlink() || (current.exists() && !current.is_dir()) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        if create && !current.exists() {
            fs::create_dir(&current)?;
        }
    }
    Ok(current)
}

/// Từ chối artifact đích là symlink hoặc không phải tệp thường.
fn check_targets(current: &std::path::Path, names: &[&str]) -> std::io::Result<()> {
    if names.iter().any(|n| {
        let p = current.join(n);
        p.is_symlink() || (p.exists() && !p.is_file())
    }) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

/// Kiểm trước (không tạo gì) để lỗi đường dẫn đầu ra dừng chương trình trước khi đọc GitHub.
fn check_output(dir: &std::path::Path, names: &[&str]) -> std::io::Result<()> {
    check_targets(&output_dir(dir, false)?, names)
}

/// Ghi các artifact (tên cố định) vào thư mục trong workspace; ghi xuyên hard link bị chặn bằng rename.
fn write_files(dir: &std::path::Path, files: &[(&str, String)]) -> std::io::Result<()> {
    use std::{fs, io::Write};
    let current = output_dir(dir, true)?;
    let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    check_targets(&current, &names)?;
    for (name, text) in files {
        let path = current.join(name);
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        let mut file = fs::File::create_new(&temp)?;
        if let Err(e) = file
            .write_all(text.as_bytes())
            .and_then(|_| fs::rename(&temp, &path))
        {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
    }
    Ok(())
}

#[test]
fn golden_artifacts_round_trip() {
    use github_bot_core::{
        planning::{build_plan, IssueSnapshot, Plan},
        Directory,
    };
    use std::fs;
    let repo = "owner/repo";
    let (tasks,diags)=parse_markdown("## TASK-012: Kiểm tra tạo issue mẫu\n- Phụ trách: TV01\n\n### Mô tả\nNội dung giả cho lần kiểm tra BOT-012.\n","tasks.md");
    assert!(diags.is_empty());
    let directory =
        Directory::from_text("members:\n  TV01: {display_name: Nguyễn An, github: example-dev-1}")
            .unwrap();
    let resolved = [resolve_task(&tasks[0], &directory, false)];
    let plan = build_plan(
        repo,
        "tasks.md",
        &tasks,
        &resolved,
        &[],
        Some(IssueSnapshot { repo, issues: &[] }),
        50,
    )
    .unwrap();
    let dir = PathBuf::from(format!("r6-golden-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    save(&dir, &plan).unwrap();
    let hash = "9d420592298877051f683aa9ecf0e3297b8454043d8e1d25ec635672081363a1";
    let loaded = Plan::load_approved(&dir.join("plan.json"), hash, repo).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("PREVIEW.md")).unwrap(),
        loaded.render_md()
    );
    fs::remove_dir_all(dir).unwrap();
}
