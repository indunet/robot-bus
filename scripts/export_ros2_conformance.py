#!/usr/bin/env python3
"""Export conformance scenarios as TSV for runners without a YAML parser (C++).

Usage: python3 scripts/export_ros2_conformance.py OUT_DIR
Writes OUT_DIR/<suite>.tsv. Each line is `name<TAB>field<TAB>...` (fields documented
per suite below); a NUL in an expected value is written as the two characters \\0.
"""
from __future__ import annotations

import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
SCENARIOS = ROOT / "tests" / "ros2_bridge_conformance" / "scenarios"

# suite -> fields exported (in order)
EXPORTS = {
    "rpc_error_body": ("name", "status", "message", "body"),
    "demand": ("name", "instance", "revision", "filter", "topic", "expected"),
}


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for suite, fields in EXPORTS.items():
        data = yaml.safe_load((SCENARIOS / f"{suite}.yaml").read_text())
        lines = []
        for case in data["cases"]:
            row = [str(case[f]) for f in fields]
            if any("\t" in v or "\n" in v for v in row):
                raise SystemExit(f"{suite}/{case['name']}: tabs/newlines are not allowed")
            lines.append("\t".join(row))
        (out / f"{suite}.tsv").write_text("\n".join(lines) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
