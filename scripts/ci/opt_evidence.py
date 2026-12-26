"""Check full replay reports before publishing their measured CPU ranges."""

import json
import os
import sys
from html import escape
from pathlib import Path

# Number of sweep points and frames per repetition in each full example.
FULL = {
    "opt_swarm_simulation": (4, 120),
    "opt_swarm_extraction": (4, 100),
    "opt_flow_fields": (2, 6),
    "opt_reflection_search": (12, 120),
    "opt_boss_lod": (1, 41),
    "opt_instance_upload": (12, 30),
    "opt_world_lods": (1, 360),
}
METRICS = {"median_ns": 50, "p95_ns": 95, "p99_ns": 99}
COUNTERS = (
    "simulation_ns", "extraction_ns", "encoding_ns", "audio_ns", "gpu_ns",
    "work", "allocations", "upload_bytes", "resident_bytes", "gpu_bytes",
)


def _unsigned(value: object) -> int:
    if type(value) is not int or not 0 <= value < 2**64:
        raise ValueError(f"expected unsigned 64-bit integer, got {value!r}")
    return value


def _check_run(run: dict, variant: str, count: int) -> list[int]:
    frames = run["frames"]
    if run["variant"] != variant or _unsigned(run["count"]) != count:
        raise ValueError(f"expected {variant} with {count} frames")
    if not isinstance(frames, list) or len(frames) != count:
        raise ValueError("incomplete frame set")
    times = sorted(_unsigned(frame["cpu_ns"]) for frame in frames)
    for key, percent in METRICS.items():
        if _unsigned(run[key]) != times[(count * percent + 99) // 100 - 1]:
            raise ValueError(f"incorrect {key}")
    samples = [frame["sample"] for frame in frames]
    for sample in samples:
        for key in COUNTERS:
            if sample[key] is not None:
                _unsigned(sample[key])
    for key in ("resident_bytes", "gpu_bytes"):
        readings = [sample[key] for sample in samples]
        peak = None if None in readings else max(readings)
        observed = run[f"peak_{key}"]
        if observed is not None:
            _unsigned(observed)
        if observed != peak:
            raise ValueError(f"incorrect peak {key}")
    return [_unsigned(sample["state"]) for sample in samples]


def _ranges(report: dict, offset: int) -> str:
    variant = ("baseline", "candidate")[offset]
    result = []
    for key in METRICS:
        values = [run[key] for run in report["runs"][offset::2]]
        low, high = min(values), max(values)
        if [_unsigned(value) for value in report[variant][key]] != [low, high]:
            raise ValueError(f"incorrect {variant} range for {key}")
        result.append(f"{low}–{high}")
    return " | ".join(result)


def _rows(report: dict, device: str, expected: int | None) -> list[str]:
    conditions = report["conditions"]
    if conditions["device"] != device or conditions["debug_assertions"] is not False:
        raise ValueError("expected a release run on the selected CPU")
    label = conditions["workload"]
    if not isinstance(label, str) or not label.strip():
        raise ValueError("missing scenario label")
    runs = report["runs"]
    if not isinstance(runs, list) or len(runs) != 10:
        raise ValueError("expected five pairs")
    count = expected or _unsigned(runs[0]["count"])
    if not 1 <= count <= 10_000:
        raise ValueError("invalid frame count")
    reference = None
    for index, run in enumerate(runs):
        states = _check_run(run, ("Baseline", "Candidate")[index % 2], count)
        if reference is None:
            reference = states
        elif states != reference:
            raise ValueError(f"{label} run {index + 1} diverged")
    name = escape(" ".join(label.split())).replace("|", "&#124;")
    return [
        f"| {name} | {variant} | {count} | {_ranges(report, index)} |"
        for index, variant in enumerate(("Baseline", "Candidate"))
    ]


def summarize(example: str, raw: str, device: str) -> str:
    """Validate direct reports, arrays and per-line wrappers, then emit Markdown."""
    reports = []
    for line in raw.splitlines():
        data = json.loads(line)
        for item in data if isinstance(data, list) else [data]:
            reports.append(item.get("report", item.get("replay", item)))
    scenarios, frames = FULL.get(example, (None, None))
    if not reports or (scenarios and len(reports) != scenarios):
        raise ValueError(f"unexpected number of scenarios in {example}")
    if scenarios and len({r["conditions"]["workload"] for r in reports}) != scenarios:
        raise ValueError(f"duplicate scenario in {example}")
    rows = [row for report in reports for row in _rows(report, device, frames)]
    return "\n".join([
        f"#### {example} CPU wall time in ns, min–max over five runs",
        "",
        "| Scenario | Variant | Frames/run | Median | p95 | p99 |",
        "|---|---|---:|---:|---:|---:|",
        *rows,
        "",
    ])


if __name__ == "__main__":
    print(summarize(sys.argv[1], Path(sys.argv[2]).read_text(), os.environ["REPLAY_CPU"]))
