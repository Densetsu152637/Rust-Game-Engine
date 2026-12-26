"""Regression checks for the release evidence reader."""

import json
import unittest

from opt_evidence import COUNTERS, METRICS, summarize


def _fixture(count: int = 41) -> dict:
    runs = []
    for index in range(10):
        frames = [
            {"cpu_ns": 100 + index, "sample": dict.fromkeys(COUNTERS) | {"state": tick}}
            for tick in range(count)
        ]
        runs.append({
            "variant": ("Baseline", "Candidate")[index % 2],
            "frames": frames,
            "count": len(frames),
            "peak_resident_bytes": None,
            "peak_gpu_bytes": None,
            **dict.fromkeys(METRICS, 100 + index),
        })
    return {
        "conditions": {
            "device": "test",
            "debug_assertions": False,
            "workload": "sea dragon full, fixed vs adaptive, pose interval 1",
            "seed": 73,
            "resolution": [0, 0],
            "camera": "approach face, orbit to tail and back, retreat",
            "os": "linux",
            "arch": "x86_64",
            "driver": None,
        },
        "runs": runs,
        "baseline": dict.fromkeys(METRICS, [100, 108]),
        "candidate": dict.fromkeys(METRICS, [101, 109]),
    }


class EvidenceTests(unittest.TestCase):
    """Check that malformed runs never become evidence."""

    def test_wrapped_reports_and_ranges(self) -> None:
        """Accept every supported container and preserve both run ranges."""
        report = _fixture()
        for data in (report, [{"report": report}], {"replay": report}):
            text = summarize("opt_boss_lod", json.dumps(data), "test")
            self.assertIn("Baseline | 41 | 100–108", text)
            self.assertIn("Candidate | 41 | 101–109", text)

    def test_bad_results(self) -> None:
        """Reject divergence, missing pairs and fabricated metrics."""
        for field, value in (("count", 1), ("variant", "Baseline"), ("p99_ns", 99)):
            report = _fixture()
            report["runs"][-1][field] = value
            with self.assertRaises(ValueError):
                summarize("opt_boss_lod", json.dumps(report), "test")
        report = _fixture()
        report["runs"][-1]["frames"][-1]["sample"]["state"] = 0
        with self.assertRaises(ValueError):
            summarize("opt_boss_lod", json.dumps(report), "test")
        report["runs"].pop()
        with self.assertRaises(ValueError):
            summarize("opt_boss_lod", json.dumps(report), "test")

    def test_per_line_reports(self) -> None:
        """Validate multiple scenarios printed separately by a workload."""
        reports = []
        for size in (10000, 60000):
            report = _fixture(6)
            report["conditions"].update(
                workload=f"16x16 weighted grid, door edits, two goals, {size} agents",
                seed=147,
                camera="none",
            )
            reports.append(json.dumps({"report": report}))
        text = summarize("opt_flow_fields", "\n".join(reports), "test")
        self.assertEqual(text.count("| Candidate |"), 2)

    def test_conditions_are_required(self) -> None:
        """Reject a missing field even when its required value is null."""
        for field in _fixture()["conditions"]:
            report = _fixture()
            del report["conditions"][field]
            with self.subTest(field=field), self.assertRaises(ValueError):
                summarize("opt_boss_lod", json.dumps(report), "test")

    def test_boss_invocation(self) -> None:
        """Smoke, unrelated and opposite-rate scenarios cannot stand in for a run."""
        report = _fixture()
        full = json.dumps(report)
        report["conditions"]["workload"] = "sea dragon full, fixed vs adaptive, pose interval 2"
        half = json.dumps(report)
        self.assertIn("interval 2", summarize("opt_boss_lod-half-rate", half, "test"))
        with self.assertRaises(ValueError):
            summarize("opt_boss_lod-half-rate", full, "test")
        for wrong in (half, full.replace("dragon full", "dragon smoke"),
                      full.replace("sea dragon", "wrong"), full.replace("retreat", "static")):
            with self.assertRaises(ValueError):
                summarize("opt_boss_lod", wrong, "test")

    def test_full_world_workers(self) -> None:
        """Check the full indexed planner run and reject its compact variant."""
        report = _fixture(120)
        conditions = report["conditions"]
        conditions.update(
            workload="65536 cells, full scan vs indexed planning",
            seed=48,
            camera="diagonal, teleport, return",
        )
        text = summarize("opt_world_workers", json.dumps(report), "test")
        self.assertIn("65536 cells", text)
        conditions["workload"] = "1024 cells, full scan vs indexed planning"
        with self.assertRaises(ValueError):
            summarize("opt_world_workers", json.dumps(report), "test")

    def test_truncated_sweep(self) -> None:
        """A partial sweep is not a successful full-size run."""
        with self.assertRaises(ValueError):
            summarize("opt_swarm_simulation", json.dumps(_fixture()), "test")


if __name__ == "__main__":
    unittest.main()
