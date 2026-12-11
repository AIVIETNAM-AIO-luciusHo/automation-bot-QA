mod decimal;
mod scan;

use std::collections::{HashMap, HashSet};

use crate::{Diagnostic, Level, Priority, Task};

fn diagnostic(code: &str, level: Level, line: Option<usize>) -> Diagnostic {
    let message = match code {
        "COMMENTED_TASK" => "Dữ liệu task nằm trong comment HTML, đã bỏ qua.",
        "UNCLOSED_COMMENT" => "Comment HTML chưa đóng.",
        "UNCLOSED_FENCE" => "Code fence chưa đóng.",
        "WRONG_HEADING_LEVEL" => "Heading task phải ở cấp 2.",
        "MALFORMED_ID" | "TASK_HEADING_MISMATCH" => {
            "Heading task phải có dạng '## TASK-<số>: <tên>'."
        }
        "UNKNOWN_FIELD" => "Tên trường không nhận diện được, đã bỏ qua.",
        "UNKNOWN_PRIORITY" => "Mức ưu tiên không nhận diện được, đã bỏ qua.",
        "INVALID_TASK" => "ID, tiêu đề hoặc Epic vượt giới hạn độ dài.",
        "DUPLICATE_ID" => "ID task bị trùng.",
        "NO_TASKS" => "Không tìm thấy task nào trong tệp.",
        _ => unreachable!(),
    };
    Diagnostic {
        code: code.to_owned(),
        level,
        line,
        message: Some(message.to_owned()),
        task_id: None,
    }
}

fn heading(line: &str) -> Option<(usize, bool, &str)> {
    let depth = line.bytes().take_while(|&b| b == b'#').count();
    let content = &line[depth..];
    let text = content.trim();
    ((1..=6).contains(&depth) && !text.is_empty())
        .then(|| (depth, content.starts_with(char::is_whitespace), text))
}

fn taskish(head: &str) -> bool {
    let decorated = head.trim_start_matches(decimal::is_decimal_digit);
    let head = decorated.strip_prefix(['.', ')']).unwrap_or(head);
    let head = head.trim_start_matches(|c: char| c.is_whitespace() || "*_[]()".contains(c));
    let Some(prefix) = head.get(..4) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("TASK") {
        return false;
    }
    let suffix = head[4..].trim_start();
    suffix.starts_with(['-', '–', '—', '_', ':', '#'])
        || suffix
            .trim_start_matches(|c: char| c.is_whitespace() || "-–—_.#:~".contains(c))
            .starts_with(decimal::is_decimal_digit)
}

fn misspelled(head: &str) -> bool {
    if !head
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("TASKS-"))
    {
        return false;
    }
    let suffix = &head[6..];
    let rest = suffix.trim_start_matches(decimal::is_decimal_digit);
    rest.len() < suffix.len() && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

// shortcut: hỗ trợ dấu tiếng Việt cho các alias hiện có. Casefold và NFD
// tổng quát cần dependency Unicode khi môi trường có crate tương ứng.
fn fold(text: &str) -> String {
    let normalized: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| {
            if matches!(
                c,
                '\u{300}'
                    | '\u{301}'
                    | '\u{302}'
                    | '\u{303}'
                    | '\u{306}'
                    | '\u{309}'
                    | '\u{31b}'
                    | '\u{323}'
            ) {
                return None;
            }
            Some(match c {
                'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ'
                | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' => 'a',
                'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => {
                    'e'
                }
                'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
                'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ'
                | 'ớ' | 'ở' | 'ỡ' | 'ợ' => 'o',
                'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => {
                    'u'
                }
                'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
                'đ' => 'd',
                _ => c,
            })
        })
        .collect();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn field(name: &str) -> Option<&'static str> {
    Some(match fold(name).as_str() {
        "ma" | "id" | "task id" | "stt" => "id",
        "cong viec" | "nhiem vu" | "chuc nang" | "task" | "ten task" | "title" => "title",
        "phu trach" | "nguoi phu trach" | "owner" | "assignee" => "assignees",
        "phoi hop" | "reviewer" | "ho tro" => "collaborators",
        "mo ta" | "noi dung" | "noi dung thuc hien" | "description" => "description",
        "tieu chi nghiem thu"
        | "dau ra"
        | "deliverables"
        | "deliverable"
        | "acceptance criteria" => "acceptance",
        "labels" | "nhan" | "module" => "labels",
        "uu tien" | "priority" => "priority",
        "github" => "github",
        "epic" => "epic",
        "phu thuoc" | "depends on" | "dependencies" => "depends",
        "trang thai" | "status" => "status",
        _ => return None,
    })
}

