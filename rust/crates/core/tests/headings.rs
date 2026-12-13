use github_bot_core::{parse_markdown, Diagnostic, Task};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../../golden/cases.json");
const EXPECTED: &str = include_str!("../../../../golden/expected.json");
const ALLOWLIST: &str = include_str!("heading_allowlist.json");

fn parse_case(case: &Value) -> (Vec<Task>, Vec<Diagnostic>) {
    parse_markdown(
        case["markdown"].as_str().unwrap(),
        case["source_file"].as_str().unwrap_or("tasks.md"),
    )
}

fn snapshot(diagnostics: &[Diagnostic]) -> Vec<Value> {
    diagnostics
        .iter()
        .map(|d| json!({"code": d.code, "level": d.level, "line": d.line, "task_id": d.task_id}))
        .collect()
}

#[test]
fn parse_golden() {
    let cases: Vec<Value> = serde_json::from_str(CASES).unwrap();
    let expected: Vec<Value> = serde_json::from_str(EXPECTED).unwrap();
    let allowlist: BTreeMap<String, String> = serde_json::from_str(ALLOWLIST).unwrap();
    assert_eq!(cases.len(), expected.len());

    let mut matched = 0;
    let mut intentional = 0;
    for (case, expected) in cases.iter().zip(expected) {
        assert_eq!(case["name"], expected["name"]);
        let name = case["name"].as_str().unwrap();
        if allowlist.contains_key(name) {
            intentional += 1;
            continue;
        }

        // Một số fixture kèm diagnostics của danh bạ, phân giải và API.
        let parser_diagnostics: Vec<_> = expected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| {
                !matches!(
                    d["code"].as_str().unwrap(),
                    "MEMBERS_ERROR"
                        | "NO_ASSIGNEE"
                        | "UNKNOWN_MEMBER"
                        | "UNKNOWN_LOGIN"
                        | "INVALID_LOGIN"
                        | "LOGIN_CONFLICT"
                        | "LABEL_MISSING"
                        | "REPO_NOT_FOUND"
                        | "BAD_RESPONSE"
                )
            })
            .cloned()
            .collect();
        let (tasks, diagnostics) = parse_case(case);
        assert_eq!(
            serde_json::to_value(tasks).unwrap(),
            expected["tasks"],
            "{name}"
        );
        assert_eq!(snapshot(&diagnostics), parser_diagnostics, "{name}");
        matched += 1;
    }
    assert_eq!(intentional, allowlist.len());
    println!("{matched} ca khớp, {intentional} ca allowlist, 0 ca bỏ qua");
}

fn positions(diagnostics: &[Diagnostic]) -> Vec<(&str, Option<usize>)> {
    diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.line))
        .collect()
}

#[test]
fn allowlisted_cases_follow_rust_contract() {
    let cases: Vec<Value> = serde_json::from_str(CASES).unwrap();
    let expected: Vec<Value> = serde_json::from_str(EXPECTED).unwrap();
    let allowlist: BTreeMap<String, String> = serde_json::from_str(ALLOWLIST).unwrap();
    for (name, reason) in allowlist {
        assert!(!reason.trim().is_empty(), "{name}");
        let case = cases.iter().find(|c| c["name"] == name).unwrap();
        let (tasks, diagnostics) = parse_case(case);
        let (ids, description, expected) = match name.as_str() {
            "comment-closed-in-inline-code-debt" => {
                (&["TASK-001"][..], "Ví dụ `<!-- literal -->`", vec![])
            }
            "comment-open-in-inline-code-debt" => (&["TASK-001"][..], "Ví dụ `<!--`", vec![]),
            "comment-open-in-prose-debt" => (
                &["TASK-001", "TASK-002"][..],
                "Ví dụ <!-- chưa đóng",
                vec![],
            ),
            "comment-unclosed" => (
                &["TASK-001"][..],
                "",
                vec![("UNCLOSED_COMMENT", Some(3)), ("COMMENTED_TASK", Some(3))],
            ),
            "fence-four-space-indent-debt" => (&["TASK-001", "TASK-002"][..], "", vec![]),
            "mixed-formats-errors" => {
                let mut expected = expected.iter().find(|c| c["name"] == name).unwrap().clone();
                expected["tasks"][1]["title"] = json!(r"DB `a\|b`");
                assert_eq!(serde_json::to_value(&tasks).unwrap(), expected["tasks"]);
                assert_eq!(json!(snapshot(&diagnostics)), expected["diagnostics"]);
                continue;
            }
            "table-multibacktick-span-debt" => {
                assert_eq!(tasks[0].title, "DB ``a|b``");
                assert_eq!(tasks[0].assignees, ["TV01"]);
                assert_eq!(tasks[0].labels, ["backend"]);
                assert_eq!(tasks[0].acceptance_criteria, ["x"]);
                (&["T01"][..], "", vec![])
            }
            "tilde-separated-heading-debt" => {
                (&["TASK-001"][..], "", vec![("MALFORMED_ID", Some(3))])
            }
            _ => panic!("Thiếu test hành vi đích cho {name}"),
        };
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            ids,
            "{name}"
        );
        assert_eq!(tasks[0].description, description, "{name}");
        assert_eq!(positions(&diagnostics), expected, "{name}");
        for diagnostic in diagnostics {
            let level = if diagnostic.code == "COMMENTED_TASK" {
                "warning"
            } else {
                "error"
            };
            assert_eq!(json!(diagnostic.level), level, "{name}");
            assert_eq!(diagnostic.task_id, None, "{name}");
        }
    }
}

