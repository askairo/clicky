#!/usr/bin/env python3
"""Fetch macOS job timing from recent Clicky GitHub Actions runs."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import subprocess


REPO = "askairo/clicky"


def fetch(path, *, paginate=False):
    command = ["gh", "api"]
    if paginate:
        command.extend(["--paginate", "--slurp"])
    output = subprocess.check_output(
        [*command, f"repos/{REPO}/actions/{path}"],
        text=True,
        timeout=60,
    )
    return json.loads(output)


def macos_jobs(run_id):
    pages = fetch(f"runs/{run_id}/jobs?filter=all&per_page=100", paginate=True)
    return {
        "run_id": run_id,
        "jobs": [
            job
            for page in pages
            for job in page["jobs"]
            if "macos" in job["name"].lower()
            or any("macos" in label.lower() for label in job["labels"])
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_ids", type=int, nargs="*", help="Run IDs, in output order")
    parser.add_argument(
        "--limit", type=int, choices=range(1, 101), default=10,
        metavar="1..100", help="Recent runs to read if IDs are omitted",
    )
    parser.add_argument(
        "--workers", type=int, choices=range(1, 5), default=4,
        help="Maximum simultaneous job-list requests",
    )
    args = parser.parse_args()
    try:
        run_ids = args.run_ids or [
            run["id"] for run in fetch(f"runs?per_page={args.limit}")["workflow_runs"]
        ]
        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            results = list(pool.map(macos_jobs, run_ids))
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        parser.exit(1, f"Could not fetch Clicky Actions jobs: {error}\n")
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