fn bullet(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(['-', '*'])?;
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim_start())
}

fn comment_task_data(line: &str) -> bool {
    let line = line.trim();
    if heading(line).is_some_and(|(_, _, head)| taskish(head) || misspelled(head)) {
        return true;
    }
    let mut columns = line.split('|').filter_map(field);
    if line.contains('|')
        && columns.clone().any(|key| key == "id")
        && columns.any(|key| key == "title")
    {
        return true;
    }
    bullet(line)
        .unwrap_or(line)
        .split_once(':')
        .is_some_and(|(name, _)| field(name).is_some())
}

fn replace_breaks(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest
            .get(..3)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("<br"))
        {
            let tail = rest[3..].trim_start();
            if let Some(after) = tail.strip_prefix('>').or_else(|| tail.strip_prefix("/>")) {
                result.push('\n');
                rest = after;
                continue;
            }
        }
        result.push('<');
        rest = &rest[1..];
    }
    result.push_str(rest);
    result
}

fn list(text: &str) -> Vec<String> {
    let text = replace_breaks(text);
    let mut seen = HashSet::new();
    text.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty() && seen.insert(*part))
        .map(str::to_owned)
        .collect()
}

#[derive(Default)]
enum Mode {
    #[default]
    Metadata,
    Description,
    Acceptance,
    Other,
}

struct Section {
    id: String,
    title: String,
    line: usize,
    fields: HashMap<&'static str, String>,
    description: Vec<String>,
    acceptance: Vec<String>,
    mode: Mode,
}

impl Section {
    fn finish(self, source_file: &str, diagnostics: &mut Vec<Diagnostic>) -> Option<Task> {
        let get = |key| self.fields.get(key).map_or("", String::as_str);
        let priority = match fold(get("priority")).as_str() {
            "high" | "cao" | "p0" => Some(Priority::High),
            "medium" | "trung binh" | "p1" => Some(Priority::Medium),
            "low" | "thap" | "p2" => Some(Priority::Low),
            "" if get("priority").trim().is_empty() => None,
            _ => {
                diagnostics.push(diagnostic(
                    "UNKNOWN_PRIORITY",
                    Level::Warning,
                    Some(self.line),
                ));
                None
            }
        };
        let epic = get("epic").split_whitespace().collect::<Vec<_>>().join(" ");
        if self.id.chars().count() > 64
            || self.title.chars().count() > 256
            || epic.chars().count() > 100
        {
            diagnostics.push(diagnostic("INVALID_TASK", Level::Error, Some(self.line)));
            return None;
        }
        Some(Task {
            acceptance_criteria: self.acceptance,
            assignees: list(get("assignees")),
            collaborators: list(get("collaborators")),
            dependencies: list(get("depends"))
                .into_iter()
                .filter(|d| !matches!(d.as_str(), "-" | "–" | "—"))
                .collect(),
            description: replace_breaks(&self.description.join("\n"))
                .trim()
                .to_owned(),
            epic,
            github: list(get("github"))
                .into_iter()
                .map(|login| match login.strip_prefix('@') {
                    Some(name) => name.to_owned(),
                    None => login,
                })
                .collect(),
            source_reference: self.id.clone(),
            id: self.id,
            labels: list(get("labels")),
            priority,
            source_file: source_file.to_owned(),
            title: self.title,
        })
    }
}

fn collect_section(
    section: Option<Section>,
    source_file: &str,
    tasks: &mut Vec<Task>,
    diagnostics: &mut Vec<Diagnostic>,
    seen: &mut HashSet<String>,
) {
    if let Some(section) = section {
        let line = section.line;
        if let Some(task) = section.finish(source_file, diagnostics) {
            if seen.insert(task.id.clone()) {
                tasks.push(task);
            } else {
                diagnostics.push(diagnostic("DUPLICATE_ID", Level::Error, Some(line)));
            }
        }
    }
}