#[test]
fn multiline_code_spans_preserve_pipes_and_comment_literals() {
    for ticks in ["`", "``"] {
        let description = format!("Ví dụ {ticks} <br> | <!--\nđóng{ticks}");
        let input = format!(
            "## TASK-001: X\n- Labels: {ticks}<br>{ticks}<br>backend\n### Mô tả\n{description}<BR/>Sau\n## TASK-002: Y\n"
        );
        let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].description, format!("{description}\nSau"));
        assert_eq!(
            tasks[0].labels,
            [format!("{ticks}<br>{ticks}"), "backend".into()]
        );
    }
}

#[test]
fn nested_fences_close_only_with_the_outer_delimiter() {
    let (tasks, diagnostics) = parse_markdown(
        "````md\n```\n~~~\n````lang\n<!--\n## TASK-001: Ẩn\n`````\n## TASK-002: Hiện\n",
        "tasks.md",
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, "TASK-002");
}

#[test]
fn comment_immediately_before_heading_preserves_task() {
    let (tasks, diagnostics) = parse_markdown(
        "<!--\n- Phụ trách: TV99\n--> ## TASK-001: Hiện\n- Phụ trách: TV01\n",
        "tasks.md",
    );
    assert_eq!(positions(&diagnostics), [("COMMENTED_TASK", Some(1))]);
    assert_eq!(tasks[0].assignees, ["TV01"]);
}

#[test]
fn preserves_unicode_values_and_counts_crlf_and_unicode_line_breaks() {
    let (tasks, diagnostics) = parse_markdown(
        "\u{feff}## TASK-001: Cà phê ☕\r\n- PHU\u{323} TRA\u{301}CH: Nguye\u{302}\u{303}n An\r\n- Ưu tiên: TRUNG BI\u{300}NH\r\n### MO\u{302} TA\u{309}\u{2028}Một\u{85}Hai\r\n## TASK ~ 002: lỗi",
        "vi.md",
    );
    assert_eq!(positions(&diagnostics), [("MALFORMED_ID", Some(7))]);
    let task = &tasks[0];
    assert_eq!(task.title, "Cà phê ☕");
    assert_eq!(task.assignees, ["Nguye\u{302}\u{303}n An"]);
    assert_eq!(json!(task.priority), "medium");
    assert_eq!(task.description, "Một\nHai");
    assert_eq!(task.source_file, "vi.md");
}

#[test]
fn inline_spans_match_exact_runs_and_cannot_leave_an_atx_heading() {
    let (tasks, diagnostics) = parse_markdown(
        "## TASK-001: Tiêu đề `\n- Phụ trách: TV01\n### Mô tả\n` rời\n\nVí dụ ``a ` | <!--\nb``\n",
        "tasks.md",
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks[0].assignees, ["TV01"]);
    assert_eq!(tasks[0].description, "` rời\n\nVí dụ ``a ` | <!--\nb``");
}

