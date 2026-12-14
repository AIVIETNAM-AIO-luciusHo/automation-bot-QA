use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Write,
};

use pulldown_cmark::{Event, Parser};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{markdown::decimal::is_decimal_digit, Diagnostic, Level, Priority, Resolved, Task};

const PREFIX: &str = "<!-- github-automation-bot: source=";
const TASK_KEY: &str = "; task_id=";
const SUFFIX: &str = "; schema=v1 -->";
const EMPTY: &str = "_(chưa có)_";
const MAX_ASSIGNEES: usize = 10;

#[derive(Debug, Deserialize)]
pub struct IssueRef {
    pub number: u64,
    pub body: Option<String>,
    #[serde(default)]
    pub pull_request: Value,
}

/// Toàn bộ issue mở và đóng của một repo, sau khi đọc đủ các trang.
pub struct IssueSnapshot<'a> {
    pub repo: &'a str,
    pub issues: &'a [IssueRef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Action {
    Create,
    /// Dành cho M4.
    Update,
    Skip,
    Block,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::Create => "CREATE",
            Self::Update => "UPDATE",
            Self::Skip => "SKIP",
            Self::Block => "BLOCK",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct PlanItem {
    pub action: Action,
    pub assignees: Vec<String>,
    pub body: String,
    pub issue_number: Option<u64>,
    pub labels: Vec<String>,
    pub reasons: Vec<String>,
    pub task_id: String,
    pub title: String,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    items: Vec<PlanItem>,
    plan_sha256: String,
    repo: String,
    schema_version: &'static str,
    source_file: String,
}

#[derive(Debug, Error)]
pub enum PlanError {
    #[error("{count} task vượt giới hạn max_tasks_per_run={limit}.")]
    TooManyTasks { count: usize, limit: usize },
    #[error("Kết quả phân giải không tương ứng với danh sách task.")]
    MissingResolution,
    #[error("Nguồn hoặc ID của task không hợp lệ.")]
    InvalidTask,
}

fn encoded_source(source: &str) -> String {
    let mut encoded = String::new();
    for byte in source.bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("ghi vào String");
        }
    }
    encoded
}

pub fn marker(source_file: &str, task_id: &str) -> String {
    format!(
        "{PREFIX}{}{TASK_KEY}{task_id}{SUFFIX}",
        encoded_source(source_file)
    )
}

fn python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\x1c'..='\x1f')
}

fn line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

fn valid_marker_id(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '-' || is_decimal_digit(c)
}

fn marker_parts(rest: &str) -> Option<(&str, &str, usize)> {
    let source = rest
        .split(|c| matches!(c, ';' | '<' | '>') || python_space(c))
        .next()?;
    let task = rest[source.len()..].strip_prefix(TASK_KEY)?;
    let id = task.split(|c| !valid_marker_id(c)).next()?;
    if id.is_empty() || !task[id.len()..].starts_with(SUFFIX) {
        return None;
    }
    Some((
        source,
        id,
        PREFIX.len() + source.len() + TASK_KEY.len() + id.len() + SUFFIX.len(),
    ))
}

fn index_markers(issues: &[IssueRef]) -> HashMap<(&str, String), Vec<(u64, bool)>> {
    let mut hits = HashMap::<_, Vec<_>>::new();
    for issue in issues {
        if is_pull_request(issue) {
            continue;
        }
        let body = issue
            .body
            .as_deref()
            .unwrap_or("")
            .trim_end_matches(python_space);
        let mut lines = body.split(line_break).peekable();
        while let Some(line) = lines.next() {
            let last = lines.peek().is_none();
            let line = line.trim_matches(python_space);
            for (offset, _) in line.match_indices(PREFIX) {
                if let Some((source, id, length)) = marker_parts(&line[offset + PREFIX.len()..]) {
                    hits.entry((source, id.to_ascii_uppercase()))
                        .or_default()
                        .push((issue.number, last && offset == 0 && length == line.len()));
                }
            }
        }
    }
    hits
}

fn is_pull_request(issue: &IssueRef) -> bool {
    issue
        .pull_request
        .as_object()
        .is_some_and(|object| !object.is_empty())
}

