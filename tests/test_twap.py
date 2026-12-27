"""End-to-end tests for the native time slicer through the installed wheel."""

import json
import tempfile
import unittest
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow.parquet as pq

import backteste_rs as bt


def parent(**kwargs):
    options = {
        "instrument": "SBER",
        "side": "buy",
        "quantity": 70,
        "start": "100000000",
        "end": "100003000000",
        "slices": 3,
        "lot_size": 10,
        "limit_price": "100",
    }
    return bt.Strategy.twap(**(options | kwargs))


LOG = """NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE
1,SBER,S,095959999,1,1,102,100,,
2,SBER,B,100000000,2,1,99,5,,
3,SBER,S,100000100,3,1,100,11,,
4,SBER,B,100000100,4,1,98,1,,
5,SBER,S,100000999,5,1,100,20,,
6,OTHER,B,100001000,6,1,97,5,,
7,SBER,B,100002000,7,1,100,1,,
8,SBER,B,100002001,7,0,100,1,,
9,SBER,B,100003000,8,1,97,1,,
"""


class TwapTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.source = self.root / "source.zip"
        with ZipFile(self.source, "w", ZIP_DEFLATED) as archive:
            for day in ("20240423", "20240422"):
                archive.writestr(f"OrderLog{day}.txt", LOG)

    def simulate(self, name, strategy, **options):
        config = bt.BacktestConfig(
            [("SBER", 2, 0), ("OTHER", 2, 0)],
            "100000",
            strategies=[strategy],
            observation="each_record",
            **options,
        )
        output = self.root / name
        engine = bt.BacktestEngine(config)
        report = engine.run_archives([self.source], output)
        rows = [
            row
            for path in sorted((output / "orders").glob("date=*/*.parquet"))
            for row in pq.ParquetFile(path).read().to_pylist()
        ]
        return report, rows

    def test_partial_child_immutable_depth_and_expired_window(self):
        for name, options in (("tree", {}), ("ring", {"ring_capacity": 1})):
            with self.subTest(backend=name):
                report, rows = self.simulate(name, parent(), **options)
                # The second window has only an unrelated symbol. An equal
                # bid and ask is ineligible until the bid is canceled.
                self.assertEqual([r["seq"] for r in rows], [3, 8])
                self.assertEqual([r["quantity"] for r in rows], [20, 30])
                self.assertEqual([r["executed_volume"] for r in rows], [11, 30])
                self.assertEqual([r["vwap"] for r in rows], ["100", "100"])
                self.assertEqual(report.final_cash_rub, "95900")
                spec = json.loads((self.root / name / "summary.json").read_text())[
                    "config"
                ]["strategies"][0]
                self.assertEqual(spec["schedule"]["lot_size"], 10)
                self.assertEqual(spec["schedule"]["slices"], 3)
                self.assertEqual(spec["schedule"]["start_micros"], 36_000_000_000)
                self.assertFalse(spec["repeat_daily"])

    def test_explicit_daily_parent_and_unlimited_price(self):
        plan = parent(repeat_daily=True, limit_price=None)
        self.assertEqual((plan.kind, plan.quantity, plan.side), ("twap", 70, "buy"))
        _, rows = self.simulate("daily", plan)
        self.assertEqual([r["seq"] for r in rows], [2, 8, 11, 17])
        self.assertEqual([r["vwap"] for r in rows], ["102", "100"] * 2)

    def test_sell_inventory_checks_and_independent_quote_mode(self):
        _, paper = self.simulate("paper", parent(side="sell", limit_price="99"))
        self.assertEqual([r["rejection"] for r in paper], ["InsufficientPosition"] * 2)
        _, quotes = self.simulate(
            "quotes", parent(side="sell", limit_price="99"), quote_only=True
        )
        self.assertEqual([r["executed_volume"] for r in quotes], [5, 5])

    def test_exclusive_midnight_can_include_the_last_exchange_microsecond(self):
        self.source = self.root / "last.zip"
        header = LOG.splitlines()[0]
        with ZipFile(self.source, "x", ZIP_DEFLATED) as archive:
            archive.writestr(
                "OrderLog20240422.txt",
                header + "\n1,SBER,S,235959999998,1,1,100,100,,\n"
                "2,SBER,B,235959999999,2,1,99,15,,\n",
            )
        for end in ("240000000", "240000000000"):
            with self.subTest(end=end):
                _, rows = self.simulate(
                    end, parent(start="235959999999", end=end, slices=1)
                )
                self.assertEqual(len(rows), 1)
                self.assertEqual(rows[0]["micros"], 86_399_999_999)
                self.assertEqual(rows[0]["executed_volume"], 70)

    def test_bad_orders_fail_at_configuration_time(self):
        for options in [
            {"start": "1234"},
            {"start": "100003000"},
            {"end": "250000000"},
            {"start": "240000000", "end": "240000000000"},
            {"end": "240000001"},
            {"end": "240000000001"},
            {"quantity": 0},
            {"quantity": 69},
            {"slices": 8},
            {"slices": 0},
            {"lot_size": 0},
            {"instrument": ""},
            {"limit_price": "0"},
            {"side": "x"},
        ]:
            with self.subTest(options=options), self.assertRaises(ValueError):
                parent(**options)
