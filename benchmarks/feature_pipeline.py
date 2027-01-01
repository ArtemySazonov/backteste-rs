"""Compare native and batched Python feature exports in fresh processes."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import zipfile

try:
    import resource
except ModuleNotFoundError:  # Windows
    resource = None


def generate(path, rows):
    """Keep both sides quoted and bound open order count to three."""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        with archive.open("OrderLog20200218.txt", "w", force_zip64=True) as out:
            out.write(b"NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n")
            out.write(b"1,TEST,B,100000000000,1,1,99,10,,\n")
            out.write(b"2,TEST,S,100000000000,2,1,101,10,,\n")
            for seq in range(3, rows + 1):
                order_id = (seq - 3) // 2 + 3
                side, price = ("B", "99.5") if order_id % 2 else ("S", "100.5")
                row = f"{seq},TEST,{side},100000000000,{order_id},{seq % 2},{price},1,,\n"
                out.write(row.encode("ascii"))


def measure(mode, path, rows, batch_size):
    import backteste_rs as bt
    import pyarrow.compute as pc

    calls = 0

    def custom(batch):
        nonlocal calls
        calls += 1
        return {"relative_spread": pc.divide(batch["spread"], batch["midprice"])}

    config = bt.FeatureConfig(
        instruments=[("TEST", 2, 0)],
        features=["spread", "midprice", "imbalance"],
        batch_size=batch_size,
    )
    output = path.parent / mode
    start = time.perf_counter()
    bt.calculate_features(
        paths=[str(path)],
        config=config,
        output_dir=str(output),
        python_features=custom if mode == "custom" else None,
    )
    elapsed = time.perf_counter() - start
    peak_mib = None
    if resource is not None:
        peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        peak_mib = round(peak / (2**20 if sys.platform == "darwin" else 1024), 2)
    # Validate outside the measured interval, without decoding whole tables.
    import pyarrow.parquet as pq

    files = list((output / "features").rglob("*.parquet"))
    observed = sum(pq.read_metadata(file).num_rows for file in files)
    if observed != rows:
        raise RuntimeError(f"Expected {rows} features, got {observed}")
    if mode == "custom" and calls == 0:
        raise RuntimeError("Python callback was never invoked")
    return {
        "mode": mode,
        "rows": rows,
        "batch_size": batch_size,
        "callback_count": calls,
        "seconds": elapsed,
        "rows_per_second": round(rows / elapsed),
        "peak_rss_mib": peak_mib,
        "parquet_bytes": sum(p.stat().st_size for p in files),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=int, default=1_000_000)
    parser.add_argument("--batch-size", type=int, default=65_536)
    parser.add_argument("--worker", choices=("native", "custom"), help=argparse.SUPPRESS)
    parser.add_argument("--path", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.rows < 2 or args.batch_size <= 0:
        parser.error("Use at least two rows and a positive batch size")
    if args.worker:
        print(json.dumps(measure(args.worker, args.path, args.rows, args.batch_size)))
        return

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "fixture.zip"
        generate(path, args.rows)
        for mode in ("native", "custom"):
            subprocess.run(
                [
                    sys.executable, __file__,
                    "--worker", mode,
                    "--path", str(path),
                    "--rows", str(args.rows),
                    "--batch-size", str(args.batch_size),
                ],
                check=True,
            )


if __name__ == "__main__":
    main()
