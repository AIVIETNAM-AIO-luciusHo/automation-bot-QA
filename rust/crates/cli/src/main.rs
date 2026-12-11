use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use github_bot_core::read_markdown;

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
    /// Kiểm tra khả năng đọc tệp Markdown trong thư mục làm việc.
    Validate {
        /// Đường dẫn đến tệp Markdown.
        #[arg(long)]
        input: PathBuf,
    },
}

fn main() -> ExitCode {
    let Cli {
        command: Command::Issues {
            command: IssuesCommand::Validate { input },
        },
    } = Cli::parse();

    match read_markdown(std::path::Path::new("."), &input) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("[{}] {error}", error.code());
            ExitCode::FAILURE
        }
    }
}
