"""Public wheel tests for streamed archives, native strategies and Arrow export."""

import json
from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

import backteste_rs as bt


HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
INSTRUMENTS = [("SBER", 2, 0)]
DAY_1 = (
    "1,SBER,S,150000000,1,1,100,2,,\n"
    "2,GAZP,S,150000001,1,1,50,5,,\n"
    "3,SBER,B,150000002,2,1,99,5,,\n"
)
# Earlier time and reused order IDs are both valid in a new session.
DAY_2 = (
    "1,SBER,B,100000000,2,1,110,2,,\n"
    "2,SBER,S,100000001,1,1,111,1,,\n"
    "3,SBER,B,100000002,3,1,109,1,,\n"
)


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.out = self.root / "output"

    def zip_logs(self, **logs):
        path = self.root / "market.zip"
        with ZipFile(path, "w", compression=ZIP_DEFLATED) as archive:
            for name, body in logs.items():
                archive.writestr(f"logs/{name}.txt", HEADER + body)
        return str(path)

    def table(self, name, output=None):
        # Read each physical file explicitly to keep day and part order deterministic.
        files = sorted(((output or self.out) / name).glob("date=*/*.parquet"))
        self.assertTrue(files, name)
        tables = []
        for path in files:
            with pq.ParquetFile(path) as source:
                self.assertEqual(source.metadata.row_group(0).column(0).compression, "ZSTD")
                table = source.read()
                self.assertEqual(set(table["session_date"].to_pylist()), {path.parent.name[5:]})
                tables.append(table)
        return pa.concat_tables(tables)

    def test_reverse_zip_matches_plain_days_with_carry_and_session_reset(self):
        archive = self.zip_logs(OrderLog20200219=DAY_2, OrderLog20200218=DAY_1)
        original = Path(archive).read_bytes()
        config = bt.BacktestConfig(
            INSTRUMENTS, "1000", fee_rate="0.01", observation="each_record",
            max_execution_reports=1,
            strategies=[
                bt.Strategy("once_after_events", 1, "SBER", "buy", 2),
                bt.Strategy("once_after_events", 3, "SBER", "sell", 2),
            ],
        )
        features = bt.FeatureConfig(INSTRUMENTS, batch_size=2)
        report = bt.BacktestEngine(config).run_archives(
            [archive], str(self.out), features=features
        )
        self.assertEqual(Path(archive).read_bytes(), original)
        self.assertEqual(set(self.root.iterdir()), {Path(archive), self.out})
        summary = json.loads((self.out / "summary.json").read_text())
        self.assertEqual([s["date"] for s in summary["sources"]], ["20200218", "20200219"])
        self.assertEqual([s["skipped_count"] for s in summary["sources"]], [1, 0])
        self.assertEqual(summary["performance"]["final_cash_rub"], report.final_cash_rub)
        self.assertEqual(summary["config"]["fee_rate"], "0.01")
        self.assertEqual((report.event_count, report.skipped_count), (5, 1))
        self.assertEqual((report.feature_count, report.execution_count), (5, 2))
        self.assertEqual(report.final_cash_rub, "1015.8")
        self.assertEqual(report.final_equity_rub, "1015.8")
        self.assertEqual(report.turnover, "420")
        self.assertEqual(report.realized_pnl, "15.8")
        self.assertEqual(report.unrealized_pnl, "0")
        self.assertEqual(report.total_return, "0.0158")
        self.assertEqual(report.max_drawdown, "0.002")
        self.assertEqual(self.table("fills")["price"].to_pylist(), ["100", "110"])
        self.assertEqual(self.table("positions")["quantity"].to_pylist(), [2, 0])
        quotes = self.table("features")
        self.assertEqual(quotes["seq"].to_pylist(), [1, 2, 3, 4, 5])
        self.assertEqual(quotes["best_ask"].to_pylist(), [100, 100, None, 111, 111])

        paths = []
        for date, rows in [("20200218", DAY_1), ("20200219", DAY_2)]:
            path = self.root / f"OrderLog{date}.csv"
            path.write_text(HEADER + rows, encoding="utf-8")
            paths.append(str(path))
        plain = self.root / "plain"
        bt.BacktestEngine(config).run_archives(paths, str(plain), features=features)
        for name in ("features", "orders", "fills", "positions", "equity"):
            with self.subTest(table=name):
                self.assertTrue(self.table(name).equals(self.table(name, plain)))

    def test_standalone_batches_flush_by_day_and_retain_arrow_buffers(self):
        path = self.zip_logs(OrderLog20200218=DAY_1, OrderLog20200219=DAY_2)
        config = bt.FeatureConfig(INSTRUMENTS, features=["spread", "midprice"], batch_size=2)
        batches = []

        def relative_spread(batch):
            self.assertIsInstance(batch, pa.RecordBatch)
            batches.append(batch)
            return {"relative": pc.divide(batch["spread"], batch["midprice"])}

        report = bt.calculate_features(
            [path], config, str(self.out), python_features=relative_spread
        )
        self.assertEqual(report.feature_count, 5)
        self.assertEqual([len(batch) for batch in batches], [2, 2, 1])
        self.assertEqual(batches[0]["spread"].to_pylist(), [None, 1])
        rows = self.table("features")
        self.assertEqual(rows["relative"].to_pylist(), [None, 1 / 99.5, None, 1 / 110.5, 1 / 110.5])
        self.assertFalse((self.out / "equity").exists())
        self.assertFalse((self.out / "positions").exists())

    def test_python_analysis_does_not_change_native_decisions_or_hide_rejections(self):
        path = self.zip_logs(OrderLog20200218=(
            "1,SBER,S,100000000,1,1,100,1,,\n"
            "2,SBER,B,100000001,2,1,99,4,,\n"
            "3,SBER,B,100000002,3,1,99,1,,\n"
            "4,SBER,S,100000003,4,1,100,24,,\n"
        ))
        config = bt.BacktestConfig(
            INSTRUMENTS, "1000", observation="each_record", strategies=[
                bt.Strategy("once_after_events", 1, "SBER", "sell", 1),
                bt.Strategy.imbalance(instrument="SBER", depth=1, threshold="0.6", quantity=1),
            ],
        )
        report = bt.BacktestEngine(config).run_archives(
            [path], str(self.out), features=bt.FeatureConfig(INSTRUMENTS, batch_size=2),
            python_features=lambda batch: {"negated": pc.negate(batch["imbalance"])},
        )
        self.assertEqual((report.execution_count, report.rejection_count), (2, 1))
        self.assertEqual(report.final_cash_rub, "999")
        self.assertEqual(self.table("orders")["rejection"].to_pylist(),
                         ["InsufficientPosition", None, None])
        self.assertEqual(self.table("fills")["seq"].to_pylist(), [2, 4])
        control = self.root / "native"
        bt.BacktestEngine(config).run_archives([path], str(control))
        self.assertTrue(self.table("orders").equals(self.table("orders", control)))

    def test_interleaved_trade_pair_never_exports_partial_updates(self):
        path = self.zip_logs(OrderLog20200218=(
            "1,SBER,B,100000000,1,1,100,7,,\n"
            "2,SBER,S,100000001,2,1,100,5,,\n"
            "3,SBER,B,100000002,1,2,100,2,17,100\n"
            "4,SBER,B,100000003,3,1,99,1,,\n"
            "5,SBER,S,100000004,2,2,100,2,17,100\n"
        ))
        bt.calculate_features([path], bt.FeatureConfig(INSTRUMENTS), str(self.out))
        table = self.table("features")
        self.assertEqual(table["seq"].to_pylist(), [1, 2, 5])
        self.assertEqual(table["trade_volume"].to_pylist(), [0, 0, 2])
        self.assertEqual(table["bid_depth"].to_pylist(), [7, 7, 6])
        self.assertEqual(table["ask_depth"].to_pylist(), [0, 5, 3])

    def test_nvtk_overfill_fails_with_provenance_after_prior_output(self):
        path = self.zip_logs(OrderLog20200218=(
            "1,NVTK,S,100000000,57752,1,1098.8,100,,\n"
            "2,NVTK,B,100000001,10,1,1098.8,1000,,\n"
            "3,NVTK,S,100000002,57752,2,1098.8,4,1,1098.8\n"
            "4,NVTK,B,100000002,10,2,1098.8,4,1,1098.8\n"
            "5,NVTK,B,100000003,10,2,1098.8,996,3097383901,1098.8\n"
            "6,NVTK,S,100000003,57752,2,1098.8,996,3097383901,1098.8\n"
        ))
        original = Path(path).read_bytes()
        config = bt.FeatureConfig([("NVTK", 2, 0)], batch_size=1)
        with self.assertRaises(RuntimeError) as error:
            bt.calculate_features([path], config, str(self.out))
        for detail in ("market.zip", "OrderLog20200218.txt", "line 7", "Overfill",
                       "NVTK", "57752", "3097383901", "996", "96"):
            self.assertIn(detail, str(error.exception))
        self.assertRegex(str(error.exception), r"remaining\D+96\b")
        self.assertEqual(Path(path).read_bytes(), original)
        self.assertEqual(list(self.root.iterdir()), [Path(path)])

    def test_bad_python_output_aborts_and_removes_staged_parquet(self):
        path = self.zip_logs(OrderLog20200218=DAY_1)
        config = bt.FeatureConfig(INSTRUMENTS, batch_size=1)

        def changed_schema(batch):
            return {"x": batch["seq"] if batch["seq"][0].as_py() == 1 else batch["spread"]}

        def broken(batch):
            raise ArithmeticError("test callback failure")

        for case, callback in {
            "raised": broken,
            "wrong length": lambda batch: {"x": pa.array([1, 2])},
            "native collision": lambda batch: {"seq": batch["seq"]},
            "schema changed": changed_schema,
        }.items():
            with self.subTest(case=case):
                with self.assertRaises(RuntimeError):
                    bt.calculate_features([path], config, str(self.out), python_features=callback)
                self.assertEqual(list(self.root.iterdir()), [Path(path)])

    def test_duplicate_day_and_existing_destination_never_overwrite(self):
        path = self.zip_logs(OrderLog20200218=DAY_1)
        config = bt.FeatureConfig(INSTRUMENTS)
        with self.assertRaisesRegex(RuntimeError, "duplicate session date"):
            bt.calculate_features([path, path], config, str(self.out))
        self.assertFalse(self.out.exists())
        self.out.mkdir()
        existing = self.out / "summary.json"
        existing.write_text("original")
        with self.assertRaisesRegex(RuntimeError, "already exists"):
            bt.calculate_features([path], config, str(self.out))
        self.assertEqual(existing.read_text(), "original")

    def test_direct_ioc_sweeps_inclusively_without_mutating_the_historical_book(self):
        path = self.root / "sample.csv"
        path.write_text(
            HEADER
            + "1,SBER,S,100000000,1,1,100,2,,\n"
            + "2,SBER,S,100000001,2,1,100,3,,\n"
            + "3,SBER,S,100000002,3,1,101,4,,\n"
            + "4,SBER,S,100000003,4,1,102,1,,\n"
            + "5,SBER,B,100000004,5,1,99,8,,\n",
            encoding="utf-8",
        )
        config = bt.BacktestConfig(
            INSTRUMENTS, "2000", observation="each_record",
            strategies=[bt.Strategy("once_after_events", 1, "SBER", "sell", 1)],
        )
        engine = bt.BacktestEngine(config)
        report = engine.run(str(path))
        self.assertEqual(report.rejections, [(1, "SBER", "InsufficientPosition")])
        self.assertEqual(report.executions, [])

        book = engine.snapshot("SBER", depth=1)
        self.assertEqual((book.instrument, book.sequence), ("SBER", 5))
        self.assertEqual(len(book.asks), 1)
        ask = book.asks[0]
        self.assertEqual((ask.price, ask.visible, ask.order_count), ("100", 5, 2))

        buy = bt.MarketOrder("SBER", "buy", 10)
        result = engine.submit_ioc_limit(buy, limit_price="101")
        self.assertEqual([(f.price, f.quantity) for f in result.fills], [("100", 5), ("101", 4)])
        self.assertEqual(result.remainder, 1)
        self.assertEqual(result.vwap, "100.444444444444")
        repeated = engine.submit_ioc_limit(buy, "101")
        self.assertEqual(repeated.remainder, 1)
        self.assertEqual(repeated.executed_volume, 9)
        self.assertEqual(repeated.vwap, result.vwap)
        self.assertEqual([(f.price, f.quantity) for f in repeated.fills], [("100", 5), ("101", 4)])
        self.assertEqual(repeated.impact_proxy, "0")
        self.assertEqual([f.impact for f in repeated.fills], ["0", "0"])
        sell = bt.MarketOrder("SBER", "sell", 6)
        self.assertEqual(engine.submit_ioc_limit(sell, "100").remainder, 6)
        self.assertEqual(engine.submit_ioc_limit(sell, "99").remainder, 0)
        self.assertEqual(engine.submit_ioc_limit(sell, "99").remainder, 0)
        after = engine.snapshot("SBER")
        self.assertEqual([level.visible for level in after.asks], [5, 4, 1])
        self.assertEqual(after.bids[0].visible, 8)

    def test_strategy_ioc_limit_has_distinct_unfilled_and_rejected_results(self):
        path = self.zip_logs(OrderLog20200218=DAY_1)
        config = bt.BacktestConfig(
            INSTRUMENTS, "1000", observation="each_record",
            strategies=[
                bt.Strategy("once_after_events", 1, "SBER", "buy", 1, limit_price="99"),
                bt.Strategy("once_after_events", 2, "SBER", "buy", 3, limit_price="100"),
            ],
        )
        report = bt.BacktestEngine(config).run_archives([path], str(self.out))
        self.assertEqual((report.execution_count, report.rejection_count), (2, 0))
        self.assertEqual(report.final_cash_rub, "800")
        orders = self.table("orders")
        self.assertEqual(orders["limit_price"].to_pylist(), ["99", "100"])
        self.assertEqual(orders["vwap"].to_pylist(), [None, "100"])
        self.assertEqual(orders["remainder"].to_pylist(), [1, 1])

    def test_bad_feature_settings_fail_at_initialization(self):
        for options in [
            {"depth": 0},
            {"batch_size": 0},
            {"interval_micros": 0},
            {"features": ["spread", "spread"]},
            {"features": ["unknown"]},
        ]:
            with self.subTest(settings=options), self.assertRaises(ValueError):
                bt.FeatureConfig(INSTRUMENTS, **options)

    def test_live_order_bound_and_fresh_engine(self):
        archive = self.zip_logs(OrderLog20200218=DAY_1)
        engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "1000"))
        engine.submit_market_order(bt.MarketOrder("SBER", "buy", 1))
        with self.assertRaisesRegex(RuntimeError, "fresh engine"):
            engine.run_archives([archive], self.out)
        with self.assertRaisesRegex(RuntimeError, "LiveOrderLimit"):
            bt.calculate_features(
                [archive], bt.FeatureConfig(INSTRUMENTS, max_live_orders=1), self.out
            )
        self.assertFalse(self.out.exists())

    def test_reject_nested_arrow_without_publishing(self):
        archive = self.zip_logs(OrderLog20200218=DAY_1)
        with self.assertRaisesRegex(RuntimeError, "unsupported result type"):
            bt.calculate_features(
                [archive], bt.FeatureConfig(INSTRUMENTS), self.out,
                python_features=lambda batch: {"nested": pa.array([[1]] * len(batch))},
            )
        self.assertEqual(list(self.root.iterdir()), [Path(archive)])
