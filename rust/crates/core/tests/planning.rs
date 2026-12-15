use caseless::Caseless;
use github_bot_core::{
    parse_markdown,
    planning::{build_plan, marker, Action, IssueRef, IssueSnapshot},
    resolve_task, Diagnostic, Directory, Level, Resolved, Task,
};
use serde_json::{json, Value};

const REPO: &str = "owner/repo";

fn error(code: &str, message: String, task_id: Option<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: Some(message),
        level: Level::Error,
        line: None,
        task_id,
    }
}

// GitHub giả của golden chỉ cấp ba login và ba nhãn. R5 sẽ đọc dữ liệu thật.
fn fake_diagnostics(case: &Value, tasks: &[Task], resolutions: &[Resolved]) -> Vec<Diagnostic> {
    if case["repo_status"] == 404 {
        return vec![error("REPO_NOT_FOUND", String::new(), None)];
    }
    if case.get("repo_body").is_some() {
        assert_eq!(case["repo_body"], json!([]));
        return vec![error("BAD_RESPONSE", String::new(), None)];
    }
    let mut diagnostics = Vec::new();
    for (task, resolved) in tasks.iter().zip(resolutions) {
        if resolved.blocked() {
            continue;
        }
        for login in &resolved.assignees {
            if !["example-dev-1", "example-dev-2", "example-dev-3"].contains(&login.as_str()) {
                diagnostics.push(error(
                    "NOT_ASSIGNABLE",
                    format!(
                        "{}: '{login}' không thể được assign trong '{REPO}'.",
                        task.id
                    ),
                    Some(task.id.clone()),
                ));
            }
        }
        for label in &task.labels {
            let folded: String = label.chars().default_case_fold().collect();
            if !["backend", "auth", "database"].contains(&folded.as_str()) {
                diagnostics.push(error(
                    "LABEL_MISSING",
                    format!("{}: label '{label}' không tồn tại trong '{REPO}'.", task.id),
                    Some(task.id.clone()),
                ));
            }
        }
    }
    diagnostics
}

#[test]
fn golden_plans_match_python() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../../golden/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("../../../../golden/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    let mut matched = 0;
    let mut allowed = 0;
    for (case, expected) in cases.iter().zip(&expected) {
        let name = case["name"].as_str().unwrap();
        assert_eq!(case["name"], expected["name"]);
        if expected["plan"].is_null() {
            continue;
        }
        let source = case["source_file"].as_str().unwrap_or("tasks.md");
        let (tasks, mut diagnostics) = parse_markdown(case["markdown"].as_str().unwrap(), source);
        if name == "tilde-separated-heading-debt" {
            // Hợp đồng yêu cầu chặn trước lập plan vì heading dùng dấu ~.
            assert_eq!(tasks.len(), 1);
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].code, "MALFORMED_ID");
            assert_eq!(diagnostics[0].line, Some(3));
            assert!(matches!(diagnostics[0].level, Level::Error));
            allowed += 1;
            continue;
        }
        assert!(
            !diagnostics.iter().any(|d| matches!(d.level, Level::Error)),
            "{name}"
        );
        let directory = Directory::from_text(case["members_yaml"].as_str().unwrap()).unwrap();
        let mut resolved: Vec<_> = tasks
            .iter()
            .map(|task| resolve_task(task, &directory, false))
            .collect();
        let github = fake_diagnostics(case, &tasks, &resolved);
        let issues: Vec<IssueRef> =
            serde_json::from_value(case.get("issues").cloned().unwrap_or(json!([]))).unwrap();
        let snapshot = github
            .iter()
            .all(|d| d.task_id.is_some())
            .then_some(IssueSnapshot {
                repo: REPO,
                issues: &issues,
            });
        let plan = build_plan(REPO, source, &tasks, &resolved, &github, snapshot, 50).unwrap();
        for result in &mut resolved {
            diagnostics.append(&mut result.diagnostics);
        }
        diagnostics.extend(github);
        let diagnostics: Vec<_> = diagnostics
            .iter()
            .map(|d| {
                json!({
                    "code": d.code, "level": d.level, "line": d.line, "task_id": d.task_id
                })
            })
            .collect();
        assert_eq!(json!(diagnostics), expected["diagnostics"], "{name}");
        if name == "marker-other-source" {
            assert_eq!(plan.items()[0].action, Action::Block);
            assert_eq!(
                plan.items()[0].reasons,
                ["FOREIGN_MARKER: marker khác nguồn ở issue #7"]
            );
            allowed += 1;
            continue;
        }
        let mut expected_plan = expected["plan"].clone();
        expected_plan.sort_all_objects();
        let intentional = match name {
            // Hợp đồng giữ comment literal trong code span.
            "comment-closed-in-inline-code-debt" => Some((
                "Ví dụ ``",
                "Ví dụ `<!-- literal -->`",
                "27836fd60ef9cdff3bdaa4141143ad5cd3253fecbc652666832bcbc971623076",
            )),
            // Code span sẵn có đã vô hiệu hóa các tham chiếu bên trong.
            "neutralize-existing-code-span-debt" => Some((
                "``@`alice `#`1 https`://`example.invalid`",
                "`@alice #1 https://example.invalid`",
                "7c1d774d123d4c6068b9a21a9c928b88180c1ecf48698d8bdfc39ee4d7059c58",
            )),
            _ => None,
        };
        let mut preview = expected["preview_md"].as_str().unwrap().to_owned();
        if let Some((before, after, hash)) = intentional {
            let body = expected_plan["items"][0]["body"].as_str().unwrap();
            assert!(body.contains(before), "{name}");
            expected_plan["items"][0]["body"] = json!(body.replace(before, after));
            preview = preview.replace(expected_plan["plan_sha256"].as_str().unwrap(), hash);
            expected_plan["plan_sha256"] = json!(hash);
            allowed += 1;
        } else {
            matched += 1;
        }
        assert_eq!(
            serde_json::to_value(plan.items()).unwrap(),
            expected_plan["items"],
            "{name}"
        );
        assert_eq!(
            plan.render_json(),
            serde_json::to_string_pretty(&expected_plan).unwrap() + "\n",
            "{name}"
        );
        assert_eq!(plan.render_md(), preview, "{name}");
        assert_eq!(plan.plan_sha256(), expected_plan["plan_sha256"], "{name}");
    }
    assert_eq!((matched, allowed), (52, 4));
    println!("{matched} hash khớp Python, {allowed} ca allowlist");
}