#[test]
fn validates_ids_and_preserves_all_heading_fields() {
    let (tasks, diagnostics) = parse_markdown(
        "## TASK-001: A\n- Hỗ trợ: TV02; TV03; TV02\n- GitHub: @example-dev-1<br />@@other\n- Epic: một  hai\n- Phụ thuộc: —, TASK-002\n- Module: backend<br>auth\n### Description\nA<BR/>B\n### Acceptance criteria\n* [x] C\n## TASK-001: trùng\n",
        "tasks.md",
    );
    assert_eq!(positions(&diagnostics), [("DUPLICATE_ID", Some(11))]);
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.collaborators, ["TV02", "TV03"]);
    assert_eq!(task.github, ["example-dev-1", "@other"]);
    assert_eq!(task.epic, "một hai");
    assert_eq!(task.dependencies, ["TASK-002"]);
    assert_eq!(task.labels, ["backend", "auth"]);
    assert_eq!(task.description, "A\nB");
    assert_eq!(task.acceptance_criteria, ["C"]);
}

#[test]
fn task_heading_ids_accept_unicode_decimal_digits() {
    let (tasks, diagnostics) = parse_markdown(
        "## TASK-١٢: Ả Rập\n## TASK-1２𝟛: Hỗn hợp\n## TASK-²: Số mũ\n## TASKS-١٢: Sai tiền tố\n## TASK ~ ١٢: Sai dấu phân cách",
        "tasks.md",
    );
    let ids: Vec<_> = tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(ids, ["TASK-١٢", "TASK-1２𝟛"]);
    assert_eq!(
        positions(&diagnostics),
        [
            ("MALFORMED_ID", Some(3)),
            ("TASK_HEADING_MISMATCH", Some(4)),
            ("MALFORMED_ID", Some(5)),
        ]
    );
}

#[test]
fn unicode_field_names_and_priority_use_full_casefold_and_nfd() {
    for heading in [
        "Dëscription",
        "De\u{308}scription",
        "Déścrīption",
        "Deſcription",
    ] {
        let input = format!(
            "## TASK-١٢: Tiêu đề\n- Õwnēr: TV01\n- Aſſignee: Nguye\u{302}\u{303}n\n- Prio\u{308}rity: hïgh\n### {heading}\nGiữ dấu"
        );
        let (tasks, diagnostics) = parse_markdown(&input, "vi.md");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(tasks[0].assignees, ["Nguye\u{302}\u{303}n"]);
        assert_eq!(json!(tasks[0].priority), "high");
        assert_eq!(tasks[0].description, "Giữ dấu");
    }
    let (tasks, diagnostics) =
        parse_markdown("## TASK-001: A\n- Õwnēr: TV01\n- Priörity: HIGH", "vi.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks[0].assignees, ["TV01"]);
    assert_eq!(json!(tasks[0].priority), "high");
}

#[test]
fn unclosed_comment_reports_task_data_once_at_the_opening() {
    for body in [
        "- Owner: Hide",
        "## TASK-002: Ẩn\n## TASK-003: Cũng ẩn",
        "- Owner: Hide\n## TASK-002: Ẩn",
        "| Mã | Công việc |",
    ] {
        let (tasks, diagnostics) =
            parse_markdown(&format!("## TASK-001: Hiện\n<!--\n{body}"), "tasks.md");
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            positions(&diagnostics),
            [("UNCLOSED_COMMENT", Some(2)), ("COMMENTED_TASK", Some(2))]
        );
    }
    let (_, diagnostics) = parse_markdown("## TASK-001: Hiện\n<!-- Ghi chú", "tasks.md");
    assert_eq!(positions(&diagnostics), [("UNCLOSED_COMMENT", Some(2))]);
}

