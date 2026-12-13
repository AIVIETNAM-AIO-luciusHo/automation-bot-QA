use github_bot_core::{
    parse_markdown, resolve_task, Directory, MembersError, ReferenceError, Task,
};
use serde_json::{json, Value};

const MEMBERS: &str = "members:
  TV01: {display_name: Nguyễn An, github: Dev-One, aliases: [Straße, An]}
  TV02: {display_name: Bình, github: Dev-Two}
";

#[test]
fn members_golden() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../../golden/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("../../../../golden/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    let mut resolved_tasks = 0;
    for (case, expected) in cases.iter().zip(expected) {
        let name = case["name"].as_str().unwrap();
        assert_eq!(name, expected["name"]);
        let diagnostics = expected["diagnostics"].as_array().unwrap();
        let expected_identity: Vec<_> = diagnostics
            .iter()
            .filter(|d| {
                matches!(
                    d["code"].as_str().unwrap(),
                    "MEMBERS_ERROR"
                        | "NO_ASSIGNEE"
                        | "UNKNOWN_MEMBER"
                        | "UNKNOWN_LOGIN"
                        | "INVALID_LOGIN"
                        | "LOGIN_CONFLICT"
                )
            })
            .cloned()
            .collect();

        let directory = Directory::from_text(case["members_yaml"].as_str().unwrap());
        let mut identity = Vec::new();
        match directory {
            Err(error) => {
                identity.push(
                    json!({"code": error.code(), "level": "error", "line": null, "task_id": null}),
                );
                assert_eq!(expected["status"], "BLOCK", "{name}");
                assert!(expected["plan"].is_null(), "{name}");
            }
            Ok(directory) => {
                // Dùng đầu ra parser đã lưu để đối chiếu riêng R3, kể cả các ca parser R2 có sai khác.
                if let Some(items) = expected["plan"]["items"].as_array() {
                    let tasks: Vec<Task> =
                        serde_json::from_value(expected["tasks"].clone()).unwrap();
                    assert_eq!(tasks.len(), items.len(), "{name}");
                    for (task, item) in tasks.iter().zip(items) {
                        assert_eq!(task.id, item["task_id"], "{name}");
                        let result = resolve_task(task, &directory, false);
                        if result.blocked() {
                            assert_eq!(item["action"], "BLOCK", "{name}");
                            assert!(
                                result.assignees.is_empty() && result.collaborators.is_empty(),
                                "{name}"
                            );
                        }
                        // Các bước sau resolver có thể BLOCK và xóa assignees trong plan.
                        if result.blocked() || item["action"] != "BLOCK" {
                            assert_eq!(json!(result.assignees), item["assignees"], "{name}");
                        }
                        identity.extend(result.diagnostics.iter().map(|d| json!({
                            "code": d.code, "level": d.level, "line": d.line, "task_id": d.task_id
                        })));
                        resolved_tasks += 1;
                    }
                }
            }
        }
        assert_eq!(identity, expected_identity, "{name}");
    }
    println!(
        "{} ca khớp, 0 ca allowlist, {resolved_tasks} task được phân giải",
        cases.len()
    );
}

#[test]
fn rejects_unsafe_yaml() {
    use MembersError::*;
    let deep_flow = format!("extra: {}x{}\n{MEMBERS}", "[".repeat(100), "]".repeat(100));
    let deep_block = format!("{MEMBERS}extra:\n{}x\n", "- ".repeat(100));
    let large = "x".repeat(1_000_001);
    let hidden_duplicate = format!("{MEMBERS}\0members: {{}}");
    for (text, expected) in [
        ("members: {}\n'members': {}", DuplicateKey),
        ("members: {TV01: {}, TV01: {}}", DuplicateKey),
        (
            "members: {TV01: {github: one, 'github': two}}",
            DuplicateKey,
        ),
        ("members: &dir {}", AnchorOrAlias),
        ("members: {TV01: {github: &login one}}", AnchorOrAlias),
        ("members: {TV01: {aliases: &names [A]}}", AnchorOrAlias),
        ("members: &dir {TV01: *dir}", AnchorOrAlias),
        ("members: *missing", Yaml),
        ("members: {TV01: {<<: {github: one}}}", Schema),
        ("members: !unknown {}", Yaml),
        ("members: [", Yaml),
        ("---\nmembers: {}\n---\nmembers: {}", Yaml),
        ("members: {}", Schema),
        (
            "members: {TV٠١: {display_name: An, github: one}}",
            InvalidId,
        ),
        (&deep_flow, TooDeep),
        (&deep_block, TooDeep),
        (&large, TooLarge),
        (&hidden_duplicate, Yaml),
    ] {
        let error = Directory::from_text(text).unwrap_err();
        assert_eq!(error.code(), "MEMBERS_ERROR");
        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&expected),
            "{error:?}"
        );
    }
}

