"""See the same historical buy execute at 100 on tape and 102 in a scenario."""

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
            + "3,SBER,B,101501000000,13,1,0,1,,\n"
            + "4,SBER,S,101501000000,11,2,100,1,91,100\n"
            + "5,SBER,B,101501000000,13,2,0,1,91,100\n"
            + "6,SBER,S,101502000000,11,0,100,1,,\n",
        )

    config = bt.BacktestConfig(instruments, "1000")
    paper = bt.BacktestEngine(config)
    count = paper.load_until([archive], date, cutoff)
    assert count == 2
    buy = bt.MarketOrder("SBER", "buy", 4)
    for _ in range(2):
        report = paper.submit_market_order(buy)
        assert (report.vwap, report.executed_volume) == ("101", 4)
    print("Each paper fill", report.vwap, report.executed_volume)

    path = root / "alternative.parquet"
    with bt.AlternativeHistory(
        [archive], date, cutoff, instruments, path, replay_future=True
    ) as branch:
        branch.submit_many([
            bt.OrderCommand.market("101500000001", "SBER", "buy", 20, 4),
            bt.OrderCommand.limit("101500000002", "SBER", "buy", 21, 1, "99"),
            bt.OrderCommand.cancel("101500000003", "SBER", "buy", 21),
        ])
        after = branch.quote_market_order(buy)
        assert (after.vwap, after.executed_volume) == ("102", 2)
        # Buy 13 now finds only order 12 at 102. Both new trade legs
        # are written, and one unit remains at 102.
        emitted = branch.advance_to("101501000000")
        assert emitted == 3
        assert branch.snapshot("SBER").asks[0].visible == 1
    # Context exit replayed the last source cancellation of order 11,
    # which was entirely consumed by our first command.
    assert branch.skipped_cancels == 1

    replay = bt.BacktestEngine(config)
    result = replay.run(path)
    assert result.event_count == branch.event_count == 12
    level = replay.snapshot("SBER").asks[0]
    assert (level.price, level.visible) == ("102", 1)
    assert paper.quote_market_order(buy).vwap == "101"
    print("Replayed best ask", level.price, level.visible)


if __name__ == "__main__":
    with TemporaryDirectory() as workdir:
        demo(Path(workdir))
