#!/usr/bin/env python3
"""JSONL → ZSTD Parquet (analytics). Keeps every row.

  pip install pyarrow
  python tools/jsonl_to_parquet.py archive/export/signals.jsonl archive/parquet/signals.parquet
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import pyarrow as pa
import pyarrow.json as paj
import pyarrow.parquet as pq


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("jsonl", type=Path)
    ap.add_argument("parquet", type=Path)
    args = ap.parse_args()
    if not args.jsonl.exists():
        print(f"missing {args.jsonl}", file=sys.stderr)
        return 1
    args.parquet.parent.mkdir(parents=True, exist_ok=True)
    table = paj.read_json(args.jsonl)
    pq.write_table(
        table,
        args.parquet,
        compression="zstd",
        compression_level=6,
        use_dictionary=True,
    )
    src = args.jsonl.stat().st_size
    dst = args.parquet.stat().st_size
    print(f"rows={table.num_rows}  jsonl={src/1e6:.2f}MB  parquet={dst/1e6:.2f}MB  ({src/max(dst,1):.1f}x)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