/// Parse các task dạng heading, theo thứ tự xuất hiện và đánh số dòng từ 1.
pub fn parse_markdown(text: &str, source_file: &str) -> (Vec<Task>, Vec<Diagnostic>) {
    let (lines, mut diagnostics) = scan::scan(text);
    let mut tasks = Vec::new();
    let mut seen = HashSet::new();
    let mut current = None;
    for line in lines {
        let syntax = line.syntax.trim_start_matches(' ');
        let offset = line.syntax.len() - syntax.len();
        let number = Some(line.number);
        let head = heading(syntax);
        if let Some((depth, spaced, name)) = head {
            if depth == 2 {
                collect_section(
                    current.take(),
                    source_file,
                    &mut tasks,
                    &mut diagnostics,
                    &mut seen,
                );
                if taskish(name) {
                    let valid = syntax.split_once(':').filter(|(prefix, _)| {
                        prefix[2..]
                            .trim()
                            .strip_prefix("TASK-")
                            .is_some_and(|digits| {
                                !digits.is_empty() && digits.chars().all(decimal::is_decimal_digit)
                            })
                    });
                    if let Some((prefix, _)) = valid.filter(|_| spaced) {
                        let title = line.text[offset + prefix.len() + 1..].trim();
                        if !title.is_empty() {
                            current = Some(Section {
                                id: prefix[2..].trim().to_owned(),
                                title: title.to_owned(),
                                line: line.number,
                                fields: HashMap::new(),
                                description: Vec::new(),
                                acceptance: Vec::new(),
                                mode: Mode::Metadata,
                            });
                            continue;
                        }
                    }
                    diagnostics.push(diagnostic("MALFORMED_ID", Level::Error, number));
                } else if spaced && misspelled(name) {
                    diagnostics.push(diagnostic("TASK_HEADING_MISMATCH", Level::Warning, number));
                }
                continue;
            }
            if taskish(name) {
                diagnostics.push(diagnostic("WRONG_HEADING_LEVEL", Level::Error, number));
            }
        }
        let Some(section) = &mut current else {
            continue;
        };
        if let Some((3, true, name)) = head {
            section.mode = match fold(name).as_str() {
                "mo ta" | "description" => Mode::Description,
                "tieu chi nghiem thu" | "acceptance criteria" => Mode::Acceptance,
                _ => Mode::Other,
            };
            continue;
        }
        let body = syntax.trim_start();
        let offset = line.syntax.len() - body.len();
        let body = body.trim_end();
        match section.mode {
            Mode::Metadata => {
                if let Some(item) = bullet(body) {
                    let Some((name, value)) = item.split_once(':') else {
                        continue;
                    };
                    match field(name) {
                        Some(
                            key @ ("assignees" | "collaborators" | "labels" | "github" | "priority"
                            | "epic" | "depends"),
                        ) => {
                            let start = offset + body.len() - value.len();
                            section
                                .fields
                                .insert(key, line.text[start..].trim().to_owned());
                        }
                        Some(_) => (),
                        None => {
                            diagnostics.push(diagnostic("UNKNOWN_FIELD", Level::Warning, number))
                        }
                    }
                }
            }
            Mode::Description => section.description.push(line.text),
            Mode::Acceptance => {
                if let Some(item) = bullet(body).filter(|item| !item.is_empty()) {
                    let start = offset + body.len() - item.len();
                    let check = ["[ ]", "[x]", "[X]"].iter().find(|mark| {
                        item.strip_prefix(**mark)
                            .is_some_and(|rest| !rest.trim().is_empty())
                    });
                    let text = line.text[start + check.map_or(0, |mark| mark.len())..].trim();
                    if !text.is_empty() {
                        section.acceptance.push(text.to_owned());
                    }
                }
            }
            Mode::Other => (),
        }
    }
    collect_section(
        current,
        source_file,
        &mut tasks,
        &mut diagnostics,
        &mut seen,
    );
    if tasks.is_empty() {
        diagnostics.push(diagnostic("NO_TASKS", Level::Error, None));
    }
    diagnostics.sort_by_key(|d| d.line);
    (tasks, diagnostics)
}
