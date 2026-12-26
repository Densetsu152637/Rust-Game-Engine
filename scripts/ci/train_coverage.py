"""Verify GitHub's merge and CI records before reusing full train coverage."""

import json
import os
import re
import subprocess
from collections.abc import Callable
from pathlib import Path

Api = Callable[[str], dict | list]
SHA = re.compile("[0-9a-f]{40}")


def _api(endpoint: str) -> dict | list:
    result = subprocess.run(
        ["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{endpoint}"],
        capture_output=True, check=True, timeout=10,
    )
    return json.loads(result.stdout)


def _merged_train(pr: dict, event: dict, repo: str) -> bool:
    head, base = pr["head"], pr["base"]
    return (
        pr["state"] == "closed"
        and bool(pr["merged_at"])
        and pr["merge_commit_sha"] == event["after"]
        and base["repo"]["full_name"] == head["repo"]["full_name"] == repo
        and base["ref"] == "main"
        and base["sha"] == event["before"]
        and head["ref"].startswith("train/")
        and bool(SHA.fullmatch(head["sha"]))
        and type(pr["number"]) is int
    )


def _successful_run(pr: dict, tree: str, api: Api) -> int | None:
    head = pr["head"]
    runs = api(
        "actions/workflows/ci.yml/runs?event=pull_request"
        f"&head_sha={head['sha']}&per_page=10"
    )["workflow_runs"]
    # Never search past a newer failed or pending run for an older success.
    if not runs:
        return None
    run = runs[0]
    if not (
        run["path"] == ".github/workflows/ci.yml"
        and run["event"] == "pull_request"
        and run["head_sha"] == head["sha"]
        and run["head_branch"] == head["ref"]
        and run["head_repository"]["full_name"] == head["repo"]["full_name"]
        and run["status"] == "completed"
        and run["conclusion"] == "success"
        and type(run["id"]) is int
    ):
        return None
    jobs = api(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100")
    if jobs["total_count"] != len(jobs["jobs"]):
        return None
    proof = f"Full train proof PR {pr['number']} tree {tree}"
    # Require every job to have run, including all matrix entries and the gate.
    if any(job["conclusion"] != "success" for job in jobs["jobs"]):
        return None
    names = {job["name"] for job in jobs["jobs"]}
    required = {
        proof, "Test count gate", "AppImage (Linux)", "App bundle (macOS)",
        "Workspace tests (Linux)", "Workspace tests (Windows)", "Workspace tests (macOS)",
        "Format and Clippy (Windows)", "Workspace check (Linux)",
        "Portable library compile (WebAssembly)", "Supply chain (cargo-deny)",
    }
    examples = ("desktop-2d", "first-project", "native-extension", "programmable-world", "moving-entity")
    required.update(f"Example tests ({example})" for example in examples)
    if required <= names:
        return run["id"]
    return None


def verified_run(event: dict, env: dict[str, str], tree: str, api: Api) -> int | None:
    """Return the previous CI run ID only for an initial, proven main merge."""
    try:
        if not (
            env["GITHUB_EVENT_NAME"] == "push"
            and env["GITHUB_RUN_ATTEMPT"] == "1"
            and event["ref"] == "refs/heads/main"
            and event["forced"] is False
            and event["created"] is False
            and event["deleted"] is False
            and event["after"] == env["GITHUB_SHA"]
            and SHA.fullmatch(event["after"])
            and SHA.fullmatch(event["before"])
            and SHA.fullmatch(tree)
        ):
            return None
        prs = api(f"commits/{event['after']}/pulls?per_page=2")
        if len(prs) != 1 or not _merged_train(prs[0], event, env["GITHUB_REPOSITORY"]):
            return None
        return _successful_run(prs[0], tree, api)
    except (OSError, subprocess.SubprocessError, LookupError, TypeError, ValueError, AttributeError):
        print("Unable to verify train coverage. Running full CI.")
        return None


if __name__ == "__main__":
    environment = dict(os.environ)
    payload = json.loads(Path(environment["GITHUB_EVENT_PATH"]).read_text())
    run_id = verified_run(payload, environment, environment["CHECKOUT_TREE"], _api)
    if run_id is None:
        print("No matching full train run. Running full CI.")
    else:
        print(f"Reusing full train CI run {run_id}. Keeping fast checks.")
        with Path(environment["GITHUB_OUTPUT"]).open("a") as output:
            print("reuse=true", file=output)
