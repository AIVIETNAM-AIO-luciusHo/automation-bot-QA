use std::{
    fs::{self, File},
    io::Read,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Task {
    pub acceptance_criteria: Vec<String>,
    pub assignees: Vec<String>,
    pub collaborators: Vec<String>,
    pub dependencies: Vec<String>,
    pub description: String,
    pub epic: String,
    pub github: Vec<String>,
    pub id: String,
    pub labels: Vec<String>,
    pub priority: Option<Priority>,
    pub source_file: String,
    pub source_reference: String,
    pub title: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    Medium,
    High,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub level: Level,
    pub line: Option<usize>,
    // Fixture chỉ lưu mã, mức, dòng và ID task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub task_id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warning,
}

const MAX_BYTES: u64 = 1_000_000;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("Đường dẫn nằm ngoài thư mục làm việc hoặc chứa thành phần `..`.")]
    OutsideWorkspace,
    #[error("Chỉ đọc tệp Markdown (.md) thông thường.")]
    InvalidFile,
    #[error("Tệp lớn hơn {MAX_BYTES} byte.")]
    TooLarge,
    #[error("Tệp không phải UTF-8 hợp lệ.")]
    InvalidUtf8,
    #[error("Không thể truy cập tệp Markdown hoặc thư mục làm việc.")]
    Io,
}

impl LoadError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::OutsideWorkspace => "OUTSIDE_WORKSPACE",
            Self::InvalidFile => "INVALID_FILE",
            Self::TooLarge => "FILE_TOO_LARGE",
            Self::InvalidUtf8 => "INVALID_UTF8",
            Self::Io => "FILE_IO",
        }
    }
}

/// Đọc Markdown trong workspace và chuẩn hóa BOM cùng ký tự xuống dòng.
pub fn read_markdown(workspace: &Path, path: &Path) -> Result<String, LoadError> {
    read_workspace_text(workspace, path, &["md"])
}

fn read_workspace_text(
    workspace: &Path,
    path: &Path,
    extensions: &[&str],
) -> Result<String, LoadError> {
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(LoadError::OutsideWorkspace);
    }
    let root = workspace.canonicalize().map_err(|_| LoadError::Io)?;
    let candidate = root.join(path);
    if !candidate.starts_with(&root) {
        return Err(LoadError::OutsideWorkspace);
    }
    let target = candidate.canonicalize().map_err(|_| LoadError::Io)?;
    if !target.starts_with(&root) {
        return Err(LoadError::OutsideWorkspace);
    }
    let metadata = fs::metadata(&target).map_err(|_| LoadError::Io)?;
    if !metadata.is_file()
        || !target.extension().is_some_and(|ext| {
            extensions
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
    {
        return Err(LoadError::InvalidFile);
    }
    if metadata.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }

    // shortcut: kiểm tra và mở theo đường dẫn là hai thao tác, cần mở theo
    // descriptor nếu workspace có tiến trình không tin cậy sửa cấu trúc cùng lúc.
    let mut bytes = Vec::new();
    File::open(target)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| LoadError::Io)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| LoadError::InvalidUtf8)?;
    Ok(text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .replace("\r\n", "\n")
        .replace('\r', "\n"))
}

#[cfg(test)]
mod tests;

mod markdown;
pub use markdown::parse_markdown;

mod members;
pub use members::{
    load_members, resolve_task, valid_login, Directory, MembersError, ReferenceError, Resolved,
};

pub mod planning;
pub mod sync;