#[test]
fn yaml_unicode_line_breaks_end_comments() {
    for separator in ['\u{85}', '\u{2028}', '\u{2029}'] {
        let prefix = format!(
            "members:\n  TV01:\n    display_name: An\n    github: one # comment{separator}"
        );
        let error = Directory::from_text(&format!("{prefix}    github: two\n")).unwrap_err();
        assert!(matches!(error, MembersError::DuplicateKey));
        assert_eq!(error.code(), "MEMBERS_ERROR");

        let directory = Directory::from_text(&format!("{prefix}    aliases: [Other]\n")).unwrap();
        assert_eq!(directory.resolve_ref("Other"), Ok("one"));
    }
}

#[test]
fn accepts_yaml_string_logins_and_folds_bare_login_references() {
    let text = "members:
  TV01: {display_name: An, github: '0o12'}
  TV02: {display_name: Bình, github: '1e3'}
  TV03: {display_name: Chi, github: 'yEs'}
  TV04: {display_name: Dũng, github: !!str Kdev}
  TV05: {display_name: Hà, github: sdev}
  TV06: {display_name: Minh, github: !!str '123'}
";
    let directory = Directory::from_text(text).unwrap();
    for (reference, login) in [
        ("An", "0o12"),
        ("Bình", "1e3"),
        ("Chi", "yEs"),
        ("Kdev", "Kdev"),
        ("ſdev", "sdev"),
        ("Minh", "123"),
    ] {
        assert_eq!(directory.resolve_ref(reference), Ok(login), "{reference}");
    }
    assert_eq!(
        directory.resolve_ref("@Kdev"),
        Err(ReferenceError::InvalidLogin)
    );
    let conflict = format!("{text}  TV07: {{display_name: Other, github: other, aliases: [ſdev]}}");
    assert!(matches!(
        Directory::from_text(&conflict),
        Err(MembersError::Ambiguous)
    ));
}

#[test]
fn rejects_implicit_types_in_every_identity_field() {
    for value in [
        "0b101",
        "0xFFFFFFFFFFFFFFFF",
        "0o7",
        "012",
        "1_000",
        "1:30",
        "yes",
        "NO",
        "on",
        "oFf",
        "y",
        "N",
        "TRUE",
        "False",
        "~",
        "NuLl",
        "1e3",
        "-1.5e-3",
        ".inf",
        "+.INF",
        ".nan",
        "1:30.5",
        "2026-01-01",
        "2026-1-1T2:30:00Z",
        "<<",
        "=",
    ] {
        for yaml in [
            format!("members: {{TV01: {{display_name: An, github: {value}}}}}"),
            format!("members: {{TV01: {{display_name: {value}, github: one}}}}"),
            format!("members: {{TV01: {{display_name: An, github: one, aliases: [{value}]}}}}"),
            format!("members: {{{value}: {{display_name: An, github: one}}}}"),
        ] {
            assert_eq!(
                Directory::from_text(&yaml).unwrap_err().code(),
                "MEMBERS_ERROR",
                "{yaml}"
            );
        }

        let yaml = format!("members: {{'TV01': {{display_name: '{value}', github: 'one', aliases: [\"{value}\"]}}}}");
        let directory = Directory::from_text(&yaml).unwrap();
        assert_eq!(directory.resolve_ref(value), Ok("one"), "{value}");

        if value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            let yaml = format!("members: {{TV01: {{display_name: An, github: '{value}'}}}}");
            assert_eq!(
                Directory::from_text(&yaml).unwrap().resolve_ref("TV01"),
                Ok(value)
            );
        }
    }
    for yaml in [
        "members:\n  TV01: {display_name: An, github: }",
        "members:\n  TV01: {display_name: , github: one}",
        "members:\n  TV01: {display_name: An, github: !!str 0b101}",
        "members:\n  TV01:\n    display_name: An\n    github: |-\n      0b101",
        "members:\n  TV01:\n    display_name: >-\n      An\n    github: one",
    ] {
        assert_eq!(
            Directory::from_text(yaml).unwrap_err().code(),
            "MEMBERS_ERROR"
        );
    }
}

