//! Báo cáo đồng bộ CHỈ ĐỌC (M4a): so task hiện tại với issue đã tạo, không ghi gì.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::planning::{
    build_plan, index_markers, key, IssueRef, IssueSnapshot, MarkerKind, PlanError, PlanItem,
};
use crate::{Resolved, Task};

/// Issue đọc từ GitHub (không phải PR) với các trường dùng để so sánh.
#[derive(Debug, Clone)]
pub struct IssueDetail {
    pub number: u64,
    pub state: String,
    pub title: String,
    pub body: String,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SyncStatus {
    Unchanged,
    Drift,
    Conflict,
    /// Issue có marker của nguồn này nhưng task không còn trong file.
    Orphan,
    /// Task chưa có issue (dùng `issues plan` rồi `apply`).
    Missing,
}

#[derive(Debug, Serialize)]
pub struct SyncItem {
    pub differences: Vec<String>,
    pub issue_number: Option<u64>,
    pub issue_state: Option<String>,
    pub notes: Vec<String>,
    pub status: SyncStatus,
    pub task_id: String,
}

#[derive(Debug, Serialize)]
pub struct SyncReport {
    items: Vec<SyncItem>,
    repo: String,
    schema_version: String,
    source_file: String,
}

impl SyncReport {
    pub fn items(&self) -> &[SyncItem] {
        &self.items
    }

    pub fn count(&self, status: SyncStatus) -> usize {
        self.items.iter().filter(|i| i.status == status).count()
    }

    /// Sạch khi mọi task UNCHANGED và không có ORPHAN.
    pub fn is_clean(&self) -> bool {
        self.items.iter().all(|i| i.status == SyncStatus::Unchanged)
    }

    pub fn render_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("báo cáo luôn serialize được");
        text.push('\n');
        text
    }

    pub fn render_md(&self) -> String {
        let n = |s| self.count(s);
        let mut out = format!(
            "Repository: {}\nSource: {}\nTasks: {} | UNCHANGED: {} | DRIFT: {} | CONFLICT: {} | MISSING: {} | ORPHAN: {}\n\n",
            self.repo,
            self.source_file,
            self.items.iter().filter(|i| i.status != SyncStatus::Orphan).count(),
            n(SyncStatus::Unchanged),
            n(SyncStatus::Drift),
            n(SyncStatus::Conflict),
            n(SyncStatus::Missing),
            n(SyncStatus::Orphan),
        );
        for item in &self.items {
            let status = format!("{:?}", item.status).to_uppercase();
            let issue = item
                .issue_number
                .map(|n| format!(" | issue #{n}"))
                .unwrap_or_default();
            out.push_str(&format!("{status} {}{issue}\n", item.task_id));
            for line in item.differences.iter().chain(&item.notes) {
                out.push_str(&format!("  {line}\n"));
            }
            out.push('\n');
        }
        out.push_str("Read-only: không có thao tác ghi GitHub nào được thực hiện.\n");
        out
    }
}

/// Thoát ký tự điều khiển, bidi và zero-width để chuỗi từ GitHub/Markdown không vào báo cáo nguyên văn.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            out.push_str(&format!("\\u{{{:04x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

fn lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Tách body (đã bỏ marker dòng cuối) thành phần mở đầu và các mục `## Tiêu đề`.
fn sections(body: &str) -> (String, Vec<(String, String)>) {
    let body = lines(body);
    let trimmed = body.trim_end();
    let without_marker = trimmed.rsplit_once('\n').map_or("", |(head, _)| head);
    let mut preamble = String::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for line in without_marker.split('\n') {
        if let Some(title) = line.strip_prefix("## ") {
            out.push((title.trim().to_owned(), String::new()));
        } else if let Some((_, text)) = out.last_mut() {
            text.push_str(line);
            text.push('\n');
        } else {
            preamble.push_str(line);
            preamble.push('\n');
        }
    }
    for (_, text) in &mut out {
        *text = text.trim().to_owned();
    }
    (preamble.trim().to_owned(), out)
}

fn set_diff(
    expected: &[String],
    actual: &[String],
    fold: impl Fn(&str) -> String,
) -> Option<String> {
    let want: HashMap<String, &String> = expected.iter().map(|x| (fold(x), x)).collect();
    let got: HashMap<String, &String> = actual.iter().map(|x| (fold(x), x)).collect();
    let missing: BTreeSet<&String> = want
        .iter()
        .filter(|(k, _)| !got.contains_key(*k))
        .map(|(_, v)| *v)
        .collect();
    let extra: BTreeSet<&String> = got
        .iter()
        .filter(|(k, _)| !want.contains_key(*k))
        .map(|(_, v)| *v)
        .collect();
    let (missing, extra): (Vec<_>, Vec<_>) =
        (missing.into_iter().collect(), extra.into_iter().collect());
    (!missing.is_empty() || !extra.is_empty()).then(|| format!("thiếu {missing:?} thừa {extra:?}"))
}

