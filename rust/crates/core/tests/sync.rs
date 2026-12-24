use github_bot_core::{
    parse_markdown,
    planning::{build_plan, marker, IssueSnapshot},
    resolve_task,
    sync::{build_sync_report, IssueDetail, SyncReport, SyncStatus},
    Directory, Resolved, Task,
};

const REPO: &str = "owner/repo";
const SOURCE: &str = "tasks.md";
const MARKDOWN: &str = "## TASK-001: Một\n- Phụ trách: TV01\n- Labels: backend\n\n### Mô tả\nNội dung một.\n\n## TASK-002: Hai\n- Phụ trách: TV02\n";

fn setup(markdown: &str) -> (Vec<Task>, Vec<Resolved>) {
    let dir = Directory::from_text(
        "members:\n  TV01: {display_name: An, github: example-dev-1}\n  TV02: {display_name: Bình, github: example-dev-2}",
    )
    .unwrap();
    let (tasks, diags) = parse_markdown(markdown, SOURCE);
    assert!(diags.is_empty(), "{diags:?}");
    let resolved = tasks.iter().map(|t| resolve_task(t, &dir, false)).collect();
    (tasks, resolved)
}

/// Issue đúng như bot đã tạo cho từng task (lấy từ plan với repo trống).
fn created(tasks: &[Task], resolved: &[Resolved]) -> Vec<IssueDetail> {
    let plan = build_plan(
        REPO,
        SOURCE,
        tasks,
        resolved,
        &[],
        Some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap();
    plan.items()
        .iter()
        .enumerate()
        .map(|(n, item)| IssueDetail {
            number: n as u64 + 1,
            state: "open".into(),
            title: item.title.clone(),
            body: item.body.clone(),
            assignees: item.assignees.clone(),
            labels: item.labels.clone(),
        })
        .collect()
}

fn report(issues: &[IssueDetail]) -> SyncReport {
    let (tasks, resolved) = setup(MARKDOWN);
    build_sync_report(REPO, SOURCE, &tasks, &resolved, issues).unwrap()
}

fn status(r: &SyncReport) -> Vec<SyncStatus> {
    r.items().iter().map(|i| i.status).collect()
}

#[test]
fn unchanged_when_issues_match_and_crlf_is_ignored() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[0].body = issues[0].body.replace('\n', "\r\n");
    issues[1].labels.clear();
    let r = report(&issues);
    assert_eq!(status(&r), [SyncStatus::Unchanged; 2]);
    assert!(r.is_clean());
    assert!(r.render_md().contains("Read-only"));
    assert!(r.render_json().contains("\"schema_version\": \"sync-v1\""));
}

#[test]
fn drift_lists_every_difference_and_keeps_human_content() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[0].title = "Tiêu đề đã sửa".into();
    issues[0].assignees = vec!["someone-else".into()];
    issues[0].labels = vec!["BACKEND".into(), "triage".into()];
    issues[0].body = issues[0]
        .body
        .replace("Nội dung một.", "Nội dung đã sửa tay.");
    issues[0].body = format!(
        "Ghi chú của người dùng\n\n{}",
        issues[0].body.replace(
            "## Nguồn công việc",
            "## Ghi chú riêng\nGiữ lại.\n\n## Nguồn công việc"
        )
    );
    issues[0].state = "closed".into();
    let r = report(&issues);
    let item = &r.items()[0];
    assert_eq!(item.status, SyncStatus::Drift);
    assert_eq!(item.issue_number, Some(1));
    let d = item.differences.join("|");
    assert!(d.contains("title"), "{d}");
    assert!(
        d.contains("assignees: thiếu [\"example-dev-1\"] thừa [\"someone-else\"]"),
        "{d}"
    );
    assert!(d.contains("labels: thiếu [] thừa [\"triage\"]"), "{d}");
    assert!(d.contains("body: vùng 'Mô tả' khác"), "{d}");
    assert!(
        !d.contains("Ghi chú riêng"),
        "vùng của người dùng không phải khác biệt: {d}"
    );
    let notes = item.notes.join("|");
    assert!(
        notes.contains("Vùng ngoài bot") && notes.contains("'Ghi chú riêng'"),
        "{notes}"
    );
    assert!(
        notes.contains("đầu body") && notes.contains("đã đóng"),
        "{notes}"
    );
    assert_eq!(r.items()[1].status, SyncStatus::Unchanged);
    assert!(!r.is_clean());
}

