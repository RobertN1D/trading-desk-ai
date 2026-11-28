#!/usr/bin/env python3
"""Compact archive → Parquet (all rows kept).

  cargo run -p tg-persist --example export_parquet -- ARCHIVE_DIR
  pip install pyarrow
  python tools/jsonl_to_parquet.py ARCHIVE_DIR/export/signals.jsonl ARCHIVE_DIR/parquet/signals.parquet
  python tools/jsonl_to_parquet.py ARCHIVE_DIR/export/trades.jsonl  ARCHIVE_DIR/parquet/trades.parquet
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "archive_dir",
        type=Path,
        nargs="?",
        default=Path.home() / "AppData/Local/mt5-scalp-desk/archive",
    )
    args = ap.parse_args()
    root = args.archive_dir
    rc = subprocess.call(
        ["cargo", "run", "-q", "-p", "tg-persist", "--example", "export_parquet", "--", str(root)]
    )
    if rc != 0:
        return rc
    for name in ("signals", "trades", "ticks"):
        jsonl = root / "export" / f"{name}.jsonl"
        out = root / "parquet" / f"{name}.parquet"
        if not jsonl.exists() or jsonl.stat().st_size == 0:
            print(f"skip {name}: no data")
            continue
        rc = subprocess.call([sys.executable, "tools/jsonl_to_parquet.py", str(jsonl), str(out)])
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
