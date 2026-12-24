//! Báo cáo đồng bộ CHỈ ĐỌC (M4a): so task hiện tại với issue đã tạo, không ghi gì.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::planning::{
    build_plan, index_markers, key, unsafe_char, valid_task_id, IssueRef, IssueSnapshot,
    MarkerKind, PlanError, PlanItem,
};
use crate::{valid_login, Resolved, Task};

/// Giới hạn assignee của một issue trên GitHub.
const MAX_ASSIGNEES: usize = 10;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(skip)]
    ops: Option<Ops>,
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

/// (thiếu, thừa) của `actual` so với `expected`, theo khóa `fold`, sắp xếp ổn định.
fn set_split(
    expected: &[String],
    actual: &[String],
    fold: impl Fn(&str) -> String,
) -> (Vec<String>, Vec<String>) {
    let want: HashMap<String, &String> = expected.iter().map(|x| (fold(x), x)).collect();
    let got: HashMap<String, &String> = actual.iter().map(|x| (fold(x), x)).collect();
    let pick = |from: &HashMap<String, &String>, other: &HashMap<String, &String>| {
        from.iter()
            .filter(|(k, _)| !other.contains_key(*k))
            .map(|(_, v)| (*v).clone())
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect::<Vec<_>>()
    };
    (pick(&want, &got), pick(&got, &want))
}

fn compare(expected: &PlanItem, issue: &IssueDetail) -> (Vec<String>, Vec<String>, Ops) {
    let mut differences = Vec::new();
    let mut notes = Vec::new();
    let mut manual = Vec::new();
    let mut ops = Ops {
        before: MetaState::from(issue),
        ..Ops::default()
    };
    if expected.title.trim() != issue.title.trim() {
        differences.push("title".to_owned());
        ops.set_title = Some(expected.title.trim().to_owned());
    }
    let (missing, extra) = set_split(&expected.assignees, &issue.assignees, |s| {
        s.to_ascii_lowercase()
    });
    if !missing.is_empty() || !extra.is_empty() {
        differences.push(format!("assignees: thiếu {missing:?} thừa {extra:?}"));
        if !extra.is_empty() {
            manual.push(format!(
                "assignees thừa {extra:?} (người dùng thêm, giữ nguyên)"
            ));
        }
        ops.add_assignees = missing;
    }
    let (missing, extra) = set_split(&expected.labels, &issue.labels, key);
    if !missing.is_empty() || !extra.is_empty() {
        differences.push(format!("labels: thiếu {missing:?} thừa {extra:?}"));
        if !extra.is_empty() {
            manual.push(format!(
                "labels thừa {extra:?} (người dùng thêm, giữ nguyên)"
            ));
        }
        ops.add_labels = missing;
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
    // Body chưa có trạng thái cũ để phân biệt sửa tay với task đổi: chỉ báo, cần xử lý tay.
    manual.extend(
        differences
            .iter()
            .filter(|d| d.starts_with("body:"))
            .cloned(),
    );
    ops.manual = manual;
    (differences, notes, ops)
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
            ops: None,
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
                let (differences, notes, ops) = compare(item, issue);
                out.status = if differences.is_empty() {
                    SyncStatus::Unchanged
                } else {
                    SyncStatus::Drift
                };
                out.issue_number = Some(*number);
                out.issue_state = Some(issue.state.clone());
                out.differences = differences;
                out.notes = notes;
                out.ops = Some(ops);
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
            ops: None,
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

// ---------------------------------------------------------------------------------------------
// M4b: kế hoạch cập nhật METADATA (title, assignees, labels). Không bao giờ sửa body.
// ---------------------------------------------------------------------------------------------

/// Trạng thái metadata của issue tại thời điểm lập plan (hoặc đọc lại trước khi ghi).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetaState {
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub state: String,
    pub title: String,
}

impl From<&IssueDetail> for MetaState {
    fn from(issue: &IssueDetail) -> Self {
        Self {
            assignees: issue.assignees.clone(),
            labels: issue.labels.clone(),
            state: issue.state.clone(),
            title: issue.title.clone(),
        }
    }
}

impl MetaState {
    /// Trường đầu tiên khác nhau, so theo cách `sync` so sánh: title bỏ khoảng trắng hai đầu,
    /// login không phân biệt hoa/thường, nhãn theo casefold Unicode, tập không thứ tự.
    pub fn differs(&self, other: &Self) -> Option<&'static str> {
        let set =
            |v: &[String], f: fn(&str) -> String| v.iter().map(|x| f(x)).collect::<HashSet<_>>();
        let login: fn(&str) -> String = |s| s.to_ascii_lowercase();
        if self.title.trim() != other.title.trim() {
            Some("title")
        } else if set(&self.assignees, login) != set(&other.assignees, login) {
            Some("assignees")
        } else if set(&self.labels, key) != set(&other.labels, key) {
            Some("labels")
        } else if self.state != other.state {
            Some("state")
        } else {
            None
        }
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.differs(other).is_none()
    }
}

