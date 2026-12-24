use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Write,
};

use crate::markdown::code_mask;
use caseless::Caseless;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanItem {
    pub action: Action,
    pub assignees: Vec<String>,
    pub body: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub issue_number: Option<u64>,
    pub labels: Vec<String>,
    pub reasons: Vec<String>,
    pub task_id: String,
    pub title: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    items: Vec<PlanItem>,
    plan_sha256: String,
    repo: String,
    schema_version: String,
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

/// Ký tự điều khiển, bidi hoặc zero-width: không được vào title/nhãn của plan.
pub(crate) fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

/// Dạng ID task hợp lệ: chữ cái ASCII, tùy chọn `-`, rồi chữ số thập phân; tối đa 64 byte.
pub(crate) fn valid_task_id(id: &str) -> bool {
    let tail = id.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let digits = tail.strip_prefix('-').unwrap_or(tail);
    id.len() <= 64 && tail != id && !digits.is_empty() && digits.chars().all(is_decimal_digit)
}

pub(crate) fn key(text: &str) -> String {
    text.nfd().default_case_fold().nfc().collect()
}

// Marker v1 lưu đường dẫn dưới dạng UTF-8 percent-encoded.
fn decoded_source(source: &str) -> Option<String> {
    let mut bytes = source.bytes();
    let mut decoded = Vec::with_capacity(source.len());
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

pub(crate) enum MarkerKind {
    Final,
    Embedded,
    Foreign,
}

pub(crate) fn index_markers(
    issues: &[IssueRef],
    source_file: &str,
) -> HashMap<String, Vec<(u64, MarkerKind)>> {
    let expected = key(source_file);
    let mut hits = HashMap::<_, Vec<_>>::new();
    for issue in issues {
        if is_pull_request(issue) {
            continue;
        }
        // NFC có thể ghép dấu > cuối marker với U+0338 thành ≯.
        let folded: String = issue
            .body
            .as_deref()
            .unwrap_or_default()
            .chars()
            .default_case_fold()
            .collect();
        let body = folded.trim_end_matches(python_space);
        if !body.contains(PREFIX) {
            continue;
        }
        let last = body
            .rsplit(line_break)
            .next()
            .unwrap_or_default()
            .trim_start_matches(python_space);
        for (offset, _) in body.match_indices(PREFIX) {
            if let Some((source, id, length)) = marker_parts(&body[offset + PREFIX.len()..]) {
                let kind = if !decoded_source(source).is_some_and(|path| key(&path) == expected) {
                    MarkerKind::Foreign
                } else if offset == body.len() - last.len() && length == last.len() {
                    MarkerKind::Final
                } else {
                    MarkerKind::Embedded
                };
                hits.entry(key(id)).or_default().push((issue.number, kind));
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
    let code = code_mask(text);
    // An unmatched opener could consume the first generated delimiter.
    let unmatched = text.match_indices('`').any(|(i, _)| !code[i]);
    let mut output = String::with_capacity(text.len());
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        if code[i] {
            output.push(c);
            continue;
        }
        let rest = chars.as_str();
        let next = rest.as_bytes().first();
        let (token, entity) = match c {
            '\x00'..='\x08'
            | '\x0b'..='\x1f'
            | '\u{7f}'..='\u{9f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                output.push(' ');
                continue;
            }
            '<' => {
                output.push_str("&lt;");
                continue;
            }
            '@' if next.is_some_and(u8::is_ascii_alphanumeric) => ("@", "&commat;"),
            '#' if next.is_some_and(u8::is_ascii_digit) => ("#", "&num;"),
            '!' if rest.starts_with('[') => ("!", "&excl;"),
            ':' if rest.starts_with("//") => {
                // Link destinations do not emit inline Code events. A scheme
                // already split by our delimiters must stay split on re-entry.
                if text[..i].ends_with('`') && rest.starts_with("//`") {
                    output.push(c);
                    continue;
                }
                chars.nth(1);
                ("://", "&colon;//")
            }
            _ => {
                output.push(c);
                continue;
            }
        };
        if output.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
            output.pop();
        }
        if unmatched || output.ends_with('`') || chars.as_str().starts_with('`') {
            output.push_str(entity);
        } else {
            output.push('`');
            output.push_str(token);
            output.push('`');
        }
    }
    output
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
    let wrong_repo = snapshot.as_ref().is_some_and(|s| key(s.repo) != key(repo));
    let issues = snapshot.as_ref().map(|snapshot| snapshot.issues);
    let malformed = issues.is_some_and(|issues| {
        issues
            .iter()
            .any(|issue| !is_pull_request(issue) && issue.number == 0)
    });
    let hits = issues
        .filter(|_| !malformed && global.is_empty())
        .map(|issues| index_markers(issues, source_file))
        .unwrap_or_default();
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
            } else if wrong_repo && hits.contains_key(&key(&task.id)) {
                reasons.push("FOREIGN_MARKER: marker thuộc repo khác".into());
            } else if issues.is_none() || wrong_repo {
                reasons.push("ISSUES_UNKNOWN".into());
            }
        }
        let mut issue_number = None;
        let action = if !reasons.is_empty() {
            Action::Block
        } else {
            match hits.get(&key(&task.id)).map(Vec::as_slice) {
                Some([(number, MarkerKind::Final)]) => {
                    issue_number = Some(*number);
                    reasons.push("EXISTS: issue đã có (UPDATE thuộc M4)".into());
                    Action::Skip
                }
                Some([(number, MarkerKind::Foreign)]) => {
                    reasons.push(format!(
                        "FOREIGN_MARKER: marker khác nguồn ở issue #{number}"
                    ));
                    Action::Block
                }
                Some([(number, MarkerKind::Embedded)]) => {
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
            title: neutralize(task.title.trim_matches(python_space))
                .trim_matches(python_space)
                .into(),
        });
    }
    let mut plan = Plan {
        items,
        plan_sha256: String::new(),
        repo: repo.into(),
        schema_version: "plan-v1".into(),
        source_file: source_file.into(),
    };
    plan.plan_sha256 = plan.digest();
    Ok(plan)
}

