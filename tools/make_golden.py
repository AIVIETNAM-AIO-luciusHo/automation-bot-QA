"""Sinh chuẩn đối chiếu Python R0 bằng GitHub giả trong bộ nhớ."""

import argparse
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

import httpx

from github_bot.github.client import GitHubClient, GitHubError
from github_bot.github.validator import validate_against_github
from github_bot.identities.resolver import MembersError, load_members, resolve_task
from github_bot.markdown.loader import load_markdown
from github_bot.markdown.parsers import parse_markdown
from github_bot.models import Diagnostic
from github_bot.planning.planner import build_plan, render_md

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests/unit"))
from fake_github import FakeGitHub, assert_requests_safe, make_issue

REPO = "owner/repo"
SOURCE = "tasks.md"
MEMBERS = "members.yaml"
FAKE_TOKEN = "golden-offline"


def run_case(case, workspace: Path) -> dict:
    source_path = workspace / case.get("source_file", SOURCE)
    source_path.parent.mkdir(parents=True, exist_ok=True)
    source_path.write_bytes(case["markdown"].encode("utf-8"))
    (workspace / MEMBERS).write_bytes(case["members_yaml"].encode("utf-8"))
    text, source = load_markdown(source_path.relative_to(workspace), workspace)
    parsed = parse_markdown(text, source)
    diagnostics = list(parsed.diagnostics)
    plan = None
    try:
        directory = load_members(MEMBERS, workspace)
    except MembersError:
        # CLI từ chối cả file. CLI chỉ có thông báo, nên snapshot dùng mã ở cấp ca.
        diagnostics.append(Diagnostic(level="error", code="MEMBERS_ERROR", message=""))
    else:
        if not parsed.errors:
            resolved = [resolve_task(task, directory) for task in parsed.tasks]
            for result in resolved:
                diagnostics.extend(
                    d.model_copy(update={"task_id": result.task_id}) for d in result.diagnostics
                )
            issues = [
                make_issue(row["number"], row["body"], state=row.get("state", "open"))
                | ({"pull_request": row["pull_request"]} if "pull_request" in row else {})
                for row in case.get("issues", [])
            ]
            fake = FakeGitHub(
                issues=issues, repo_status=case.get("repo_status", 200), repo_body=case.get("repo_body")
            )
            client = GitHubClient(token=FAKE_TOKEN, transport=httpx.MockTransport(fake))
            try:
                github_diagnostics = validate_against_github(client, REPO, parsed.tasks, resolved)
                refs = None
                if not any(d.task_id is None for d in github_diagnostics):
                    try:
                        refs = client.list_issues(*REPO.split("/"))
                    except GitHubError as error:
                        github_diagnostics.append(
                            Diagnostic(level="error", code=error.code, message=error.message)
                        )
                diagnostics.extend(github_diagnostics)
                plan = build_plan(REPO, source, parsed.tasks, resolved, github_diagnostics, refs)
            finally:
                client.close()
            assert_requests_safe(fake, token=FAKE_TOKEN)

    return {
        "name": case["name"],
        "tasks": [task.model_dump(mode="json") for task in parsed.tasks],
        "diagnostics": [
            d.model_dump(include={"code", "line", "level", "task_id"}) for d in diagnostics
        ],
        "plan": plan.model_dump(mode="json") if plan is not None else None,
        "preview_md": render_md(plan) if plan is not None else None,
        "status": "BLOCK" if plan is None or any(i.action == "BLOCK" for i in plan.items) else "OK",
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "golden/expected.json")
    args = parser.parse_args()
    cases = json.loads((ROOT / "golden/cases.json").read_text(encoding="utf-8"))
    with TemporaryDirectory() as directory:
        expected = [run_case(case, Path(directory)) for case in cases]
    args.output.write_bytes(
        (json.dumps(expected, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode("utf-8")
    )


if __name__ == "__main__":
    main()