#[test]
fn hostile_markers_are_counted_by_normalized_source_and_task() {
    let source = "Cà phê/a;`<>%~.md";
    let (tasks, _) = parse_markdown("## TASK-١: A", source);
    let task_marker = marker(source, &tasks[0].id);
    assert_eq!(task_marker, "<!-- github-automation-bot: source=C%C3%A0%20ph%C3%AA/a%3B%60%3C%3E%25~.md; task_id=TASK-١; schema=v1 -->");

    let plan_for = |rows: Vec<Value>, diagnostics: &[Diagnostic]| {
        let issues: Vec<IssueRef> = serde_json::from_value(json!(rows)).unwrap();
        build_plan(
            REPO,
            source,
            &tasks,
            &[Resolved::default()],
            diagnostics,
            Some(IssueSnapshot {
                repo: "OWNER/REPO",
                issues: &issues,
            }),
            50,
        )
        .unwrap()
    };
    let body = format!(
        "Nội dung\r\n \t{} \u{85}\u{2029}",
        task_marker.replace("TASK-", "task-")
    );
    for pr in [
        Value::Null,
        json!({}),
        json!(true),
        json!("PR"),
        json!([1]),
        json!(7),
    ] {
        let plan = plan_for(
            vec![json!({"number": 7, "body": body, "pull_request": pr, "state": "closed"})],
            &[],
        );
        assert_eq!(plan.items()[0].action, Action::Skip);
        assert_eq!(plan.items()[0].issue_number, Some(7));
    }
    let plan = plan_for(
        vec![
            json!({"number": 7, "body": task_marker, "pull_request": {"url": null}}),
            json!({"number": 8, "body": task_marker.replace("%C3", "%c3")}),
            json!({"number": 9, "body": task_marker.replace("TASK-١", "TASK-1")}),
            json!({"number": 10, "body": null}),
        ],
        &[],
    );
    assert_eq!(plan.items()[0].action, Action::Skip);
    assert_eq!(plan.items()[0].issue_number, Some(8));
    for body in [
        task_marker.to_uppercase(),
        task_marker.replace("github", "GitHub"),
        task_marker.replace("task_id", "TASK_ID"),
        task_marker.replace("v1", "V1"),
        task_marker.replace("TASK-", "TASK-"),
        task_marker.replace("source", "ſource"),
    ] {
        let plan = plan_for(vec![json!({"number": 7, "body": body})], &[]);
        assert_eq!(plan.items()[0].action, Action::Skip, "{body}");
    }
    let variant = marker("CA\u{300} PHE\u{302}/a;`<>%~.MD", "task-١");
    let plan = plan_for(vec![json!({"number": 7, "body": variant})], &[]);
    assert_eq!(plan.items()[0].action, Action::Skip);
    for body in [
        format!("```md\n{task_marker}\n```"),
        format!("`{task_marker}`"),
        format!("<!-- {task_marker} -->"),
        format!("{task_marker}\u{2028}Sau"),
        format!("> {task_marker}"),
        format!("{task_marker} thừa"),
    ] {
        let plan = plan_for(vec![json!({"number": 7, "body": body})], &[]);
        assert_eq!(plan.items()[0].action, Action::Block);
        assert!(plan.items()[0].reasons[0].starts_with("FOREIGN_MARKER:"));
    }
    let indented = format!("    {task_marker}");
    let plan = plan_for(vec![json!({"number": 7, "body": indented})], &[]);
    assert_eq!(plan.items()[0].action, Action::Skip);
    let example = format!("`{task_marker}`\n\n{task_marker}");
    let plan = plan_for(vec![json!({"number": 7, "body": example})], &[]);
    assert_eq!(plan.items()[0].action, Action::Block);
    assert!(plan.items()[0].reasons[0].starts_with("DUPLICATE_MARKER:"));
    let rows = vec![
        json!({"number": 9, "body": format!("{task_marker} {task_marker}")}),
        json!({"number": 2, "body": task_marker}),
    ];
    let plan = plan_for(rows.clone(), &[]);
    assert_eq!(
        plan.items()[0].reasons,
        ["DUPLICATE_MARKER: marker trùng ở issue [2, 9]"]
    );
    let plan = plan_for(rows, &[error("BAD_RESPONSE", "Không ổn định".into(), None)]);
    assert_eq!(plan.items()[0].reasons, ["BAD_RESPONSE"]);
}

