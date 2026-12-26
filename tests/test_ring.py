"""Verify the installed PyO3 module through ZIP, Parquet and history paths."""

import json
import tempfile
import unittest
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow.parquet as pq

import backteste_rs as bt

INSTRUMENTS = [("SBER", 2, 0)]
HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
PREFIX = (
    "1,SBER,S,100000000,100,1,100,2,,\n"
    "2,SBER,S,100000000,90,1,100,4,,\n"
    "3,SBER,S,100000000,80,1,1000000,1,,\n"
    "4,SBER,S,100000000,70,1,0.01,2,,\n"
    "5,SBER,S,100000000,60,1,99.999,3,,\n"
)
FUTURE = "6,SBER,S,100000001,80,0,1000000,1,,\n7,SBER,B,100000002,1,1,101,2,,\n"
DATE = "20200218"
CUTOFF = "100000000"


def asks(snapshot):
    return [(level.price, level.visible, level.order_count) for level in snapshot.asks]


class RingTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.archive = self.root / "source.zip"
        with ZipFile(self.archive, "w", compression=ZIP_DEFLATED) as source:
            source.writestr(f"OrderLog{DATE}.txt", HEADER + PREFIX + FUTURE)
            source.writestr("OrderLog20200219.txt", HEADER + PREFIX)

    def test_invalid_options_raise_before_reading_any_data(self):
        for options in [
            {"ring_price_scale": 2},
            {"ring_capacity": 0},
            {"ring_capacity": 1, "ring_price_scale": 39},
            {"ring_capacity": 1_048_577},
        ]:
            with self.subTest(options=options):
                with self.assertRaises(ValueError):
                    bt.BacktestConfig(INSTRUMENTS, "1000", **options)
                with self.assertRaises(ValueError):
                    bt.FeatureConfig(INSTRUMENTS, **options)
                with self.assertRaises(ValueError):
                    bt.AlternativeHistory(
                        [],
                        DATE,
                        CUTOFF,
                        INSTRUMENTS,
                        self.root / "unused.parquet",
                        **options,
                    )

    def test_one_slot_retains_off_grid_orders_and_immutable_quotes(self):
        engine = bt.BacktestEngine(
            bt.BacktestConfig(INSTRUMENTS, "1000", ring_capacity=1)
        )
        self.assertEqual(engine.load_until([self.archive], DATE, CUTOFF), 5)
        expected = [("0.01", 2, 1), ("99.999", 3, 1), ("100", 6, 2), ("1000000", 1, 1)]
        for _ in range(2):
            self.assertEqual(asks(engine.snapshot("SBER")), expected)
            quote = engine.quote_market_order(bt.MarketOrder("SBER", "buy", 7))
            self.assertEqual(quote.executed_volume, 7)
            self.assertEqual(
                [(fill.price, fill.quantity) for fill in quote.fills],
                [("0.01", 2), ("99.999", 3), ("100", 2)],
            )

    def test_session_resets_and_exported_features_match_the_tree(self):
        baseline = self.root / "baseline"
        ring = self.root / "ring"
        features = self.root / "features"
        for output, options in [(baseline, {}), (ring, {"ring_capacity": 3})]:
            config = bt.BacktestConfig(
                INSTRUMENTS, "1000", observation="each_record", **options
            )
            engine = bt.BacktestEngine(config)
            engine.run_archives(
                [self.archive], output, features=bt.FeatureConfig(INSTRUMENTS)
            )
            self.assertEqual(len(engine.snapshot("SBER").asks), 4)
        bt.calculate_features(
            [self.archive],
            bt.FeatureConfig(INSTRUMENTS, ring_capacity=3, ring_price_scale=2),
            features,
        )
        expected = pq.read_table(baseline / "features").to_pylist()
        self.assertEqual(len(expected), 12)
        for output in [ring, features]:
            summary = json.loads((output / "summary.json").read_text())
            self.assertEqual(
                summary["config"]["book_backend"],
                {"Ring": {"capacity": 3, "price_scale": 2}},
            )
            self.assertEqual(expected, pq.read_table(output / "features").to_pylist())

    def test_history_continuation_preserves_fifo_after_displacement(self):
        original = self.archive.read_bytes()
        histories = []
        for label, options in [("tree", {}), ("ring", {"ring_capacity": 1})]:
            path = self.root / f"{label}.parquet"
            with bt.AlternativeHistory(
                [self.archive],
                DATE,
                CUTOFF,
                INSTRUMENTS,
                path,
                replay_future=True,
                **options,
            ) as history:
                history.submit(bt.OrderCommand.market(CUTOFF, "SBER", "buy", 20, 6))
                self.assertEqual(
                    asks(history.snapshot("SBER")), [("100", 5, 2), ("1000000", 1, 1)]
                )
                history.advance_to("100000002")
                self.assertEqual(asks(history.snapshot("SBER")), [("100", 3, 1)])
            histories.append(pq.read_table(path).to_pylist())
        self.assertEqual(histories[0], histories[1])
        self.assertEqual(self.archive.read_bytes(), original)
