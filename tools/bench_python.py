"""Đo issues plan với dữ liệu tổng hợp và GitHub giả, không dùng mạng."""

import io
import json
import os
import platform
import sys
from contextlib import redirect_stdout
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter, sleep
from unittest.mock import patch

import httpx
from make_golden import FAKE_TOKEN, MEMBERS, REPO, ROOT, SOURCE, FakeGitHub, assert_requests_safe

from github_bot.cli import main

REPEATS = 7


def main_benchmark() -> None:
    members = json.loads((ROOT / "golden/cases.json").read_text(encoding="utf-8"))[0]["members_yaml"]
    print(f"{platform.platform()} | {platform.python_implementation()} {platform.python_version()}")
    with TemporaryDirectory() as directory, patch.dict(os.environ, GITHUB_TOKEN=FAKE_TOKEN):
        workspace = Path(directory)
        (workspace / MEMBERS).write_text(members, encoding="utf-8")
        for size in (10, 100, 1000):
            (workspace / SOURCE).write_text(
                "".join(
                    f"## TASK-{i:04}: Công việc {i}\n- Phụ trách: TV01\n- Nhãn: backend\n\n"
                    for i in range(1, size + 1)
                ),
                encoding="utf-8",
            )
            argv = [
                "issues", "plan", "--workspace", directory, "--input", SOURCE, "--members", MEMBERS,
                "--repo", REPO, "--output-dir", "preview", "--max-tasks", str(size),
            ]
            samples = []
            for _ in range(REPEATS + 1):
                fake = FakeGitHub()
                with redirect_stdout(io.StringIO()) as stdout:
                    start = perf_counter()
                    status = main(argv, transport=httpx.MockTransport(fake))
                    samples.append((perf_counter() - start) * 1000)
                assert status == 0, stdout.getvalue()
                assert_requests_safe(fake, token=FAKE_TOKEN)
                plan = json.loads((workspace / "preview/plan.json").read_text(encoding="utf-8"))
                assert len(plan["items"]) == size
                assert all(item["action"] == "CREATE" for item in plan["items"])
            measured = samples[1:]
            print(
                f"{size:4} task | trung vị {median(measured):.3f} ms | "
                f"min {min(measured):.3f} ms | max {max(measured):.3f} ms"
            )


def benchmark_reads() -> None:
    from make_golden import GitHubClient, parse_markdown, validate_against_github

    from github_bot.identities.resolver import load_members, resolve_task

    print(platform.python_version(), "task login ms")
    with TemporaryDirectory() as directory:
        workspace = Path(directory)
        (workspace / MEMBERS).write_text(
            "members:\n  TV01: {display_name: An, github: dev-0}", encoding="utf-8"
        )
        members = load_members(MEMBERS, workspace)
        for size in (10, 100, 1000):
            tasks = parse_markdown("".join(
                f"## TASK-{i+1}: A\n- Phụ trách: TV01\n- Nhãn: backend\n\n"
                for i in range(size)
            ), SOURCE).tasks
            assert len(tasks) == size
            for count in (1, 5, 20):
                names = [f"dev-{i}" for i in range(count)]
                resolved = [resolve_task(t, members).model_copy(update={
                    "assignees": names[i::size] or [names[i % count]]
                }) for i, t in enumerate(tasks)]
                fake = FakeGitHub(assignees=names, override=lambda _: sleep(0.020))
                client = GitHubClient(token=FAKE_TOKEN, transport=httpx.MockTransport(fake))
                try:
                    start = perf_counter()
                    diagnostics = validate_against_github(client, REPO, tasks, resolved)
                    issues = client.list_issues(*REPO.split("/"))
                    elapsed = perf_counter() - start
                    assert not diagnostics and not issues and len(fake.requests) == count + 3
                    assert_requests_safe(fake, token=FAKE_TOKEN)
                    print(size, count, round(elapsed * 1000, 1))
                finally:
                    client.close()


if __name__ == "__main__":
    if sys.argv[1:] == ["--reads"]:
        benchmark_reads()
    else:
        main_benchmark()