#[derive(Debug, Default)]
struct Ops {
    before: MetaState,
    set_title: Option<String>,
    add_assignees: Vec<String>,
    add_labels: Vec<String>,
    manual: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncPlanItem {
    pub add_assignees: Vec<String>,
    pub add_labels: Vec<String>,
    pub before: Option<MetaState>,
    pub issue_number: Option<u64>,
    /// Việc cần xử lý tay (body khác, assignee/nhãn thừa): bot không ghi.
    pub manual: Vec<String>,
    pub reasons: Vec<String>,
    pub set_title: Option<String>,
    pub status: SyncStatus,
    pub task_id: String,
}

impl SyncPlanItem {
    pub fn has_writes(&self) -> bool {
        self.set_title.is_some() || !self.add_assignees.is_empty() || !self.add_labels.is_empty()
    }

    /// Trạng thái sau khi áp dụng: chỉ THÊM assignee/nhãn thiếu và đổi title; giữ phần người dùng thêm.
    pub fn after(&self) -> Option<MetaState> {
        let before = self.before.as_ref()?;
        let union = |old: &[String], add: &[String], f: fn(&str) -> String| {
            let mut out = old.to_vec();
            let have: HashSet<String> = old.iter().map(|x| f(x)).collect();
            out.extend(add.iter().filter(|x| !have.contains(&f(x))).cloned());
            out
        };
        Some(MetaState {
            assignees: union(&before.assignees, &self.add_assignees, |s| {
                s.to_ascii_lowercase()
            }),
            labels: union(&before.labels, &self.add_labels, key),
            state: before.state.clone(),
            title: self
                .set_title
                .clone()
                .unwrap_or_else(|| before.title.clone()),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncPlan {
    items: Vec<SyncPlanItem>,
    repo: String,
    schema_version: String,
    source_file: String,
    sync_sha256: String,
}

impl SyncReport {
    /// Plan ghi metadata. Mọi trạng thái đều có mặt để người duyệt thấy; CONFLICT/ORPHAN làm
    /// `load_approved` từ chối cả plan.
    pub fn to_plan(&self) -> SyncPlan {
        let items = self
            .items
            .iter()
            .map(|item| {
                let blocked = matches!(item.status, SyncStatus::Conflict | SyncStatus::Orphan);
                let ops = item
                    .ops
                    .as_ref()
                    .filter(|_| item.status == SyncStatus::Drift);
                SyncPlanItem {
                    add_assignees: ops.map(|o| o.add_assignees.clone()).unwrap_or_default(),
                    add_labels: ops.map(|o| o.add_labels.clone()).unwrap_or_default(),
                    before: ops.map(|o| o.before.clone()),
                    issue_number: item.issue_number,
                    manual: ops
                        .map(|o| o.manual.iter().map(|m| clean(m)).collect())
                        .unwrap_or_default(),
                    reasons: if blocked {
                        item.notes.iter().map(|n| clean(n)).collect()
                    } else {
                        Vec::new()
                    },
                    set_title: ops.and_then(|o| o.set_title.clone()),
                    status: item.status,
                    task_id: item.task_id.clone(),
                }
            })
            .collect();
        let mut plan = SyncPlan {
            items,
            repo: self.repo.clone(),
            schema_version: "sync-plan-v1".to_owned(),
            source_file: self.source_file.clone(),
            sync_sha256: String::new(),
        };
        plan.sync_sha256 = plan.digest();
        plan
    }
}

impl SyncPlan {
    fn sorted_value(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("plan chỉ chứa dữ liệu JSON");
        value.sort_all_objects();
        value
    }

    /// Cùng cách tính với `plan-v1`: JSON khóa sắp xếp, gọn, bỏ trường hash, SHA-256 hex thường.
    fn digest(&self) -> String {
        let mut value = self.sorted_value();
        value.as_object_mut().unwrap().remove("sync_sha256");
        format!("{:x}", Sha256::digest(value.to_string()))
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn items(&self) -> &[SyncPlanItem] {
        &self.items
    }

    pub fn sync_sha256(&self) -> &str {
        &self.sync_sha256
    }

    pub fn render_json(&self) -> String {
        let mut json =
            serde_json::to_string_pretty(&self.sorted_value()).expect("plan chỉ chứa dữ liệu JSON");
        json.push('\n');
        json
    }

    /// Đọc plan trong workspace, tính lại hash và từ chối mọi thứ không chắc chắn.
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
        if plan.digest() != hash || plan.sync_sha256 != hash {
            return Err("[HASH_MISMATCH] Hash không khớp, hãy chạy lại sync.");
        }
        if !plan.repo.eq_ignore_ascii_case(repo) {
            return Err("[REPO_MISMATCH] --repo khác repo trong plan.");
        }
        if plan.schema_version != "sync-plan-v1"
            || !(1..=50).contains(&plan.items.len())
            || plan.source_file.is_empty()
            || plan.source_file.chars().any(|c| c.is_control())
        {
            return Err("[INVALID_PLAN] Sai phiên bản, nguồn hoặc số task.");
        }
        let mut ids = HashSet::new();
        let mut numbers = HashSet::new();
        for item in &plan.items {
            if matches!(item.status, SyncStatus::Conflict | SyncStatus::Orphan) {
                return Err("[PLAN_BLOCKED] Plan có CONFLICT hoặc ORPHAN, từ chối toàn bộ.");
            }
            if !valid_task_id(&item.task_id) || !ids.insert(item.task_id.to_ascii_uppercase()) {
                return Err("[INVALID_PLAN] ID task sai hoặc trùng.");
            }
            if !item.valid() || item.issue_number.is_some_and(|n| !numbers.insert(n)) {
                return Err("[INVALID_PLAN] Mục metadata không hợp lệ hoặc trùng số issue.");
            }
        }
        Ok(plan)
    }
}

impl SyncPlanItem {
    fn valid(&self) -> bool {
        let label_ok = |l: &String| {
            !l.trim().is_empty() && l.chars().count() <= 50 && !l.chars().any(unsafe_char)
        };
        match self.status {
            SyncStatus::Drift => {
                let (Some(number), Some(before)) = (self.issue_number, &self.before) else {
                    return false;
                };
                number > 0
                    && self.set_title.iter().all(|t| {
                        !t.trim().is_empty()
                            && t.chars().count() <= 256
                            && !t.chars().any(unsafe_char)
                    })
                    && self.add_assignees.iter().all(|a| valid_login(a))
                    && self.add_labels.iter().all(label_ok)
                    && self
                        .after()
                        .is_some_and(|a| a.assignees.len() <= MAX_ASSIGNEES)
                    && !before.title.is_empty()
                    && matches!(before.state.as_str(), "open" | "closed")
            }
            SyncStatus::Unchanged | SyncStatus::Missing => {
                !self.has_writes() && self.before.is_none()
            }
            SyncStatus::Conflict | SyncStatus::Orphan => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, number: u64) -> SyncPlanItem {
        SyncPlanItem {
            add_assignees: vec![],
            add_labels: vec!["backend".into()],
            before: Some(MetaState {
                state: "open".into(),
                title: "Cũ".into(),
                ..MetaState::default()
            }),
            issue_number: Some(number),
            manual: vec![],
            reasons: vec![],
            set_title: None,
            status: SyncStatus::Drift,
            task_id: id.into(),
        }
    }

    fn load(numbers: [u64; 2]) -> Result<SyncPlan, &'static str> {
        let mut plan = SyncPlan {
            items: vec![item("TASK-1", numbers[0]), item("TASK-2", numbers[1])],
            repo: "owner/repo".into(),
            schema_version: "sync-plan-v1".into(),
            source_file: "tasks.md".into(),
            sync_sha256: String::new(),
        };
        plan.sync_sha256 = plan.digest();
        let file = std::path::PathBuf::from(format!(
            "m4b-dup-{}-{}-{}.json",
            std::process::id(),
            numbers[0],
            numbers[1]
        ));
        std::fs::write(&file, plan.render_json()).unwrap();
        let result = SyncPlan::load_approved(&file, &plan.sync_sha256, "owner/repo");
        std::fs::remove_file(file).unwrap();
        result
    }

    #[test]
    fn duplicate_issue_numbers_are_rejected_even_with_a_valid_hash() {
        assert!(load([1, 2]).is_ok());
        assert!(load([7, 7]).unwrap_err().contains("INVALID_PLAN"));
    }
}