fn compare(expected: &PlanItem, issue: &IssueDetail) -> (Vec<String>, Vec<String>) {
    let mut differences = Vec::new();
    let mut notes = Vec::new();
    if expected.title.trim() != issue.title.trim() {
        differences.push("title".to_owned());
    }
    if let Some(d) = set_diff(&expected.assignees, &issue.assignees, |s| {
        s.to_ascii_lowercase()
    }) {
        differences.push(format!("assignees: {d}"));
    }
    if let Some(d) = set_diff(&expected.labels, &issue.labels, key) {
        differences.push(format!("labels: {d}"));
    }
    let (_, want) = sections(&expected.body); // body bot luôn mở đầu bằng "## Mô tả"
    let (got_pre, got) = sections(&issue.body);
    let mut seen = HashSet::new();
    for (title, _) in &want {
        if !seen.insert(title.as_str()) {
            continue;
        }
        let expected_texts: Vec<_> = want.iter().filter(|(t, _)| t == title).collect();
        let actual_texts: Vec<_> = got.iter().filter(|(t, _)| t == title).collect();
        for (n, (_, text)) in expected_texts.iter().enumerate() {
            match actual_texts.get(n) {
                Some((_, actual)) if actual == text => {}
                Some(_) => differences.push(format!("body: vùng '{title}' khác")),
                None => differences.push(format!("body: thiếu vùng '{title}'")),
            }
        }
        if actual_texts.len() > expected_texts.len() {
            differences.push(format!(
                "body: mục trùng tên '{title}' ({} lần, mong đợi {})",
                actual_texts.len(),
                expected_texts.len()
            ));
        }
    }
    for (title, _) in &got {
        if !seen.contains(title.as_str()) {
            notes.push(format!(
                "Vùng ngoài bot (giữ nguyên, không so sánh): '{title}'"
            ));
        }
    }
    if !got_pre.is_empty() {
        notes.push("Nội dung ngoài bot ở đầu body (giữ nguyên, không so sánh).".to_owned());
    }
    if issue.state == "closed" {
        notes.push("Issue đã đóng (bot không mở lại).".to_owned());
    }
    (differences, notes)
}

/// So task với issue đã đọc. `issues` là toàn bộ issue (mở và đóng), không gồm PR.
/// Không đoán: marker sai, trùng, khác nguồn, hoặc task không phân giải được là CONFLICT.
pub fn build_sync_report(
    repo: &str,
    source_file: &str,
    tasks: &[Task],
    resolved: &[Resolved],
    issues: &[IssueDetail],
) -> Result<SyncReport, PlanError> {
    let expected = build_plan(
        repo,
        source_file,
        tasks,
        resolved,
        &[],
        Some(IssueSnapshot { repo, issues: &[] }),
        tasks.len(),
    )?;
    let refs: Vec<IssueRef> = issues
        .iter()
        .map(|i| IssueRef {
            number: i.number,
            body: Some(i.body.clone()),
            pull_request: Value::Null,
        })
        .collect();
    let by_number: HashMap<u64, &IssueDetail> = issues.iter().map(|i| (i.number, i)).collect();
    let hits = index_markers(&refs, source_file);
    let mut items = Vec::new();
    let mut known = HashSet::new();
    for (task, item) in tasks.iter().zip(expected.items()) {
        let k = key(&task.id);
        known.insert(k.clone());
        let mut out = SyncItem {
            differences: Vec::new(),
            issue_number: None,
            issue_state: None,
            notes: Vec::new(),
            status: SyncStatus::Conflict,
            task_id: task.id.clone(),
        };
        match hits.get(&k).map(Vec::as_slice) {
            _ if item.action == crate::planning::Action::Block => {
                out.notes.extend(item.reasons.iter().cloned());
                out.notes
                    .push("Task không phân giải được nên không thể so sánh.".to_owned());
            }
            None => out.status = SyncStatus::Missing,
            Some([(number, MarkerKind::Final)]) => {
                // `number` luôn có trong `by_number`: refs sinh từ cùng danh sách.
                let issue = by_number[number];
                let (differences, notes) = compare(item, issue);
                out.status = if differences.is_empty() {
                    SyncStatus::Unchanged
                } else {
                    SyncStatus::Drift
                };
                out.issue_number = Some(*number);
                out.issue_state = Some(issue.state.clone());
                out.differences = differences;
                out.notes = notes;
            }
            Some([(number, MarkerKind::Foreign)]) => {
                out.issue_number = Some(*number);
                out.notes.push(format!(
                    "FOREIGN_MARKER: marker khác nguồn ở issue #{number}"
                ));
            }
            Some([(number, MarkerKind::Embedded)]) => {
                out.issue_number = Some(*number);
                out.notes.push(format!(
                    "FOREIGN_MARKER: marker nằm giữa body issue #{number}, không phải của bot"
                ));
            }
            Some(many) => {
                let numbers: BTreeSet<u64> = many.iter().map(|(n, _)| *n).collect();
                out.notes.push(format!(
                    "DUPLICATE_MARKER: marker trùng ở issue {:?}",
                    numbers.into_iter().collect::<Vec<_>>()
                ));
            }
        }
        items.push(out);
    }
    let mut orphans: Vec<_> = hits
        .iter()
        .filter(|(k, _)| !known.contains(*k))
        .filter_map(|(k, v)| {
            let finals: BTreeSet<u64> = v
                .iter()
                .filter(|(_, kind)| matches!(kind, MarkerKind::Final))
                .map(|(n, _)| *n)
                .collect();
            (!finals.is_empty()).then(|| (k.clone(), finals))
        })
        .collect();
    orphans.sort();
    for (k, numbers) in orphans {
        let first = *numbers.iter().next().expect("không rỗng");
        let state = by_number[&first].state.clone();
        items.push(SyncItem {
            differences: Vec::new(),
            issue_number: Some(first),
            issue_state: Some(state),
            notes: vec![format!(
                "Task không còn trong file nguồn; issue {:?} giữ nguyên (bot không đóng/xóa).",
                numbers.into_iter().collect::<Vec<_>>()
            )],
            status: SyncStatus::Orphan,
            task_id: k.to_uppercase(),
        });
    }
    for item in &mut items {
        for line in item.differences.iter_mut().chain(&mut item.notes) {
            *line = clean(line);
        }
    }
    Ok(SyncReport {
        items,
        repo: repo.to_owned(),
        schema_version: "sync-v1".to_owned(),
        source_file: source_file.to_owned(),
    })
}
