use std::{fs, process::Command};

// Không đặt token thật: mọi ca dừng trước khi gọi mạng.
#[test]
fn sync_fails_closed_before_network_and_writes_nothing() {
    let root = std::env::temp_dir().join(format!("github-bot-m4a-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("ok.md"), "## TASK-1: A\n- Phụ trách: An\n").unwrap();
    fs::write(root.join("bad.md"), "## TASK-1: A\n## TASK-1: B\n").unwrap();
    fs::write(
        root.join("members.yaml"),
        "members:\n  TV01: {display_name: An, github: dev-one}",
    )
    .unwrap();
    let run = |input: &str, expected: i32, needle: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_github-bot"))
            .current_dir(&root)
            .args([
                "issues",
                "sync",
                "--input",
                input,
                "--members",
                "members.yaml",
                "--repo",
                "owner/repo",
                "--output-dir",
                "out",
            ])
            .env("GITHUB_TOKEN", "")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(expected), "{text}");
        assert!(text.contains(needle), "{text}");
        assert!(
            !root.join("out").exists(),
            "không được tạo artifact: {text}"
        );
    };
    run("ok.md", 2, "NO_TOKEN");
    run("bad.md", 1, "DUPLICATE_ID");
    run("../ok.md", 2, "OUTSIDE_WORKSPACE");
    fs::remove_dir_all(root).unwrap();
}
