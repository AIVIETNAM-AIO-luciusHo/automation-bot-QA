import subprocess
import sys
from pathlib import Path


def test_python_output_matches_rust_golden(tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    output = tmp_path / "expected.json"
    subprocess.run(
        [sys.executable, str(root / "tools/make_golden.py"), "--output", str(output)],
        check=True,
    )
    assert output.read_bytes() == (root / "golden/expected.json").read_bytes()
