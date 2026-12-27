"""Verify paper strategy accounting and market replay together."""

from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow.parquet as pq

import backteste_rs as bt


class PaperIsolationTests(unittest.TestCase):
    def test_same_observation_sweeps_leave_the_source_trade_intact(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        archive = Path(directory.name) / "market.zip"
        output = Path(directory.name) / "paper"
        with ZipFile(archive, "w", compression=ZIP_DEFLATED) as source:
            source.writestr(
                "OrderLog20200218.csv",
                "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
                "1,SBER,B,100000000,1,1,99,1,,\n"
                "2,SBER,S,100000001,2,1,100,1,,\n"
                "3,SBER,S,100000002,3,1,101,1,,\n"
                "4,SBER,B,100000003,4,1,100,1,,\n"
                "5,SBER,S,100000003,2,2,100,1,17,100\n"
                "6,SBER,B,100000003,4,2,100,1,17,100\n",
            )
        engine = bt.BacktestEngine(bt.BacktestConfig(
            [("SBER", 2, 0)], "1000", observation="each_record",
            strategies=[
                bt.Strategy("once_after_events", 3, "SBER", "buy", 3),
                bt.Strategy("once_after_events", 3, "SBER", "buy", 3),
                bt.Strategy("once_after_events", 6, "SBER", "sell", 1),
            ],
        ))
        report = engine.run_archives([archive], output)
        orders = pq.read_table(output / "orders")
        self.assertEqual(orders["seq"].to_pylist(), [3, 3, 6])
        self.assertEqual(orders["executed_volume"].to_pylist(), [2, 2, 1])
        self.assertEqual(orders["vwap"].to_pylist(), ["100.5", "100.5", "99"])
        self.assertEqual(orders["impact_proxy"].to_pylist(), ["0"] * 3)

        # Only trade 17 changes depth and marks the remaining three units at 100.
        book = engine.snapshot("SBER")
        self.assertEqual([(x.price, x.visible) for x in book.asks], [("101", 1)])
        self.assertEqual([(x.price, x.visible) for x in book.bids], [("99", 1)])
        self.assertEqual(pq.read_table(output / "positions")["quantity"].to_pylist(), [3])
        self.assertEqual((report.final_cash_rub, report.final_equity_rub), ("697", "997"))
        self.assertEqual((report.realized_pnl, report.unrealized_pnl), ("-1.5", "-1.5"))
