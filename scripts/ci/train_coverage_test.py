"""Exercise coverage selection without GitHub credentials or a network."""

import unittest

from train_coverage import verified_run

REPO = "owner/engine"
HEAD, BEFORE, MERGE, TREE = (digit * 40 for digit in "abcd")


class CoverageTests(unittest.TestCase):
    """Only positive, complete GitHub records may suppress expensive checks."""

    def setUp(self) -> None:
        self.env = {
            "GITHUB_EVENT_NAME": "push",
            "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_SHA": MERGE,
            "GITHUB_REPOSITORY": REPO,
        }
        self.event = {
            "before": BEFORE, "after": MERGE, "ref": "refs/heads/main",
            "forced": False, "created": False, "deleted": False,
        }
        self.pr = {
            "number": 42, "state": "closed", "merged_at": "2026-01-01T00:00:00Z",
            "merge_commit_sha": MERGE,
            "head": {"sha": HEAD, "ref": "train/v1", "repo": {"full_name": REPO}},
            "base": {"sha": BEFORE, "ref": "main", "repo": {"full_name": REPO}},
        }
        self.run = {
            "id": 123, "path": ".github/workflows/ci.yml", "event": "pull_request",
            "head_sha": HEAD, "head_branch": "train/v1",
            "head_repository": {"full_name": REPO},
            "status": "completed", "conclusion": "success",
        }
        names = [
            f"Full train proof PR 42 tree {TREE}", "Test count gate", "AppImage (Linux)",
            "App bundle (macOS)", "Workspace tests (Windows)", "Workspace tests (Linux)",
            "Workspace tests (macOS)", "Example tests (desktop-2d)",
            "Example tests (first-project)", "Example tests (native-extension)",
            "Example tests (programmable-world)", "Example tests (moving-entity)",
            "Format and Clippy (Windows)", "Workspace check (Linux)",
            "Portable library compile (WebAssembly)", "Supply chain (cargo-deny)",
        ]
        self.jobs = [{"name": name, "conclusion": "success"} for name in names]
        self.api = {
            f"commits/{MERGE}/pulls?per_page=2": [self.pr],
            f"actions/workflows/ci.yml/runs?event=pull_request&head_sha={HEAD}&per_page=10":
                {"workflow_runs": [self.run]},
            "actions/runs/123/jobs?filter=latest&per_page=100":
                {"total_count": len(names), "jobs": self.jobs},
        }

    def _decision(self, tree: str = TREE) -> int | None:
        return verified_run(self.event, self.env, tree, self.api.__getitem__)

    def test_exact_train(self) -> None:
        self.assertEqual(self._decision(), 123)
        self.assertIsNone(self._decision("e" * 40))

    def test_direct_push_and_ambiguous_commit(self) -> None:
        for prs in ([], [self.pr, self.pr]):
            self.api[f"commits/{MERGE}/pulls?per_page=2"] = prs
            self.assertIsNone(self._decision())

    def test_missing_or_inconsistent_evidence(self) -> None:
        for record, field, value in [
            (self.env, "GITHUB_RUN_ATTEMPT", "2"),
            (self.env, "GITHUB_EVENT_NAME", "pull_request"),
            (self.event, "forced", True),
            (self.pr, "merged_at", None),
            (self.pr, "merge_commit_sha", HEAD),
            (self.pr, "number", 43),
            (self.pr["head"]["repo"], "full_name", "fork/engine"),
            (self.pr["head"], "ref", "feature/example"),
            (self.pr["base"], "ref", "train/v2"),
            (self.pr["base"], "sha", HEAD),
            (self.run, "event", "push"),
            (self.run, "path", ".github/workflows/other.yml"),
            (self.run, "head_sha", MERGE),
            (self.run, "conclusion", "failure"),
            (self.jobs[0], "conclusion", "skipped"),
            (self.jobs[1], "conclusion", "skipped"),
            (self.jobs[0], "name", "unrelated proof"),
            (self.jobs[7], "name", "unrelated matrix entry"),
        ]:
            with self.subTest(field=field, value=value):
                previous = record[field]
                record[field] = value
                self.assertIsNone(self._decision())
                record[field] = previous
        self.jobs.pop()
        self.assertIsNone(self._decision())

    def test_api_unavailable(self) -> None:
        def unavailable(_: str) -> dict:
            raise TimeoutError

        self.assertIsNone(verified_run(self.event, self.env, TREE, unavailable))
        self.api.clear()
        self.assertIsNone(self._decision())


if __name__ == "__main__":
    unittest.main()
