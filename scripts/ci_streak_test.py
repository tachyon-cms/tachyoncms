#!/usr/bin/env python3
"""Tests for ci-streak.sh."""
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "ci-streak.sh"


def run(*runs):
    """Each run is (conclusion, run_attempt), newest first; split across two pages."""
    runs = [{"conclusion": c, "run_attempt": a} for c, a in runs]
    half = len(runs) // 2
    pages = [{"workflow_runs": runs[:half]}, {"workflow_runs": runs[half:]}]
    with tempfile.TemporaryDirectory() as d:
        f = Path(d) / "runs.json"
        f.write_text("\n".join(json.dumps(p) for p in pages))
        r = subprocess.run(["bash", str(SCRIPT), "--json", str(f)], capture_output=True, text=True)
    return r.stdout.strip(), r.returncode


OK = ("success", 1)


class Streak(unittest.TestCase):
    def test_counts_first_attempt_greens_newest_first(self):
        self.assertEqual(run(OK, OK, OK, ("failure", 1), OK), ("streak: 3", 1))

    def test_a_rerun_green_breaks_the_streak(self):
        self.assertEqual(run(OK, ("success", 2), OK), ("streak: 1", 1))

    def test_cancelled_runs_are_skipped(self):
        self.assertEqual(run(OK, ("cancelled", 1), OK), ("streak: 2", 1))

    def test_in_progress_runs_are_skipped(self):
        self.assertEqual(run(OK, (None, 1), OK), ("streak: 2", 1))

    def test_an_empty_list_is_zero(self):
        self.assertEqual(run(), ("streak: 0", 1))

    def test_ten_greens_and_nothing_else_is_ten(self):
        self.assertEqual(run(*[OK] * 10), ("streak: 10", 1))

    def test_json_without_a_file_prints_usage(self):
        r = subprocess.run(["bash", str(SCRIPT), "--json"], capture_output=True, text=True)
        self.assertEqual((r.returncode, r.stdout), (2, ""))
        self.assertIn("usage: ci-streak.sh [--json FILE]", r.stderr)

    def test_fifty_exits_zero(self):
        self.assertEqual(run(*[OK] * 50), ("streak: 50", 0))


if __name__ == "__main__":
    unittest.main()
