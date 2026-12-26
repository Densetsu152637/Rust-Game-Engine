"""Check full replay reports before publishing their measured CPU ranges."""

import json
import os
import re
import sys
from html import escape
from pathlib import Path

# Invocation-specific full fixture contracts. Camera, resolution and seed are
# checked alongside labels so a smoke report cannot replace a full sweep.
BOSS_CAMERA = "approach face, orbit to tail and back, retreat"
BOSS = "sea dragon full, fixed vs adaptive, pose interval "
FULL = {
    # frames, seed, resolution, camera, expected workload labels
    "opt_swarm_simulation": (
        120, 42, [0, 0], "none",
        {f"{n} agents, {p}% moving, 2 workers" for n in (10000, 60000) for p in (20, 100)},
    ),
    "opt_swarm_extraction": (
        100, 7189, [0, 0], "fixed at z=6",
        {f"{n} agents, {p}% moving, full vs rigid" for n in (10000, 60000) for p in (1, 100)},
    ),
    "opt_flow_fields": (
        6, 147, [0, 0], "none",
        {f"16x16 weighted grid, door edits, two goals, {n} agents" for n in (10000, 60000)},
    ),
    "opt_reflection_search": (
        120, 73, [0, 0], "walk down aisle, open door halfway",
        {(s, order, rays) for s in (1, 8) for order in (1, 2, 3) for rays in (256, 2048)},
    ),
    "opt_boss_lod": (41, 73, [0, 0], BOSS_CAMERA, {BOSS + "1"}),
    "opt_boss_lod-half-rate": (41, 73, [0, 0], BOSS_CAMERA, {BOSS + "2"}),
    "opt_instance_upload": (
        30, 7123, [1920, 1080], "fixed synthetic masks",
        {f"{n} instances, {motion}, full vs dirty uploads"
         for n in (10000, 60000) for motion in ("Static", "Sparse", "Dense", "Reorder")}
        | {f"{n} agents, {m} materials, single vs grouped draws"
           for n in (10000, 60000) for m in (1, 16)},
    ),
    "opt_world_lods": (
        360, 473, [1920, 1080], "return flight with cut",
        {"64x64 hills, buildings and bridges, single vs projected"},
    ),
    "opt_world_workers": (
        120, 48, [0, 0], "diagonal, teleport, return",
        {"65536 cells, full scan vs indexed planning"},
    ),
    "opt_world_cache": (
        64, 73, [0, 0], "out and back",
        {"32 hills, 128x128 quads, empty vs primed disk"},
    ),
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


def _scenario(example: str, conditions: dict, device: str) -> str | tuple[int, ...]:
    _, seed, resolution, camera, _ = FULL[example]
    expected = {
        "device": device,
        "os": "linux",
        "arch": "x86_64",
        "driver": None,
        "camera": camera,
        "seed": seed,
        "resolution": resolution,
    }
    if not device.strip() or conditions.get("debug_assertions") is not False:
        raise ValueError("expected a release run on the selected CPU")
    if any(k not in conditions or conditions[k] != v for k, v in expected.items()):
        raise ValueError(f"missing or incorrect conditions for {example}")
    _unsigned(conditions["seed"])
    for dimension in conditions["resolution"]:
        _unsigned(dimension)
    label = conditions.get("workload")
    if not isinstance(label, str):
        raise ValueError("missing scenario label")
    if example == "opt_reflection_search":
        match = re.fullmatch(
            r"hall, (\d+) sources, ImageSourceSettings \{ order: (\d+), er_rays: (\d+), .*\}",
            label,
        )
        if not match:
            raise ValueError("invalid reflection search settings")
        return tuple(map(int, match.groups()))
    return label


def _rows(report: dict, count: int) -> list[str]:
    label = report["conditions"]["workload"]
    runs = report["runs"]
    if not isinstance(runs, list) or len(runs) != 10:
        raise ValueError("expected five pairs")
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
    if example not in FULL:
        raise ValueError(f"unknown invocation {example}")
    frames, _, _, _, labels = FULL[example]
    if len(reports) != len(labels):
        raise ValueError(f"unexpected number of scenarios in {example}")
    if {_scenario(example, r.get("conditions", {}), device) for r in reports} != labels:
        raise ValueError(f"wrong or duplicate scenario for {example}")
    rows = [row for report in reports for row in _rows(report, frames)]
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
