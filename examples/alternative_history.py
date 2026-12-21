"""Compare a read-only paper quote with a price-time matched alternative day."""

from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile

import backteste_rs as bt

HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"


def demo(root: Path):
    date = "20200218"
    cutoff = "101500000000"  # 10:15:00 inclusive
    archive = root / "orders.zip"
    instruments = [("SBER", 2, 0)]
    with ZipFile(archive, "w", ZIP_DEFLATED) as z:
        z.writestr(
            f"OrderLog{date}.txt",
            HEADER
            + "1,SBER,S,101400000000,11,1,100,2,,\n"
            + "2,SBER,S,101500000000,12,1,102,4,,\n"
            # This later cancellation belongs to the original timeline only.
            + "3,SBER,S,101501000000,11,0,100,2,,\n",
        )

    config = bt.BacktestConfig(instruments, "1000")
    paper = bt.BacktestEngine(config)
    assert paper.load_until([archive], date, cutoff) == 2
    buy = bt.MarketOrder("SBER", "buy", 4)
    for _ in range(2):
        report = paper.quote_market_order(buy)
        assert (report.vwap, report.executed_volume) == ("101", 4)
    print("Repeatable paper quote", report.vwap, report.executed_volume)

    path = root / "alternative.parquet"
    with bt.AlternativeHistory([archive], date, cutoff, instruments, path) as branch:
        branch.submit_many([
            bt.OrderCommand.market("101500000001", "SBER", "buy", 20, 4),
            bt.OrderCommand.limit("101500000002", "SBER", "buy", 21, 1, "99"),
            bt.OrderCommand.cancel("101500000003", "SBER", "buy", 21),
        ])
        after = branch.quote_market_order(buy)
        assert (after.vwap, after.executed_volume) == ("102", 2)
        print("Alternative quote", after.vwap, after.executed_volume)

    replay = bt.BacktestEngine(config)
    assert replay.run(path).event_count == 9
    level = replay.snapshot("SBER").asks[0]
    assert (level.price, level.visible) == ("102", 2)
    assert paper.quote_market_order(buy).vwap == "101"
    print("Replayed best ask", level.price, level.visible)


if __name__ == "__main__":
    with TemporaryDirectory() as workdir:
        demo(Path(workdir))
