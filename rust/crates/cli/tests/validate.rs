use std::{fs, process::Command};

#[test]
fn validate_exit_codes_and_no_artifacts() {
    let root = std::env::temp_dir().join(format!("github-bot-r5-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("tasks.md"), "## TASK-1: A\n- Owner: An\n").unwrap();
    fs::write(
        root.join("members.yaml"),
        "members:\n  TV01: {display_name: An, github: dev-one}",
    )
    .unwrap();
    let run = |args: &[&str], token: &str, expected: i32, needle: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_github-bot"))
            .current_dir(&root)
            .args([
                "issues",
                "validate",
                "--input",
                "tasks.md",
                "--members",
                "members.yaml",
            ])
            .args(args)
            .env("GITHUB_TOKEN", token)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!text.contains("fake-private-value"));
        assert_eq!(output.status.code(), Some(expected), "{text}");
        assert!(text.contains(needle), "{text}");
    };
    run(&["--repo", "owner/repo"], "", 0, "0 BLOCK");
    run(
        &["--check-github"],
        "",
        2,
        "LỖI [MISSING_ARGS] --check-github cần --repo OWNER/REPO và --members.",
    );
    run(
        &["--check-github", "--repo", "owner/repo"],
        "",
        2,
        "NO_TOKEN",
    );
    run(
        &["--check-github", "--repo", "owner/.."],
        "fake-private-value",
        1,
        "INVALID_REPO",
    );
    run(&["--token", "fake-private-value"], "", 2, "--token");
    run(&["--base-url", "http://localhost"], "", 2, "--base-url");
    fs::write(root.join("tasks.md"), "## TASK-1: A\n- Owner: Unknown\n").unwrap();
    run(
        &[],
        "",
        1,
        "BLOCK [UNKNOWN_MEMBER] TASK-1: 'Unknown' không có trong danh bạ (không đoán).\n",
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    fs::remove_dir_all(root).unwrap();
}
