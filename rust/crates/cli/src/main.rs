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
    /// Kiểm tra nhiệm vụ Markdown, mặc định ngoại tuyến.
    Validate {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        members: Option<PathBuf>,
        #[arg(long)]
        check_github: bool,
        #[arg(long)]
        repo: Option<String>,
    },
}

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
    match validate().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            println!("LỖI {message}");
            ExitCode::from(2)
        }
    }
}

async fn validate() -> Result<bool, String> {
    let Cli {
        command:
            Command::Issues {
                command:
                    IssuesCommand::Validate {
                        input,
                        members,
                        check_github,
                        repo,
                    },
            },
    } = Cli::parse();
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
    let (tasks, diags) = parse_markdown(&text, &input.to_string_lossy());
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
    if check_github {
        let client = GitHubClient::from_env().map_err(|e| format!("[{}] {}", e.code, e.message))?;
        blocks += report(
            &validate_against_github(&client, &repo, &tasks, &resolved).await,
            "BLOCK",
        );
    }
    println!(
        "{} task, {errors} lỗi, {warnings} cảnh báo, {blocks} BLOCK.",
        tasks.len()
    );
    Ok(errors + blocks == 0)
}
