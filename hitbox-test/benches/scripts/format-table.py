#!/usr/bin/env python3
"""Markdown tables from `backend_format` baselines saved by run-bench.sh.

Usage: format-table.py <baseline> [<baseline2>] [--rkyv <baseline> [<baseline2>]]

Prints one table per group with the median time of each format and MessagePack's ratio
to postcard and to bincode. With second baselines it adds the largest difference between
the two runs in each row. rkyv rows come from a separate build, so they have their own
baselines. Ends with the stored sizes from the first run's log.

Reads <target>/criterion and <target>/bench-runs/backend_format, where <target> is CARGO_TARGET_DIR
or `target` in the workspace root.
"""
import json
import os
import re
import sys
from pathlib import Path

WORKSPACE = Path(__file__).resolve().parents[3]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", WORKSPACE / "target"))
FORMATS = ["postcard", "message_pack", "bincode", "json", "ron", "rkyv"]
PARAM_ORDER = ["1", "10", "100", "1000", "10000", "1KB", "10KB", "100KB", "1MB"]


def param_key(param):
    return PARAM_ORDER.index(param) if param in PARAM_ORDER else len(PARAM_ORDER)


def median(group, fmt, param, baseline):
    if baseline is None:
        return None
    path = TARGET / "criterion" / group / fmt / param / baseline / "estimates.json"
    if not path.exists():
        return None
    return json.loads(path.read_text())["median"]["point_estimate"]


def human(ns):
    if ns is None:
        return "—"
    for unit, scale in (("ms", 1e6), ("µs", 1e3)):
        if ns >= scale:
            return f"{ns / scale:.3g} {unit}"
    return f"{ns:.3g} ns"


def row(cells):
    return "| " + " | ".join(cells) + " |"


def times(runs):
    def baseline(fmt, run):
        names = runs[1] if fmt == "rkyv" else runs[0]
        return names[run] if run < len(names) else None

    two_runs = len(runs[0]) == 2
    root = TARGET / "criterion"
    for group in sorted(p.name for p in root.iterdir() if p.is_dir() and p.name != "report"):
        params = set()
        for fmt in FORMATS:
            fmt_dir = root / group / fmt
            if fmt_dir.is_dir():
                params |= {p.name for p in fmt_dir.iterdir() if p.is_dir() and p.name != "report"}
        if not params:
            continue
        head = ["input"] + FORMATS + ["mp/postcard", "mp/bincode"]
        if two_runs:
            head.append("max difference")
        print(f"\n### {group}\n")
        print(row(head))
        print("|" + "---|" * len(head))
        for param in sorted(params, key=param_key):
            first = {f: median(group, f, param, baseline(f, 0)) for f in FORMATS}
            if not any(first.values()):
                continue
            cells = [param] + [human(first[f]) for f in FORMATS]
            for base in ("postcard", "bincode"):
                mp, other = first["message_pack"], first[base]
                cells.append(f"{mp / other:.2f}×" if mp and other else "—")
            if two_runs:
                diffs = []
                for f in FORMATS:
                    a, b = first[f], median(group, f, param, baseline(f, 1))
                    if a and b:
                        diffs.append(abs(b - a) / a)
                cells.append(f"{max(diffs) * 100:.1f}%" if diffs else "—")
            print(row(cells))


def sizes(runs):
    stored = {}
    for names in runs:
        if not names:
            continue
        log = TARGET / "bench-runs" / "backend_format" / f"{names[0]}.log"
        if not log.exists():
            continue
        for line in log.read_text().splitlines():
            found = re.fullmatch(r"size write_?(\w*)/(\w+)/(\w+): (\d+)", line.strip())
            if found:
                group, fmt, param, size = found.groups()
                stored.setdefault((group or "http", param), {})[fmt] = int(size)
    if not stored:
        return
    head = ["input"] + FORMATS + ["mp/postcard"]
    print("\n### stored bytes\n")
    print(row(head))
    print("|" + "---|" * len(head))
    for (group, param), by_format in sorted(stored.items(), key=lambda i: (i[0][0], param_key(i[0][1]))):
        cells = [f"{group} {param}"] + [str(by_format.get(f, "—")) for f in FORMATS]
        mp, postcard = by_format.get("message_pack"), by_format.get("postcard")
        cells.append(f"{mp / postcard:.2f}×" if mp and postcard else "—")
        print(row(cells))


def main():
    args = sys.argv[1:]
    rkyv = []
    if "--rkyv" in args:
        split = args.index("--rkyv")
        args, rkyv = args[:split], args[split + 1 :]
    if not args or len(args) > 2 or len(rkyv) > 2:
        sys.exit(__doc__)
    runs = [args, rkyv]
    times(runs)
    sizes(runs)


if __name__ == "__main__":
    main()