#[test]
fn rejects_control_characters_in_yaml_scalars() {
    for value in [
        "A\tB",
        r#""A\tB""#,
        r#""A\nB""#,
        r#""A\rB""#,
        r#""A\0B""#,
        r#""A\u2028B""#,
        r#""A\u202eB""#,
        r#""A\u2066B""#,
    ] {
        for yaml in [
            format!("members: {{TV01: {{display_name: An, github: {value}}}}}"),
            format!("members: {{TV01: {{display_name: {value}, github: one}}}}"),
            format!("members: {{TV01: {{display_name: An, github: one, aliases: [{value}]}}}}"),
            format!("members: {{{value}: {{display_name: An, github: one}}}}"),
            format!("{MEMBERS}extra: {value}"),
        ] {
            assert_eq!(
                Directory::from_text(&yaml).unwrap_err().code(),
                "MEMBERS_ERROR",
                "{yaml:?}"
            );
        }
    }
}

#[test]
fn rejects_invalid_logins() {
    for login in [
        r#""""#,
        r#"" dev ""#,
        "-dev",
        "dev-",
        "a--b",
        "a_b",
        "đev",
        "true",
        "yes",
        "0x1e",
        "123",
        "2025-01-01",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        let text = format!("members: {{TV01: {{display_name: An, github: {login}}}}}");
        assert!(
            matches!(Directory::from_text(&text), Err(MembersError::InvalidLogin)),
            "{login}"
        );
    }
}

#[test]
fn rejects_blank_and_ambiguous_names() {
    for alias in [r#""""#, r#"" \u00a0 ""#] {
        let text =
            format!("members: {{TV01: {{display_name: An, github: one, aliases: [{alias}]}}}}");
        assert!(matches!(
            Directory::from_text(&text),
            Err(MembersError::BlankName)
        ));
    }
    for row in [
        "TV03: {display_name: Other, github: three, aliases: [NGUYE\u{302}\u{303}N AN]}",
        "TV03: {display_name: Other, github: three, aliases: [STRASSE]}",
        "TV03: {display_name: Other, github: three, aliases: [DEV-ONE]}",
        "TV03: {display_name: Other, github: three, aliases: ['@DEV-ONE']}",
        "TV03: {display_name: Other, github: AN}",
        "TV03: {display_name: Other, github: DEV-ONE}",
        "TV03: {display_name: TV01, github: three}",
        "tv01: {display_name: Other, github: three}",
    ] {
        let text = format!("{MEMBERS}  {row}\n");
        assert!(
            matches!(Directory::from_text(&text), Err(MembersError::Ambiguous)),
            "{row}"
        );
    }
}

#[test]
fn resolves_exact_references_and_blocks_the_whole_task() {
    let directory = Directory::from_text(MEMBERS).unwrap();
    for reference in [
        "tv01",
        "@DEV-ONE",
        "Dev-One",
        "An",
        "STRASSE",
        "NGUYE\u{302}\u{303}N\u{a0}  an",
    ] {
        assert_eq!(
            directory.resolve_ref(reference),
            Ok("Dev-One"),
            "{reference}"
        );
    }
    for reference in ["Nguyen An", "Nguyễn Anh", "TV1", "dev-on", "An\t", "TV01\n"] {
        assert_eq!(
            directory.resolve_ref(reference),
            Err(ReferenceError::UnknownMember)
        );
    }
    for reference in [
        "@dev-one\n",
        "@dev-one\u{202e}",
        "@dev-one\u{2028}",
        "@dev-one\t",
    ] {
        assert_eq!(
            directory.resolve_ref(reference),
            Err(ReferenceError::InvalidLogin)
        );
    }
    assert_eq!(
        directory.resolve_ref("@An"),
        Err(ReferenceError::UnknownLogin)
    );

    let (mut tasks, diagnostics) = parse_markdown(
        "## TASK-1: Kiểm tra\n- Phụ trách: An, TV01\n- Hỗ trợ: Bình, TV02\n- GitHub: @dev-one",
        "tasks.md",
    );
    assert!(diagnostics.is_empty());
    let task = &mut tasks[0];
    let result = resolve_task(task, &directory, false);
    assert_eq!(result.assignees, ["Dev-One"]);
    assert_eq!(result.collaborators, ["Dev-Two"]);
    assert_eq!(
        resolve_task(task, &directory, true).assignees,
        ["Dev-One", "Dev-Two"]
    );

    task.github.push("dev-two".into());
    task.collaborators.push("TV99".into());
    let result = resolve_task(task, &directory, true);
    assert!(result.blocked());
    assert!(result.assignees.is_empty() && result.collaborators.is_empty());
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect::<Vec<_>>(),
        ["UNKNOWN_MEMBER", "LOGIN_CONFLICT"]
    );
    assert!(result.diagnostics.iter().all(|d| d
        .message
        .as_ref()
        .is_some_and(|message| !message.is_empty())));
}
