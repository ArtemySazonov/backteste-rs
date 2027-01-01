"""Public API regressions for point-in-time queries and offline matching."""

from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow as pa
import pyarrow.parquet as pq

import backteste_rs as bt


HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
INSTRUMENTS = [("SBER", 2, 0)]
DATE = "20200218"
CUTOFF = "100000001"
# Larger ID 400 arrived first at 100.10. Both orders and the next price level
# have the cutoff timestamp. The original future starts one microsecond later.
ROWS = (
    "1,SBER,B,100000000,10,1,99,6,,\n"
    "2,SBER,S,100000001,400,1,100.10,2,,\n"
    "3,SBER,S,100000001000,100,1,100.10,3,,\n"
    "4,SBER,S,100000001000,300,1,101.50,2,,\n"
    "5,SBER,S,100000001001,999,1,100,25,,\n"
)


def levels(rows):
    return [(level.price, level.visible, level.order_count) for level in rows]


class HistoryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.archive = self.root / "source.zip"
        self.path = self.root / "alternative.parquet"
        with ZipFile(self.archive, "w", compression=ZIP_DEFLATED) as source:
            source.writestr("OrderLog20200217.txt", HEADER + "1,SBER,B,100000000,1,1,98,1,,\n")
            source.writestr("OrderLog20200218.txt", HEADER + ROWS)

    def branch(self):
        return bt.AlternativeHistory([self.archive], DATE, CUTOFF, INSTRUMENTS, self.path)

    def test_exit_accepts_the_documented_keyword_names(self):
        failed = self.branch().__enter__()
        failed.__exit__(exc_type=ValueError, exc_value=ValueError("abort"), traceback=None)
        self.assertFalse(self.path.exists())

        completed = self.branch().__enter__()
        completed.__exit__(exc_type=None, exc_value=None, traceback=None)
        self.assertEqual(pq.read_metadata(self.path).num_rows, 4)

    def test_inclusive_load_skips_strategies_and_quotes_do_not_spend_or_consume(self):
        config = bt.BacktestConfig(
            INSTRUMENTS, "1422", fee_rate="0.01", observation="each_record",
            strategies=[bt.Strategy("once_after_events", 2, "SBER", "buy", 1)],
        )
        engine = bt.BacktestEngine(config)
        self.assertEqual(engine.load_until([self.archive], DATE, CUTOFF), 4)
        snapshot = engine.snapshot("SBER")
        self.assertEqual(levels(snapshot.bids), [("99", 6, 1)])
        self.assertEqual(levels(snapshot.asks), [("100.1", 5, 2), ("101.5", 2, 1)])

        buy = bt.MarketOrder("SBER", "buy", 8)
        sell = bt.MarketOrder("SBER", "sell", 10)
        for _ in range(2):
            quote = engine.quote_market_order(buy)
            self.assertEqual((quote.executed_volume, quote.remainder, quote.vwap), (7, 1, "100.5"))
            self.assertEqual((quote.fees, quote.impact_proxy), ("0", "0"))
            self.assertEqual(engine.quote_market_order(sell).executed_volume, 6)
        with self.assertRaisesRegex(RuntimeError, "InsufficientPosition"):
            engine.submit_market_order(sell)

        # Cash covers exactly two such orders, including fees. A strategy fill
        # during load, a quote debited to cash or depleted depth would break this.
        for _ in range(2):
            fill = engine.submit_market_order(buy)
            self.assertEqual((fill.executed_volume, fill.vwap), (7, "100.5"))
            self.assertEqual((fill.fees, fill.impact_proxy), ("7.035", "0"))
        with self.assertRaisesRegex(RuntimeError, "InsufficientCash"):
            engine.submit_market_order(buy)
        self.assertEqual(engine.quote_market_order(buy).executed_volume, 7)
        self.assertEqual(levels(engine.snapshot("SBER").asks), levels(snapshot.asks))

    def test_fifo_branch_replays_as_history_with_new_trade_pairs(self):
        original = self.archive.read_bytes()
        with self.branch() as history:
            self.assertFalse(self.path.exists())
            self.assertEqual(levels(history.snapshot("SBER", depth=1).asks), [("100.1", 5, 2)])
            history.submit(bt.OrderCommand.market(CUTOFF, "SBER", "buy", 501, 4))
            self.assertEqual(levels(history.snapshot("SBER").asks), [
                ("100.1", 1, 1), ("101.5", 2, 1)
            ])
            for _ in range(2):
                result = history.quote_market_order(bt.MarketOrder("SBER", "buy", 4))
                self.assertEqual((result.executed_volume, result.remainder), (3, 1))
            history.submit_many([
                bt.OrderCommand.limit("100000001001", "SBER", "buy", 502, 3, "100.1"),
                bt.OrderCommand.cancel("100000001002", "SBER", "buy", 502),
                bt.OrderCommand.market("100000002", "SBER", "sell", 503, 10),
            ])
            final = history.snapshot("SBER")
            self.assertEqual(levels(final.asks), [("101.5", 2, 1)])
            self.assertEqual(final.bids, [])
            self.assertFalse(self.path.exists())
        self.assertEqual(self.archive.read_bytes(), original)
        self.assertEqual(set(self.root.iterdir()), {self.archive, self.path})

        with pq.ParquetFile(self.path) as source:
            self.assertEqual(source.metadata.row_group(0).column(0).compression, "ZSTD")
            rows = source.read().to_pylist()
        self.assertEqual([r["NO"] for r in rows], list(range(1, 18)))
        self.assertEqual({r["session_date"] for r in rows}, {DATE})
        self.assertEqual({r["cutoff_micros"] for r in rows}, {36_000_001_000})
        self.assertEqual([r["ORDERNO"] for r in rows[:4]], [10, 400, 100, 300])
        self.assertEqual({r["origin"] for r in rows[:4]}, {"historical"})
        self.assertEqual({r["origin"] for r in rows[4:]}, {"generated"})
        self.assertNotIn(999, [r["ORDERNO"] for r in rows])
        self.assertEqual(rows[3]["TIME"], rows[4]["TIME"])
        trades = [r for r in rows if r["ACTION"] == 2]
        self.assertEqual(len({r["TRADENO"] for r in trades}), 4)
        self.assertEqual(
            [(r["ORDERNO"], r["VOLUME"], r["TRADEPRICE"]) for r in trades[::2]],
            [(400, 2, "100.1"), (100, 2, "100.1"), (100, 1, "100.1"), (10, 6, "99")],
        )
        for maker, taker in zip(trades[::2], trades[1::2]):
            self.assertNotEqual(maker["BUYSELL"], taker["BUYSELL"])
            for key in ("TRADENO", "VOLUME", "TRADEPRICE", "TIME"):
                self.assertEqual(maker[key], taker[key])
        self.assertEqual(
            [(r["ORDERNO"], r["VOLUME"]) for r in rows if r["ACTION"] == 0],
            [(502, 2), (503, 4)],
        )

        config = bt.BacktestConfig(INSTRUMENTS, "1000")
        engine = bt.BacktestEngine(config)
        self.assertEqual(engine.run(self.path).event_count, len(rows))
        self.assertEqual(levels(engine.snapshot("SBER").asks), levels(final.asks))
        self.assertEqual(engine.snapshot("SBER").bids, [])
        out = self.root / "replay"
        report = bt.BacktestEngine(config).run_archives([self.path], out)
        self.assertEqual(report.event_count, len(rows))
        features = self.root / "analysis"
        bt.calculate_features([self.path], bt.FeatureConfig(INSTRUMENTS), features)
        table = pq.read_table(features / "features")
        self.assertEqual(table["trade_volume"][-1].as_py(), 11)
        self.assertEqual(table["ask_depth"][-1].as_py(), 2)

    def test_explicit_finish_and_no_overwrite(self):
        history = self.branch()
        history.submit(bt.OrderCommand.cancel(CUTOFF, "SBER", "sell", 400))
        self.assertEqual(history.finish(), 5)
        original = self.path.read_bytes()
        with self.assertRaises(RuntimeError):
            self.branch()
        self.assertEqual(self.path.read_bytes(), original)

    def test_exception_abort_and_invalid_commands_leave_no_partial_history(self):
        original = self.archive.read_bytes()
        history = self.branch()
        history.abort()
        self.assertEqual(list(self.root.iterdir()), [self.archive])
        with self.assertRaisesRegex(ArithmeticError, "stop"):
            with self.branch() as history:
                history.submit(bt.OrderCommand.market(CUTOFF, "SBER", "buy", 501, 4))
                raise ArithmeticError("stop")
        self.assertEqual(list(self.root.iterdir()), [self.archive])

        for label, command in [
            ("before cutoff", bt.OrderCommand.market("100000000", "SBER", "buy", 501, 1)),
            ("unknown order", bt.OrderCommand.cancel(CUTOFF, "SBER", "sell", 999)),
            ("duplicate order", bt.OrderCommand.limit(CUTOFF, "SBER", "buy", 10, 2, "90")),
        ]:
            with self.subTest(case=label):
                with self.assertRaises(RuntimeError):
                    with self.branch() as history:
                        history.submit(command)
                self.assertEqual(list(self.root.iterdir()), [self.archive])
        self.assertEqual(self.archive.read_bytes(), original)

    def test_cutoff_cannot_split_a_trade_pair(self):
        path = self.root / "OrderLog20200218.csv"
        path.write_text(
            HEADER
            + "1,SBER,B,100000000,1,1,100,2,,\n"
            + "2,SBER,S,100000000,2,1,100,2,,\n"
            + "3,SBER,S,100000001,2,2,100,1,91,100\n"
            + "4,SBER,B,100000002,1,2,100,1,91,100\n",
            encoding="utf-8",
        )
        engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "1000"))
        with self.assertRaises(RuntimeError):
            engine.load_until([path], DATE, CUTOFF)
        with self.assertRaises(RuntimeError):
            bt.AlternativeHistory([path], DATE, CUTOFF, INSTRUMENTS, self.path)
        self.assertFalse(self.path.exists())

    def test_inconsistent_parquet_provenance_fails_before_output_publication(self):
        history = self.branch()
        history.submit(bt.OrderCommand.market("100000002", "SBER", "buy", 501, 1))
        history.finish()
        table = pq.read_table(self.path)
        values = table["origin"].to_pylist()
        values[-1] = "historical"
        index = table.schema.get_field_index("origin")
        altered = table.set_column(index, table.field(index), pa.array(values))
        bad = self.root / "bad.parquet"
        pq.write_table(altered, bad, compression="zstd")
        out = self.root / "out"
        with self.assertRaisesRegex(RuntimeError, "origin"):
            bt.calculate_features([bad], bt.FeatureConfig(INSTRUMENTS), out)
        self.assertFalse(out.exists())

    def test_quote_only_strategy_export_ignores_risk_fees_and_impact(self):
        strategies = [
            bt.Strategy("once_after_events", 5, "SBER", side, 8)
            for side in ("buy", "buy", "sell")
        ]
        config = bt.BacktestConfig(
            INSTRUMENTS, "0", observation="each_record", strategies=strategies,
            quote_only=True, fee_rate="0.05", max_position=1,
        )
        output = self.root / "quotes"
        report = bt.BacktestEngine(config).run_archives([self.archive], output)
        self.assertEqual((report.execution_count, report.rejection_count), (3, 0))
        self.assertEqual(report.final_cash_rub, "0")
        self.assertEqual({p.name for p in output.iterdir()}, {"orders", "summary.json"})
        table = pq.read_table(output / "orders")
        self.assertEqual(table["vwap"].to_pylist(), ["100.5", "100.5", "99"])
        self.assertEqual(table["executed_volume"].to_pylist(), [7, 7, 6])
        with self.assertRaisesRegex(ValueError, "impact"):
            bt.BacktestConfig(INSTRUMENTS, "1000", impact_per_unit="0.02")

    def test_branch_from_parquet_retains_distinct_provenance(self):
        with self.branch() as original:
            original.submit(bt.OrderCommand.market("100000002", "SBER", "buy", 501, 3))
        second = self.root / "second.parquet"
        with bt.AlternativeHistory(
            [self.path], DATE, "100000002", INSTRUMENTS, second
        ) as history:
            history.submit(bt.OrderCommand.market("100000003", "SBER", "sell", 502, 2))
        rows = pq.read_table(second).to_pylist()
        self.assertEqual({r["origin"] for r in rows[:-3]}, {"inherited"})
        self.assertEqual({r["origin"] for r in rows[-3:]}, {"generated"})
        engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "1000"))
        engine.run(second)
        self.assertEqual(levels(engine.snapshot("SBER").bids), [("99", 4, 1)])

    def test_excluded_invalid_future_cannot_affect_prefix(self):
        with self.branch() as history:
            history.submit(bt.OrderCommand.market("100000002", "SBER", "buy", 501, 1))
        table = pq.read_table(self.path)
        values = table["BUYSELL"].to_pylist()
        values[4] = "invalid"
        idx = table.schema.get_field_index("BUYSELL")
        table = table.set_column(idx, table.field(idx), pa.array(values))
        bad = self.root / "bad.parquet"
        pq.write_table(table, bad, compression="zstd")
        config = bt.BacktestConfig(INSTRUMENTS, "1000")
        self.assertEqual(bt.BacktestEngine(config).load_until([bad], DATE, CUTOFF), 4)
        with self.assertRaisesRegex(RuntimeError, "BUYSELL"):
            bt.BacktestEngine(config).run(bad)

    def test_batch_failure_discards_earlier_success_and_order_book(self):
        history = self.branch()
        with self.assertRaisesRegex(RuntimeError, "unknown order"):
            history.submit_many([
                bt.OrderCommand.market(CUTOFF, "SBER", "buy", 501, 2),
                bt.OrderCommand.cancel(CUTOFF, "SBER", "sell", 400),
            ])
        with self.assertRaisesRegex(RuntimeError, "closed"):
            history.finish()
        self.assertEqual(list(self.root.iterdir()), [self.archive])

    def test_multi_instrument_sequence_and_trade_id_isolation(self):
        instruments = INSTRUMENTS + [("MOEX", 2, 0)]
        with bt.AlternativeHistory([self.archive], DATE, CUTOFF, instruments, self.path) as h:
            self.assertEqual(h.submit_many([
                bt.OrderCommand.limit(CUTOFF, "MOEX", "sell", 400, 2, "101"),
                bt.OrderCommand.market(CUTOFF, "SBER", "buy", 501, 2),
                bt.OrderCommand.market(CUTOFF, "MOEX", "buy", 501, 1),
            ]), 7)
            self.assertEqual(h.event_count, 11)
        cfg = bt.BacktestConfig(instruments, "1000")
        engine = bt.BacktestEngine(cfg)
        engine.run(self.path)
        self.assertEqual(levels(engine.snapshot("MOEX").asks), [("101", 1, 1)])
        self.assertEqual(levels(engine.snapshot("SBER").asks)[0], ("100.1", 3, 1))
        with self.assertRaisesRegex(RuntimeError, "duplicate session date"):
            bt.BacktestEngine(cfg).run_archives([self.archive, self.path], self.root / "run")

    def test_cutoff_before_first_record_allows_an_empty_initial_book(self):
        with bt.AlternativeHistory([self.archive], DATE, "090000000", INSTRUMENTS, self.path) as h:
            self.assertEqual(h.event_count, 0)
            h.submit(bt.OrderCommand.limit("090000001", "SBER", "sell", 1, 2, "300.01"))
            self.assertEqual(h.event_count, 1)
        self.assertEqual(pq.read_table(self.path)["origin"].to_pylist(), ["generated"])
