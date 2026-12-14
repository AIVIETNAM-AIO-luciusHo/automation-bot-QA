use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::Value;

use super::*;

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "github-bot-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn read(&self, path: &str) -> Result<String, LoadError> {
        read_markdown(&self.0, Path::new(path))
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        fs::write(self.0.join(path), bytes).unwrap();
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
fn rejects_path_escape() {
    let workspace = TempWorkspace::new();
    let outside = workspace.0.with_file_name("outside.md");
    for path in [Path::new("../outside.md"), outside.as_path()] {
        assert!(matches!(
            read_markdown(&workspace.0, path),
            Err(LoadError::OutsideWorkspace)
        ));
    }
}

#[cfg(unix)]
#[test]
fn rejects_external_symlink() {
    let workspace = TempWorkspace::new();
    let outside = TempWorkspace::new();
    outside.write("target.md", b"ngoai workspace");
    std::os::unix::fs::symlink(outside.0.join("target.md"), workspace.0.join("link.md")).unwrap();
    std::os::unix::fs::symlink(&outside.0, workspace.0.join("directory")).unwrap();
    for path in ["link.md", "directory/target.md"] {
        assert!(matches!(
            workspace.read(path),
            Err(LoadError::OutsideWorkspace)
        ));
    }

    workspace.write("inside.md", b"Markdown");
    std::os::unix::fs::symlink("inside.md", workspace.0.join("inside-link.md")).unwrap();
    assert_eq!(workspace.read("inside-link.md").unwrap(), "Markdown");
}

#[test]
fn enforces_byte_limit() {
    let workspace = TempWorkspace::new();
    let file = File::create(workspace.0.join("tasks.md")).unwrap();
    file.set_len(MAX_BYTES).unwrap();
    assert_eq!(workspace.read("tasks.md").unwrap().len() as u64, MAX_BYTES);
    file.set_len(MAX_BYTES + 1).unwrap();
    assert!(matches!(
        workspace.read("tasks.md"),
        Err(LoadError::TooLarge)
    ));
}

#[test]
fn rejects_invalid_utf8() {
    let workspace = TempWorkspace::new();
    workspace.write("tasks.md", b"\xef\xbb\xbf\xff");
    assert!(matches!(
        workspace.read("tasks.md"),
        Err(LoadError::InvalidUtf8)
    ));
}

#[test]
fn normalizes_bom_and_line_endings() {
    let workspace = TempWorkspace::new();
    workspace.write(
        "tasks.md",
        "\u{feff}Mô tả\r\nDòng hai\r\u{feff}Dòng ba\n".as_bytes(),
    );
    assert_eq!(
        workspace.read("tasks.md").unwrap(),
        "Mô tả\nDòng hai\n\u{feff}Dòng ba\n"
    );
}

#[test]
fn golden_models_round_trip() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../../golden/expected.json")).unwrap();
    for case in cases {
        let tasks: Vec<Task> = serde_json::from_value(case["tasks"].clone()).unwrap();
        let diagnostics: Vec<Diagnostic> =
            serde_json::from_value(case["diagnostics"].clone()).unwrap();

        // Struct khai báo theo thứ tự khóa của hợp đồng; Value cũng sắp xếp khóa.
        for (key, actual) in [
            ("tasks", serde_json::to_vec(&tasks).unwrap()),
            ("diagnostics", serde_json::to_vec(&diagnostics).unwrap()),
        ] {
            assert_eq!(
                actual,
                serde_json::to_vec(&case[key]).unwrap(),
                "{} {key}",
                case["name"]
            );
        }
    }
}

#[test]
fn members_file_is_bounded_and_stays_in_workspace() {
    let workspace = TempWorkspace::new();
    let load = |path: &str| load_members(&workspace.0, Path::new(path));
    assert!(matches!(load(""), Err(MembersError::EmptyPath)));
    assert!(matches!(load("../members.yaml"), Err(MembersError::File)));
    assert!(matches!(load("missing.yaml"), Err(MembersError::File)));

    let text = "\u{feff}members:\r\n  TV01: {display_name: An, github: dev-one}\r\n";
    workspace.write("members.YML", text.as_bytes());
    assert_eq!(
        load("members.YML").unwrap().resolve_ref("An"),
        Ok("dev-one")
    );
    workspace.write("members.md", text.as_bytes());
    assert!(matches!(load("members.md"), Err(MembersError::File)));
    workspace.write("members.yaml", b"\xff");
    assert!(matches!(
        load("members.yaml"),
        Err(MembersError::InvalidUtf8)
    ));
    File::create(workspace.0.join("members.yaml"))
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert!(matches!(load("members.yaml"), Err(MembersError::TooLarge)));

    #[cfg(unix)]
    {
        let outside = TempWorkspace::new();
        outside.write("external.yaml", text.as_bytes());
        std::os::unix::fs::symlink(
            outside.0.join("external.yaml"),
            workspace.0.join("external.yaml"),
        )
        .unwrap();
        assert!(matches!(load("external.yaml"), Err(MembersError::File)));
    }
}
