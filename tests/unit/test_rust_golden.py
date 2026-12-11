import json
import re
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
EXPECTED = ROOT / "golden/expected.json"
GOLDEN_CASES = {case["name"]: case for case in json.loads(EXPECTED.read_text(encoding="utf-8"))}


def test_python_output_matches_rust_golden(tmp_path: Path) -> None:
    output = tmp_path / "expected.json"
    subprocess.run(
        [sys.executable, str(ROOT / "tools/make_golden.py"), "--output", str(output)],
        check=True,
    )
    assert output.read_bytes() == EXPECTED.read_bytes()


@pytest.mark.parametrize(
    "relative_path",
    [
        "docs/RUST_CONTRACT.md",
        "docs/RUST_MIGRATION_PLAN.md",
        "docs/automation-upgrade/GAP_ANALYSIS.md",
        "golden/cases.json",
        "golden/expected.json",
    ],
)
def test_r0_artifacts_omit_local_paths_and_calendar_dates(relative_path: str) -> None:
    content = (ROOT / relative_path).read_text(encoding="utf-8")
    assert not re.search(r'(?<![\w./])/(?:tmp|var/tmp|home|mnt|Users|private/tmp)/', content)
    assert not re.search(r"\b[A-Za-z]:[\\/][^\s`\"]", content)
    assert not re.search(r"\b\d{4}-\d{2}-\d{2}\b", content)


@pytest.mark.parametrize(
    ("name", "actions", "issue_numbers", "codes"),
    [
        ("marker-percent-encoded-source", ["SKIP"], [7], []),
        ("marker-case-and-trailing-space", ["SKIP"], [7], []),
        ("mixed-plan-actions", ["SKIP", "CREATE", "BLOCK"], [7, None, None], ["LABEL_MISSING"]),
        ("github-repo-not-found", ["BLOCK"], [None], ["REPO_NOT_FOUND"]),
        ("github-repo-invalid-schema", ["BLOCK"], [None], ["BAD_RESPONSE"]),
        ("marker-on-second-issue-page", ["SKIP"], [101], []),
    ],
)
def test_r0_regression_cases(
    name: str, actions: list[str], issue_numbers: list[int | None], codes: list[str],
) -> None:
    case = GOLDEN_CASES[name]
    items = case["plan"]["items"]
    assert [item["action"] for item in items] == actions
    assert [item["issue_number"] for item in items] == issue_numbers
    assert [diagnostic["code"] for diagnostic in case["diagnostics"]] == codes
    if name == "marker-percent-encoded-source":
        assert items[0]["body"].splitlines()[-1] == (
            "<!-- github-automation-bot: source=docs/Vi%E1%BB%87c%20%231.md; "
            "task_id=TASK-001; schema=v1 -->"
        )
