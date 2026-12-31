#!/usr/bin/env python3
"""Replay regression gate for the radar tracker.

Runs `analyze_replay` on every bundle under recordings/ and compares the
`METRICS {...}` line against scripts/replay_baseline.json.

    python3 scripts/replay_regress.py            # compare, exit 1 on regression
    python3 scripts/replay_regress.py --update   # overwrite the baseline

A metric regresses when it moves in the bad direction by more than its
tolerance. Thresholds are fixed here on purpose: do not loosen them to make a
change pass.
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASELINE = ROOT / "scripts" / "replay_baseline.json"
RECORDINGS = ROOT / "recordings"

# name -> (direction, absolute tolerance). "up" = higher is better.
RULES = {
    "left_ekf_pct": ("up", 0.5),
    "right_ekf_pct": ("up", 0.5),
    "solo_fa_pct": ("down", 0.5),
    "flips_race": ("down", 0),
    "flips_pace": ("down", 0),
    "lat_p99_mps": ("down", 0.3),
    "jump_ticks": ("down", 5),
    "max_jump_m": ("down", 0.05),
    "far_wide_pct": ("down", 1.0),
    "ego_overlap": ("down", 5),
    "car_overlap": ("down", 25),
}


def run_bundle(bundle: Path) -> dict:
    out = subprocess.run(
        ["cargo", "run", "-q", "--release", "-p", "isonic-core",
         "--example", "analyze_replay", "--", str(bundle)],
        cwd=ROOT, capture_output=True, text=True, check=True,
    ).stdout
    for line in reversed(out.splitlines()):
        if line.startswith("METRICS "):
            return json.loads(line[len("METRICS "):])
    raise RuntimeError(f"no METRICS line for {bundle.name}")


def main() -> int:
    update = "--update" in sys.argv
    bundles = sorted(p for p in RECORDINGS.iterdir() if (p / "telemetry.jsonl").exists())
    if not bundles:
        print("no recordings found under recordings/")
        return 1

    current = {}
    for b in bundles:
        print(f"analyzing {b.name} ...", flush=True)
        current[b.name] = run_bundle(b)

    if update or not BASELINE.exists():
        BASELINE.write_text(json.dumps(current, indent=2, sort_keys=True) + "\n")
        print(f"baseline written: {BASELINE}")
        return 0

    baseline = json.loads(BASELINE.read_text())
    failed = False
    for name, cur in current.items():
        base = baseline.get(name)
        if base is None:
            print(f"[new ] {name}: no baseline entry")
            continue
        for key, (direction, tol) in RULES.items():
            b, c = base.get(key), cur.get(key)
            if b is None or c is None or b < 0 or c < 0:
                continue  # metric not applicable for this bundle
            worse = (b - c) if direction == "up" else (c - b)
            status = "FAIL" if worse > tol else "ok  "
            failed |= worse > tol
            print(f"[{status}] {name:<22} {key:<14} base={b:<10} now={c}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