impl Plan {
    fn digest(&self) -> String {
        let mut value = self.sorted_value();
        value.as_object_mut().unwrap().remove("plan_sha256");
        format!("{:x}", Sha256::digest(value.to_string()))
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn has_conflict(&self, issues: &[IssueRef], items: &[PlanItem]) -> bool {
        let hits = index_markers(issues, &self.source_file);
        items
            .iter()
            .any(|i| i.action == Action::Create && hits.contains_key(&key(&i.task_id)))
    }

    pub fn load_approved(
        path: &std::path::Path,
        hash: &str,
        repo: &str,
    ) -> Result<Self, &'static str> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("[INVALID_HASH] Cần --approve-hash gồm 64 ký tự hex thường.");
        }
        if path.is_symlink() {
            return Err("[INVALID_PLAN] Từ chối symlink.");
        }
        let text = crate::read_workspace_text(std::path::Path::new("."), path, &["json"])
            .map_err(|_| "[INVALID_PLAN] Không đọc được plan trong workspace.")?;
        let plan: Self =
            serde_json::from_str(&text).map_err(|_| "[INVALID_PLAN] Sai cấu trúc plan.")?;
        if plan.digest() != hash || plan.plan_sha256 != hash {
            return Err("[HASH_MISMATCH] Hash không khớp, hãy chạy lại plan.");
        }
        if !plan.repo.eq_ignore_ascii_case(repo) {
            return Err("[REPO_MISMATCH] --repo khác repo trong plan.");
        }
        if plan.schema_version != "plan-v1"
            || !(1..=50).contains(&plan.items.len())
            || plan.source_file.is_empty()
            || plan.source_file.chars().any(line_break)
        {
            return Err("[INVALID_PLAN] Sai phiên bản, nguồn hoặc số task.");
        }
        let mut ids = HashSet::new();
        for i in &plan.items {
            if i.action == Action::Block {
                return Err("[PLAN_BLOCKED] Plan có BLOCK, từ chối toàn bộ.");
            }
            if !valid_task_id(&i.task_id) || !ids.insert(i.task_id.to_ascii_uppercase()) {
                return Err("[INVALID_PLAN] ID task sai hoặc trùng.");
            }
            if i.action == Action::Skip && i.issue_number.is_some_and(|n| n > 0) {
                continue;
            }
            if i.action != Action::Create
                || i.issue_number.is_some()
                || !i.reasons.is_empty()
                || i.title.trim().is_empty()
                || i.title.chars().count() > 256
                || i.title.chars().any(unsafe_char)
                || i.assignees.len() > MAX_ASSIGNEES
                || !i.assignees.iter().all(|a| crate::valid_login(a))
                || i.labels.iter().any(|l| {
                    l.trim().is_empty() || l.chars().count() > 50 || l.chars().any(unsafe_char)
                })
                || i.body.trim_end().lines().last().map(str::trim)
                    != Some(marker(&plan.source_file, &i.task_id).as_str())
                || i.body.matches("<!-- github-automation-bot:").count() != 1
            {
                return Err("[INVALID_PLAN] Hành động hoặc nội dung task không hợp lệ.");
            }
        }
        Ok(plan)
    }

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

#[cfg(test)]
mod tests {
    use super::neutralize;
    use pulldown_cmark::{Event, Parser, Tag};

    #[test]
    fn neutralization_preserves_code_and_is_idempotent() {
        for (input, expected) in [
            ("x x `plain` @foo)", "x x `plain` `@`foo)"),
            ("`plain`@foo", "`plain`&commat;foo"),
            ("``a ` @foo <x> #1``#2", "``a ` @foo <x> #1``&num;2"),
            (
                "`<x>\u{202e}\0 @foo https://x ![a]` @a",
                "`<x>\u{202e}\0 @foo https://x ![a]` `@`a",
            ),
            (
                "```md\n@foo #1 https://x <a>\n```\n#2",
                "```md\n@foo #1 https://x <a>\n```\n`#`2",
            ),
            ("~~~\n@foo\n~~~\n@bar", "~~~\n@foo\n~~~\n`@`bar"),
            ("x `unclosed @foo #1", "x `unclosed &commat;foo &num;1"),
            (r"\#19", "`#`19"),
            ("[link](https://x)", "[link](https`://`x)"),
            ("https://`x`", "https&colon;//`x`"),
            ("https://@foo", "https`://`&commat;foo"),
        ] {
            let actual = neutralize(input);
            assert_eq!(actual, expected);
            assert_eq!(neutralize(&actual), actual);
        }
    }

    #[test]
    fn issue_references_and_urls_do_not_form_links() {
        let result = neutralize("mục #1 và https://github.com/owner/repo/issues/1");
        assert_eq!(
            result,
            "mục `#`1 và https`://`github.com/owner/repo/issues/1"
        );
        assert_eq!(neutralize(&result), result);
        assert!(!Parser::new(&result).any(|e| matches!(e, Event::Start(Tag::Link { .. }))));
    }
}
