"""Đo issues plan với dữ liệu tổng hợp và GitHub giả, không dùng mạng."""

import io
import json
import os
import platform
from contextlib import redirect_stdout
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter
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


if __name__ == "__main__":
    main_benchmark()
