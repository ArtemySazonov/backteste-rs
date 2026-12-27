"""A self-contained two-session run. All files live in a temporary directory."""

from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow.compute as pc
import pyarrow.parquet as pq

import backteste_rs as bt

HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"


def relative_spread(batch):
    return {"relative_spread": pc.divide(batch["spread"], batch["midprice"])}


def demo(root: Path):
    archive = root / "orders.zip"
    with ZipFile(archive, "w", ZIP_DEFLATED) as z:
        # Discovery sorts by the date in the member name.
        z.writestr(
            "OrderLog20200219.txt",
            HEADER
            + "1,SBER,B,100000000,1,1,103,10,,\n"
            + "2,SBER,S,100000001,2,1,104,10,,\n",
        )
        z.writestr(
            "OrderLog20200218.txt",
            HEADER
            + "1,SBER,B,150000000,1,1,99,10,,\n"
            + "2,SBER,S,150000001,2,1,100,10,,\n",
        )
    instruments = [("SBER", 2, 0)]
    config = bt.BacktestConfig(
        instruments,
        "1000",
        observation="each_record",
        strategies=[
            bt.Strategy("once_after_events", 2, "SBER", "buy", 2, limit_price="100"),
            bt.Strategy("once_after_events", 4, "SBER", "sell", 2),
        ],
    )
    engine = bt.BacktestEngine(config)
    report = engine.run_archives([archive], root / "run")
    assert report.final_cash_rub == "1006"
    assert engine.snapshot("SBER").bids[0].price == "103"
    print("Final equity in RUB", report.final_equity_rub)
    print(pq.read_table(root / "run" / "fills").to_pydict())

    feature_config = bt.FeatureConfig(instruments, features=["spread", "midprice", "imbalance"])
    summary = bt.calculate_features(
        [archive], feature_config, root / "analysis", python_features=relative_spread
    )
    assert summary.feature_count == 4
    print(pq.read_table(root / "analysis" / "features").to_pydict())


if __name__ == "__main__":
    with TemporaryDirectory() as workdir:
        demo(Path(workdir))
