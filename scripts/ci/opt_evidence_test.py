"""Regression checks for the release evidence reader."""

import json
import unittest

from opt_evidence import COUNTERS, METRICS, summarize


def _fixture() -> dict:
    runs = []
    for index in range(10):
        frames = [
            {"cpu_ns": 100 + index, "sample": dict.fromkeys(COUNTERS) | {"state": tick}}
            for tick in range(41)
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
        "conditions": {"device": "test", "debug_assertions": False, "workload": "boss"},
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
        raw = "\n".join(json.dumps({"report": _fixture()}) for _ in range(2))
        text = summarize("opt_world_workers", raw, "test")
        self.assertEqual(text.count("| Candidate |"), 2)

    def test_truncated_sweep(self) -> None:
        """A partial sweep is not a successful full-size run."""
        with self.assertRaises(ValueError):
            summarize("opt_swarm_simulation", json.dumps(_fixture()), "test")


if __name__ == "__main__":
    unittest.main()