#[test]
fn deleted_body_section_is_drift_not_silent() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[1].body = issues[1].body.replace("## Phân công", "## Đổi tên");
    let r = report(&issues);
    let item = &r.items()[1];
    assert_eq!(item.status, SyncStatus::Drift);
    assert!(item
        .differences
        .contains(&"body: thiếu vùng 'Phân công'".to_owned()));
}

#[test]
fn missing_task_is_reported_and_not_clean() {
    let (tasks, resolved) = setup(MARKDOWN);
    let issues = created(&tasks, &resolved);
    let r = report(&issues[..1]);
    assert_eq!(status(&r), [SyncStatus::Unchanged, SyncStatus::Missing]);
    assert!(!r.is_clean());
}

#[test]
fn bad_markers_are_conflicts_fail_closed() {
    let (tasks, resolved) = setup(MARKDOWN);
    let base = created(&tasks, &resolved);
    // Trùng marker ở hai issue.
    let mut dup = base.clone();
    dup.push(IssueDetail {
        number: 9,
        ..base[0].clone()
    });
    let r = report(&dup);
    assert_eq!(r.items()[0].status, SyncStatus::Conflict);
    assert!(r.items()[0].notes[0].starts_with("DUPLICATE_MARKER"));
    // Marker nằm giữa body, không phải dòng cuối.
    let mut embedded = base.clone();
    embedded[0].body = format!("{}\nthêm chữ sau marker\n", base[0].body.trim_end());
    assert_eq!(report(&embedded).items()[0].status, SyncStatus::Conflict);
    // Marker của nguồn khác.
    let mut foreign = base.clone();
    foreign[0].body = foreign[0]
        .body
        .replace(&marker(SOURCE, "TASK-001"), &marker("other.md", "TASK-001"));
    let r = report(&foreign);
    assert_eq!(r.items()[0].status, SyncStatus::Conflict);
    assert!(r.items()[0].notes[0].starts_with("FOREIGN_MARKER"));
}

#[test]
fn unresolved_task_cannot_be_compared_and_conflicts() {
    let (tasks, resolved) = setup(MARKDOWN);
    let issues = created(&tasks, &resolved);
    let (tasks, resolved) = setup("## TASK-001: Một\n- Phụ trách: TV99\n");
    let r = build_sync_report(REPO, SOURCE, &tasks, &resolved, &issues[..1]).unwrap();
    assert_eq!(r.items()[0].status, SyncStatus::Conflict);
    assert!(r.items()[0]
        .notes
        .last()
        .unwrap()
        .contains("không thể so sánh"));
}

#[test]
fn orphans_are_reported_for_this_source_only() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    let gone = |number, source: &str, id: &str, state: &str| IssueDetail {
        number,
        state: state.into(),
        title: "Cũ".into(),
        body: format!("## Mô tả\nx\n\n{}\n", marker(source, id)),
        assignees: vec![],
        labels: vec![],
    };
    issues.push(gone(10, SOURCE, "task-007", "closed"));
    issues.push(gone(11, "other.md", "TASK-008", "open"));
    issues.push(IssueDetail {
        number: 12,
        body: "không có marker".into(),
        ..gone(12, SOURCE, "TASK-009", "open")
    });
    let r = report(&issues);
    let orphans: Vec<_> = r
        .items()
        .iter()
        .filter(|i| i.status == SyncStatus::Orphan)
        .collect();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].task_id, "TASK-007");
    assert_eq!(orphans[0].issue_number, Some(10));
    assert_eq!(orphans[0].issue_state.as_deref(), Some("closed"));
    assert!(!r.is_clean());
    assert!(r.render_md().contains("ORPHAN TASK-007"));
}