#[test]
fn body_neutralizes_untrusted_fields_and_preserves_resolved_mentions() {
    let source = "tài`liệu.md";
    let (mut tasks, _) = parse_markdown("## TASK-001: A", source);
    let task = &mut tasks[0];
    task.title = "\t@A/#5 <x> \u{202e}".into();
    task.description = format!(
        "\u{0}\t@a @é #2 #٣ owner/repo#4 https://host ![img] GH-1 abcdef1234567890\n{}",
        marker(source, &task.id)
    );
    task.acceptance_criteria = vec!["a\u{9f}b\u{2069}c @z".into()];
    task.epic = "x\u{200b}y #3".into();
    task.dependencies = vec!["http://x".into(), "q:/p".into()];
    let resolved = Resolved {
        assignees: vec!["dev-one".into()],
        collaborators: vec!["dev-two".into()],
        ..Resolved::default()
    };
    let plan = build_plan(
        REPO,
        source,
        &tasks,
        &[resolved],
        &[],
        Some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap();
    let item = &plan.items()[0];
    assert_eq!(item.title, "`@`A/`#`5 &lt;x>");
    assert_eq!(item.body, concat!(
        "## Mô tả\n \t`@`a @é `#`2 #٣ owner/repo`#`4 https`://`host `!`[img] GH-1 abcdef1234567890\n",
        "&lt;!-- github-automation-bot: source=t%C3%A0i%60li%E1%BB%87u.md; task_id=TASK-001; schema=v1 -->\n\n",
        "## Tiêu chí nghiệm thu\n- [ ] a b c `@`z\n\n",
        "## Phân công\n- Phụ trách: @dev-one\n- Phối hợp: @dev-two\n- Ưu tiên: _(chưa có)_\n\n",
        "## Thông tin thêm\n- Epic: x y `#`3\n- Phụ thuộc: http`://`x, q:/p\n\n",
        "## Nguồn công việc\n- File: `tài'liệu.md`\n- Task ID: `TASK-001`\n\n",
        "<!-- github-automation-bot: source=t%C3%A0i%60li%E1%BB%87u.md; task_id=TASK-001; schema=v1 -->\n"
    ));
    assert_eq!(
        plan.plan_sha256(),
        "8dfe6d1d39103ab86487aa48ea903823a88f171bf947b311d2b022112d4f8f15"
    );
    let json = plan.render_json();
    assert!(json.contains("tài'liệu.md"));
    assert!(json.contains(" \u{005c}t`@`a"));
    assert!(json.contains("\"issue_number\": null"));
    assert!(json.ends_with("}\n"));
}

#[test]
fn markdown_keeps_existing_code_spans_and_isolates_adjacent_references() {
    use pulldown_cmark::{Event, Parser};

    let source = "tasks.md";
    let (mut tasks, _) = parse_markdown("## TASK-1: A", source);
    tasks[0].description = concat!(
        "`@alice #123 https://x`@outside ",
        "``GH-10 deadbee ` ![img](https://x)`` ",
        "gh-20 0123456789ABCDEF0123456789ABCDEF01234567 deadbee ",
        "xGH-30 abc123 deadbeefxyz \\#5 `chưa đóng @last",
    )
    .into();

    let plan = build_plan(
        REPO,
        source,
        &tasks,
        &[Resolved::default()],
        &[],
        Some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap();

    let body = &plan.items()[0].body;
    let spans: Vec<_> = Parser::new(body)
        .filter_map(|event| match event {
            Event::Code(code) => Some(code.into_string()),
            _ => None,
        })
        .collect();
    assert_eq!(
        spans,
        [
            "@alice #123 https://x",
            "GH-10 deadbee ` ![img](https://x)",
            "tasks.md",
            "TASK-1",
        ]
    );
    assert!(body.contains("xGH-30 abc123 deadbeefxyz "));
}

#[test]
fn marker_scope_uses_canonical_casefold_and_preserves_task_boundaries() {
    let source = "Cà Straße.md";
    let (tasks, _) = parse_markdown("## TASK-1: A", source);
    for (repo, id, action) in [
        ("OWNER/REPO", "task-1", Action::Skip),
        (REPO, "TASK-10", Action::Create),
        ("owner/other", "TASK-1", Action::Block),
    ] {
        let issues = [IssueRef {
            number: 7,
            body: Some(marker("CA\u{300} STRASSE.MD", id)),
            pull_request: Value::Null,
        }];
        let plan = build_plan(
            REPO,
            source,
            &tasks,
            &[Resolved::default()],
            &[],
            Some(IssueSnapshot {
                repo,
                issues: &issues,
            }),
            50,
        )
        .unwrap();
        let item = &plan.items()[0];
        assert_eq!(item.action, action);
        if action == Action::Block {
            assert!(item.reasons[0].starts_with("FOREIGN_MARKER:"));
        }
    }
}

#[test]
fn planner_fails_closed_for_incomplete_scope_or_invalid_input() {
    let source = "tasks.md";
    let (tasks, _) = parse_markdown("## TASK-1: A", source);
    let resolved = [Resolved::default()];
    let invalid = [IssueRef {
        number: 0,
        body: None,
        pull_request: Value::Null,
    }];
    for (snapshot, reason) in [
        (None, "ISSUES_UNKNOWN"),
        (
            Some(IssueSnapshot {
                repo: "owner/other",
                issues: &[],
            }),
            "ISSUES_UNKNOWN",
        ),
        (
            Some(IssueSnapshot {
                repo: REPO,
                issues: &invalid,
            }),
            "BAD_RESPONSE",
        ),
    ] {
        let plan = build_plan(REPO, source, &tasks, &resolved, &[], snapshot, 50).unwrap();
        let item = &plan.items()[0];
        assert_eq!(item.action, Action::Block);
        assert_eq!(item.reasons, [reason]);
        assert!(item.body.is_empty() && item.assignees.is_empty() && item.labels.is_empty());
    }
    assert!(build_plan(REPO, source, &tasks, &resolved, &[], None, 0).is_err());
    assert!(build_plan(REPO, source, &tasks, &[], &[], None, 50).is_err());
    assert!(build_plan(REPO, "other.md", &tasks, &resolved, &[], None, 50).is_err());
    let bad_source = "tasks.md\n<!-- note -->";
    let (tasks, _) = parse_markdown("## TASK-1: A", bad_source);
    assert!(build_plan(REPO, bad_source, &tasks, &resolved, &[], None, 50).is_err());

    let (tasks, _) = parse_markdown("## TASK-1: A", source);
    let mut resolved = [Resolved {
        assignees: (1..=11).map(|n| format!("dev-{n}")).collect(),
        diagnostics: vec![error(
            "UNKNOWN_MEMBER",
            "TV99".into(),
            Some("TASK-1".into()),
        )],
        ..Resolved::default()
    }];
    resolved[0].assignees.push("DEV-1".into());
    let github = [error(
        "LABEL_MISSING",
        "nhãn lạ".into(),
        Some("TASK-1".into()),
    )];
    let plan = build_plan(REPO, source, &tasks, &resolved, &github, None, 50).unwrap();
    assert_eq!(
        plan.items()[0].reasons,
        [
            "UNKNOWN_MEMBER: TV99",
            "TOO_MANY_ASSIGNEES: Mỗi issue có tối đa 10 người phụ trách.",
            "LABEL_MISSING: nhãn lạ",
            "ISSUES_UNKNOWN",
        ]
    );
}

#[test]
fn mention_after_closed_span_matches_python_code_81() {
    let source = "cà phê/a ;%.md";
    let (tasks, _) = parse_markdown("## TASK-1: Việc\n### Mô tả\nx x `plain` @foo)", source);
    let plan = build_plan(
        REPO,
        source,
        &tasks,
        &[Resolved::default()],
        &[],
        Some(IssueSnapshot {
            repo: REPO,
            issues: &[],
        }),
        50,
    )
    .unwrap();
    assert!(plan.items()[0].body.contains("x x `plain` `@`foo)"));
    assert_eq!(
        plan.plan_sha256(),
        "738a7253249dc525838ca7fc130204b6a3834cbfb3de3653d29f306ac97ac7c5"
    );
}