#[test]
fn fence_can_open_after_a_multiline_comment_closes() {
    let (tasks, diagnostics) = parse_markdown(
        "## TASK-001: Hiện\n<!-- ghi chú\n--> ~~~\n## TASK-002: Ẩn\n~~~\n## TASK-003: Hiện",
        "tasks.md",
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let ids: Vec<_> = tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(ids, ["TASK-001", "TASK-003"]);
}

#[test]
fn heading_after_comment_cannot_consume_backticks_in_the_next_comment() {
    for prefix in ["<!-- ghi chú -->", "<!-- ghi chú\nnhiều dòng\n-->"] {
        let heading_line = prefix.lines().count();
        for (suffix, unclosed) in [
            ("<!-- `\n## TASK-2: Phải ẩn", true),
            ("<!-- - Owner: ` -->", false),
        ] {
            let input = format!("{prefix}## TASK-1: Tiêu đề `\n{suffix}");
            let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
            assert_eq!(tasks.len(), 1, "{input}");
            assert_eq!(tasks[0].id, "TASK-1");
            assert_eq!(tasks[0].title, "Tiêu đề `");
            let comment_line = Some(heading_line + 1);
            let mut expected = Vec::new();
            if unclosed {
                expected.push(("UNCLOSED_COMMENT", comment_line));
            }
            expected.push(("COMMENTED_TASK", comment_line));
            assert_eq!(positions(&diagnostics), expected, "{input}");
        }
    }
}

#[test]
fn table_deliverable_keeps_list_separators_inside_code_spans() {
    let input = "| ID | Công việc | Deliverable |\n\
                 |---|---|---|\n\
                 | T01 | A | ``a,b<br>c|d``<br>x |\n\
                 | T02 | B | một,`β;γ,δ`;hai<br>một |";
    let (tasks, diagnostics) = parse_markdown(input, "tasks.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].acceptance_criteria, ["``a,b<br>c|d``", "x"]);
    assert_eq!(tasks[1].acceptance_criteria, ["một", "`β;γ,δ`", "hai"]);
}

#[test]
fn table_owner_keeps_multibacktick_literal() {
    let input = "| ID | Title | Owner |\n|---|---|---|\n| T01 | A | ``A;B<br>C|D``<br>TV01 |";
    let (tasks, diagnostics) = parse_markdown(input, "tasks.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].assignees, ["``A;B<br>C|D``", "TV01"]);
}

#[test]
fn table_fields_preserve_code_and_process_visible_delimiters() {
    for ticks in ["`", "``", "```"] {
        let literal = format!(r"{ticks}α;β,γ<br>C\|D|E{ticks}");
        let values = format!(r"{literal},x;y<BR />z\|w");
        let input = format!(
            "| ID | Title | Owner | Reviewer | Labels | GitHub | Depends on | Deliverable | Description | Epic |\n\
             |---|---|---|---|---|---|---|---|---|---|\n\
             | T01 | {literal} | {values} | {values} | {values} | {values} | {values} | {values} | {values} | A  {ticks}B  C{ticks}  D |"
        );
        let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        let expected = [literal.as_str(), "x", "y", "z|w"];
        for items in [
            &task.assignees,
            &task.collaborators,
            &task.labels,
            &task.github,
            &task.dependencies,
            &task.acceptance_criteria,
        ] {
            assert_eq!(items, &expected);
        }
        assert_eq!(task.title, literal);
        assert_eq!(task.description, format!("{literal},x;y\nz|w"));
        assert_eq!(task.epic, format!("A {ticks}B  C{ticks} D"));
    }
}

#[test]
fn tables_use_visible_rows_and_report_skipped_columns() {
    let input = r#"<!--
| ID | Công việc |
|---|---|
| T01 | Ẩn trong comment |
-->
```md
| ID | Công việc |
|---|---|
| T02 | Ẩn trong fence |
```
| ID | Công việc | Mô tả | Owner | Deliverable | Trạng thái | Cột lạ | Assignee |
|---|---|---|---|---|---|---|---|
| T03 | Hiện | A <BR/> B ``<br> a|b`` | | x<br/>y | Mới | Bỏ | Bỏ |
| T04 | | | | | | | |
| T05 | Thiếu ô |

## TASK-6: Hiện

| ID | Công việc |
|---|---|
| task-6 | Trùng |
"#;
    let (tasks, diagnostics) = parse_markdown(input, "tasks.md");
    assert_eq!(
        tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["T03", "TASK-6"]
    );
    let task = &tasks[0];
    assert_eq!(task.description, "A \n B ``<br> a|b``");
    assert!(task.assignees.is_empty());
    assert_eq!(task.acceptance_criteria, ["x", "y"]);
    assert_eq!(
        positions(&diagnostics),
        [
            ("COMMENTED_TASK", Some(1)),
            ("UNKNOWN_COLUMN", Some(11)),
            ("INVALID_TASK", Some(14)),
            ("ROW_MISMATCH", Some(15)),
            ("DUPLICATE_ID", Some(21)),
        ]
    );
    let warning = diagnostics[1].message.as_deref().unwrap();
    for name in ["Trạng thái", "Cột lạ", "Assignee"] {
        assert!(warning.contains(name), "{warning}");
    }
}

#[test]
fn comment_closers_preserve_indentation_of_visible_markdown() {
    for prefix in ["<!-- ghi chú -->", "<!-- ghi chú\n-->"] {
        let input = format!(
            "Văn xuôi\n{prefix}    ## TASK-1: Ẩn\n\nVăn xuôi\n{prefix}    | ID | Title |\n    |---|---|\n    | T02 | Ẩn |\n\n## TASK-3: Hiện"
        );
        let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["TASK-3"]
        );
    }
}

#[test]
fn multiple_comments_on_one_line_preserve_visible_table_cells_and_code() {
    let input = "| ID | Title | Deliverable |\n\
                 |---|---|---|\n\
                 | T01 | <!-- ghi chú -->``a|b <!-- literal -->`` <!-- ghi chú --> | ``x;y<br>z``<br>m |";
    let (tasks, diagnostics) = parse_markdown(input, "tasks.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "``a|b <!-- literal -->``");
    assert_eq!(tasks[0].acceptance_criteria, ["``x;y<br>z``", "m"]);
}

#[test]
fn block_code_inside_containers_masks_tasks_and_comment_markers() {
    for fence in ["~~~", "```"] {
        let input = format!(
            "- Ghi chú\n  {fence}md\n  <!--\n  ## TASK-1: Ẩn\n  {fence}\n\n\
             > {fence}\n> <!--\n> | ID | Title |\n> |---|---|\n> | T02 | Ẩn |\n> {fence}\n\n\
             - Ghi chú\n\n      ## TASK-3: Ẩn\n      <!--\n\n\
             >     <!--\n>     ## TASK-4: Ẩn\n\n## TASK-5: Hiện"
        );
        let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["TASK-5"]
        );
    }
}

#[test]
fn prose_comment_opener_cannot_hide_code_in_the_next_block() {
    let input = "Văn xuôi <!-- literal\n\n```\n## TASK-1: Ẩn\n-->\n```\n## TASK-2: Hiện";
    let (tasks, diagnostics) = parse_markdown(input, "tasks.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(
        tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["TASK-2"]
    );
}

#[test]
fn large_table_preserves_rows_with_inline_comments() {
    use std::fmt::Write;

    let mut input = String::from("| ID | Title |\n| --- | --- |\n");
    for row in 1..=10_000 {
        writeln!(input, "| T{row} | <!-- ghi chú --> Tiêu đề {row} |").unwrap();
    }
    input.push_str("\n<!-- note -->    ## TASK-001: Ẩn\n\n## TASK-002: Hiện\n");

    let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tasks.len(), 10_001);
    assert_eq!(tasks.last().unwrap().id, "TASK-002");
    for (row, task) in (1..=10_000).zip(&tasks) {
        assert_eq!(task.id, format!("T{row}"));
        assert_eq!(task.title, format!("Tiêu đề {row}"));
    }
}

#[test]
fn comment_scanning_scales_for_tables_and_headings() {
    use std::fmt::Write;
    use std::time::{Duration, Instant};

    for kind in ["bảng liền", "bảng có khoảng trắng", "heading xen comment"] {
        let measure = |count| {
            let mut input = if kind.starts_with("bảng") {
                String::from("| ID | Title |\n| --- | --- |\n")
            } else {
                String::new()
            };
            for row in 1..=count {
                match kind {
                    "bảng liền" => writeln!(input, "| T{row} | <!-- ghi chú -->A |"),
                    "bảng có khoảng trắng" => {
                        writeln!(input, "| T{row} | <!-- ghi chú --> A |")
                    }
                    _ => writeln!(input, "<!-- ghi chú -->## TASK-{row}: A\n<!-- ghi chú -->"),
                }
                .unwrap();
            }
            let start = Instant::now();
            let (tasks, diagnostics) = parse_markdown(&input, "tasks.md");
            let elapsed = start.elapsed();
            assert!(diagnostics.is_empty(), "{kind}: {diagnostics:?}");
            assert_eq!(tasks.len(), count);
            assert!(tasks.iter().all(|task| task.title == "A"), "{kind}");
            elapsed
        };

        // Lấy mẫu tốt nhất để giảm ảnh hưởng của việc chạy test song song.
        let small = (0..3).map(|_| measure(2_500)).min().unwrap();
        let large = (0..3).map(|_| measure(10_000)).min().unwrap();
        assert!(large < Duration::from_secs(2), "{kind}: {large:?}");
        assert!(large < small * 8, "{kind}: {small:?} → {large:?}");
        println!("{kind}: {small:?} → {large:?}");
    }
}