#[test]
fn hostile_strings_never_reach_the_report_raw() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[0].labels = vec!["\u{1b}[31mred\u{202e}rtl".into()];
    issues[0].assignees = vec!["evil\u{1b}[2J".into()];
    issues[0].body = issues[0].body.replace(
        "## Nguồn công việc",
        "## Evil\u{1b}[2J\u{202e}\u{200b}\nx\n\n## Nguồn công việc",
    );
    let r = report(&issues);
    for text in [r.render_md(), r.render_json()] {
        let bad: Vec<char> = text
            .chars()
            .filter(|c| (*c < ' ' && *c != '\n') || ('\u{7f}'..='\u{9f}').contains(c))
            .chain(
                text.chars()
                    .filter(|c| "\u{202e}\u{200b}\u{2066}".contains(*c)),
            )
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    assert!(r
        .render_md()
        .contains("'Evil\\u{001b}[2J\\u{202e}\\u{200b}'"));
}

#[test]
fn duplicate_section_title_is_drift_not_hidden() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[0].body = issues[0].body.replace(
        "## Nguồn công việc",
        "## Mô tả\nNỘI DUNG GIẢ ĐẶT SAU\n\n## Nguồn công việc",
    );
    let r = report(&issues);
    assert_eq!(r.items()[0].status, SyncStatus::Drift);
    assert!(
        r.items()[0]
            .differences
            .contains(&"body: mục trùng tên 'Mô tả' (2 lần, mong đợi 1)".to_owned()),
        "{:?}",
        r.items()[0].differences
    );
}

#[test]
fn duplicate_title_in_the_task_description_compares_positionally() {
    let (tasks, resolved) = setup(
        "## TASK-001: Một\n- Phụ trách: TV01\n\n### Mô tả\nđầu\n## Phụ\ngiữa\n## Phụ\ncuối\n",
    );
    let issues = created(&tasks, &resolved);
    let r = build_sync_report(REPO, SOURCE, &tasks, &resolved, &issues).unwrap();
    assert_eq!(
        r.items()[0].status,
        SyncStatus::Unchanged,
        "{:?}",
        r.items()[0]
    );
}

#[test]
fn sync_plan_has_only_metadata_ops_and_stable_hash() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues[0].title = "Cũ".into();
    issues[0].assignees = vec!["human".into()];
    issues[0].labels = vec!["triage".into()];
    issues[0].body = issues[0].body.replace("Nội dung một.", "Sửa tay.");
    issues[1].assignees.clear();
    let plan = report(&issues).to_plan();
    assert_eq!(plan.sync_sha256().len(), 64);
    assert_eq!(plan.sync_sha256(), report(&issues).to_plan().sync_sha256());
    let first = &plan.items()[0];
    assert_eq!(first.set_title.as_deref(), Some("Một"));
    assert_eq!(first.add_assignees, ["example-dev-1"]);
    assert_eq!(first.add_labels, ["backend"]);
    // Phần người dùng thêm được giữ trong "sau"; body chỉ vào việc xử lý tay.
    let after = first.after().unwrap();
    assert_eq!(after.assignees, ["human", "example-dev-1"]);
    assert_eq!(after.labels, ["triage", "backend"]);
    assert_eq!(after.title, "Một");
    let manual = first.manual.join("|");
    assert!(manual.contains("body: vùng 'Mô tả' khác") && manual.contains("assignees thừa"));
    assert!(manual.contains("labels thừa"), "{manual}");
    assert_eq!(plan.items()[1].add_assignees, ["example-dev-2"]);
    // Đổi trạng thái issue thì hash đổi (gắn với trạng thái "trước").
    issues[1].title = "Hai (sửa tay)".into();
    assert_ne!(plan.sync_sha256(), report(&issues).to_plan().sync_sha256());
}

#[test]
fn sync_plan_marks_blocking_statuses_and_hides_ops() {
    let (tasks, resolved) = setup(MARKDOWN);
    let mut issues = created(&tasks, &resolved);
    issues.push(IssueDetail {
        number: 9,
        ..issues[0].clone()
    });
    let plan = report(&issues).to_plan();
    assert_eq!(plan.items()[0].status, SyncStatus::Conflict);
    assert!(plan.items()[0].before.is_none() && !plan.items()[0].has_writes());
    assert!(plan.items()[0].reasons[0].starts_with("DUPLICATE_MARKER"));
}