fn neutralize(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\x00'..='\x08'
            | '\x0b'..='\x1f'
            | '\u{7f}'..='\u{9f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => clean.push(' '),
            '<' => clean.push_str("&lt;"),
            _ => clean.push(c),
        }
    }

    let mut spans = Parser::new(&clean)
        .into_offset_iter()
        .filter_map(|(event, range)| matches!(event, Event::Code(_)).then_some(range))
        .peekable();
    // Delimiters from user input must never pair with delimiters generated here.
    let mut used = [false; 4];
    for run in clean.split(|c| c != '`') {
        if let Some(slot) = used.get_mut(run.len()) {
            *slot = true;
        }
    }
    let delimiter = (1..used.len())
        .find(|&len| !used[len])
        .map(|len| &"```"[..len]);
    let mut output = String::with_capacity(clean.len());
    let mut offset = 0;
    while offset < clean.len() {
        if spans.peek().is_some_and(|span| span.start == offset) {
            let span = spans.next().unwrap();
            output.push_str(&clean[span.clone()]);
            offset = span.end;
            continue;
        }

        let bytes = clean.as_bytes();
        let tail = &bytes[offset..];
        let boundary = offset == 0 || !word_byte(bytes[offset - 1]);
        let mut len = reference_len(tail, boundary);
        if len == 0 {
            let c = clean[offset..].chars().next().unwrap();
            output.push(c);
            offset += c.len_utf8();
            continue;
        }
        while offset + len < bytes.len() {
            let next = reference_len(&bytes[offset + len..], !word_byte(bytes[offset + len - 1]));
            if next == 0 {
                break;
            }
            len += next;
        }
        if output.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
            if tail[0].is_ascii_punctuation() {
                output.pop();
            } else {
                output.push('\\');
            }
        }
        if let Some(delimiter) = delimiter {
            if output.ends_with('`') {
                output.push_str("<!-- -->");
            }
            output.push_str(delimiter);
            output.push_str(&clean[offset..offset + len]);
            output.push_str(delimiter);
            if bytes.get(offset + len) == Some(&b'`') {
                output.push_str("<!-- -->");
            }
        } else {
            output.push_str("<code>");
            for byte in &bytes[offset..offset + len] {
                write!(output, "&#{byte};").unwrap();
            }
            output.push_str("</code>");
        }
        offset += len;
    }
    output
}

fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn reference_len(tail: &[u8], boundary: bool) -> usize {
    match tail {
        [b'@', next, ..] if next.is_ascii_alphanumeric() => 1,
        [b'#', next, ..] if next.is_ascii_digit() => 1,
        [b'!', b'[', ..] => 1,
        [b':', b'/', b'/', ..] => 3,
        [b'G' | b'g', b'H' | b'h', b'-', digit, ..] if boundary && digit.is_ascii_digit() => {
            3 + tail[3..].iter().take_while(|b| b.is_ascii_digit()).count()
        }
        [first, ..] if boundary && first.is_ascii_hexdigit() => {
            let len = tail.iter().take_while(|b| b.is_ascii_hexdigit()).count();
            if (7..=40).contains(&len) && !tail.get(len).copied().is_some_and(word_byte) {
                len
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn or_default<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() {
        fallback
    } else {
        text
    }
}

fn mentions(logins: &[String]) -> String {
    logins
        .iter()
        .map(|login| format!("@{login}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn build_body(task: &Task, resolved: &Resolved) -> String {
    let ac = task
        .acceptance_criteria
        .iter()
        .map(|item| format!("- [ ] {}", neutralize(item)))
        .collect::<Vec<_>>()
        .join("\n");
    let priority = match task.priority {
        Some(Priority::Low) => "Low",
        Some(Priority::Medium) => "Medium",
        Some(Priority::High) => "High",
        None => EMPTY,
    };
    let mut lines = vec![
        "## Mô tả".into(),
        or_default(&neutralize(&task.description), EMPTY).into(),
        String::new(),
        "## Tiêu chí nghiệm thu".into(),
        or_default(&ac, EMPTY).into(),
        String::new(),
        "## Phân công".into(),
        format!(
            "- Phụ trách: {}",
            or_default(&mentions(&resolved.assignees), EMPTY)
        ),
        format!(
            "- Phối hợp: {}",
            or_default(&mentions(&resolved.collaborators), EMPTY)
        ),
        format!("- Ưu tiên: {priority}"),
        String::new(),
    ];
    if !task.epic.is_empty() || !task.dependencies.is_empty() {
        lines.push("## Thông tin thêm".into());
        if !task.epic.is_empty() {
            lines.push(format!("- Epic: {}", neutralize(&task.epic)));
        }
        if !task.dependencies.is_empty() {
            let dependencies = task
                .dependencies
                .iter()
                .map(|item| neutralize(item))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("- Phụ thuộc: {dependencies}"));
        }
        lines.push(String::new());
    }
    lines.extend([
        "## Nguồn công việc".into(),
        format!("- File: `{}`", task.source_file.replace('`', "'")),
        format!("- Task ID: `{}`", task.id),
        String::new(),
        marker(&task.source_file, &task.id),
        String::new(),
    ]);
    lines.join("\n")
}

fn reason(diagnostic: &Diagnostic) -> String {
    match &diagnostic.message {
        Some(message) => format!("{}: {message}", diagnostic.code),
        None => diagnostic.code.clone(),
    }
}

/// `resolved` theo cùng thứ tự với `tasks`. Thiếu snapshot đầy đủ sẽ chặn mọi task.
pub fn build_plan(
    repo: &str,
    source_file: &str,
    tasks: &[Task],
    resolved: &[Resolved],
    github_diagnostics: &[Diagnostic],
    snapshot: Option<IssueSnapshot<'_>>,
    max_tasks: usize,
) -> Result<Plan, PlanError> {
    if tasks.len() > max_tasks {
        return Err(PlanError::TooManyTasks {
            count: tasks.len(),
            limit: max_tasks,
        });
    }
    if tasks.len() != resolved.len() {
        return Err(PlanError::MissingResolution);
    }
    let mut ids = HashSet::new();
    if source_file.chars().any(line_break)
        || tasks.iter().any(|task| {
            task.source_file != source_file
                || task.id.is_empty()
                || !task.id.chars().all(valid_marker_id)
                || !ids.insert(task.id.to_ascii_uppercase())
        })
    {
        return Err(PlanError::InvalidTask);
    }
    let global = github_diagnostics
        .iter()
        .filter(|d| d.task_id.is_none())
        .map(|d| d.code.clone())
        .collect::<Vec<_>>();
    let issues = snapshot
        .as_ref()
        .filter(|snapshot| snapshot.repo.eq_ignore_ascii_case(repo))
        .map(|snapshot| snapshot.issues);
    let malformed = issues.is_some_and(|issues| {
        issues
            .iter()
            .any(|issue| !is_pull_request(issue) && issue.number == 0)
    });
    let hits = issues
        .filter(|_| !malformed && global.is_empty())
        .map(index_markers)
        .unwrap_or_default();
    let source = encoded_source(source_file);
    let mut items = Vec::with_capacity(tasks.len());
    for (task, resolved) in tasks.iter().zip(resolved) {
        let mut reasons = resolved
            .diagnostics
            .iter()
            .filter(|d| matches!(d.level, Level::Error))
            .map(reason)
            .collect::<Vec<_>>();
        if resolved
            .assignees
            .iter()
            .map(|login| login.to_ascii_lowercase())
            .collect::<HashSet<_>>()
            .len()
            > MAX_ASSIGNEES
        {
            reasons.push(format!(
                "TOO_MANY_ASSIGNEES: Mỗi issue có tối đa {MAX_ASSIGNEES} người phụ trách."
            ));
        }
        reasons.extend(
            github_diagnostics
                .iter()
                .filter(|d| d.task_id.as_deref() == Some(&task.id))
                .map(reason),
        );
        reasons.extend(global.iter().cloned());
        if global.is_empty() {
            if malformed {
                reasons.push("BAD_RESPONSE".into());
            } else if issues.is_none() {
                reasons.push("ISSUES_UNKNOWN".into());
            }
        }
        let mut issue_number = None;
        let action = if !reasons.is_empty() {
            Action::Block
        } else {
            match hits
                .get(&(source.as_str(), task.id.to_ascii_uppercase()))
                .map(Vec::as_slice)
            {
                Some([(number, true)]) => {
                    issue_number = Some(*number);
                    reasons.push("EXISTS: issue đã có (UPDATE thuộc M4)".into());
                    Action::Skip
                }
                Some([(number, false)]) => {
                    reasons.push(format!(
                        "FOREIGN_MARKER: marker nằm giữa body issue #{number}, không phải của bot"
                    ));
                    Action::Block
                }
                Some(matches) => {
                    let numbers: BTreeSet<_> = matches.iter().map(|(number, _)| *number).collect();
                    let numbers: Vec<_> = numbers.into_iter().collect();
                    reasons.push(format!(
                        "DUPLICATE_MARKER: marker trùng ở issue {numbers:?}"
                    ));
                    Action::Block
                }
                None => Action::Create,
            }
        };
        let (body, assignees, labels) = if action == Action::Block {
            (String::new(), Vec::new(), Vec::new())
        } else {
            (
                build_body(task, resolved),
                resolved.assignees.clone(),
                task.labels.clone(),
            )
        };
        items.push(PlanItem {
            action,
            assignees,
            body,
            issue_number,
            labels,
            reasons,
            task_id: task.id.clone(),
            title: neutralize(&task.title).trim_matches(python_space).into(),
        });
    }
    let mut plan = Plan {
        items,
        plan_sha256: String::new(),
        repo: repo.into(),
        schema_version: "plan-v1",
        source_file: source_file.into(),
    };
    let mut value = plan.sorted_value();
    value
        .as_object_mut()
        .expect("plan là object")
        .remove("plan_sha256");
    let compact = value.to_string();
    plan.plan_sha256 = format!("{:x}", Sha256::digest(compact.as_bytes()));
    Ok(plan)
}

impl Plan {
    pub fn items(&self) -> &[PlanItem] {
        &self.items
    }

    pub fn plan_sha256(&self) -> &str {
        &self.plan_sha256
    }

    fn sorted_value(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("plan chỉ chứa dữ liệu JSON");
        value.sort_all_objects();
        value
    }

    /// Nội dung dùng chung cho plan.json và PREVIEW.json.
    pub fn render_json(&self) -> String {
        let mut json =
            serde_json::to_string_pretty(&self.sorted_value()).expect("plan chỉ chứa dữ liệu JSON");
        json.push('\n');
        json
    }

    pub fn render_md(&self) -> String {
        let count = |action| {
            self.items
                .iter()
                .filter(|item| item.action == action)
                .count()
        };
        let mut output = format!(
            "Repository: {}\nSource: {}\nTasks: {} | CREATE: {} | UPDATE: {} | SKIP: {} | BLOCK: {}\n\n",
            self.repo, self.source_file, self.items.len(), count(Action::Create), count(Action::Update),
            count(Action::Skip), count(Action::Block),
        );
        for item in &self.items {
            writeln!(
                output,
                "{} {} | {}",
                item.action.as_str(),
                item.task_id,
                item.title
            )
            .unwrap();
            if item.action == Action::Create {
                writeln!(
                    output,
                    "  Assignees: {}\n  Labels: {}",
                    or_default(&item.assignees.join(", "), "-"),
                    or_default(&item.labels.join(", "), "-")
                )
                .unwrap();
            }
            if let Some(number) = item.issue_number {
                writeln!(output, "  Issue: #{number}").unwrap();
            }
            for reason in &item.reasons {
                writeln!(output, "  Lý do: {reason}").unwrap();
            }
            output.push('\n');
        }
        writeln!(
            output,
            "Plan SHA256: {}\nWrite actions: DISABLED until approval",
            self.plan_sha256
        )
        .unwrap();
        output
    }
}
