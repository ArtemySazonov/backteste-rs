"""Merge historical order intent with offline commands, then replay the result."""

from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow.parquet as pq

import backteste_rs as bt


HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
DATE = "20200218"
INSTRUMENTS = [("SBER", 2, 0)]
CUTOFF = "100000000"
PREFIX = (
    "1,SBER,S,100000000,10,1,100,2,,\n"
    "2,SBER,S,100000000,11,1,101,4,,\n"
)


class RematchTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.archive = self.root / "source.zip"
        self.output = self.root / "branch.parquet"

    def write_source(self, future):
        with ZipFile(self.archive, "w", compression=ZIP_DEFLATED) as source:
            source.writestr(f"OrderLog{DATE}.txt", HEADER + PREFIX + future)

    def branch(self, source=None):
        return bt.AlternativeHistory(
            [source or self.archive], DATE, CUTOFF, INSTRUMENTS, self.output,
            replay_future=True,
        )

    def test_rematch_uses_changed_depth_and_drains_remaining_session(self):
        self.write_source(
            "3,SBER,B,100000000001,12,1,102,3,,\n"
            "4,SBER,S,100000000001,10,2,100,2,91,100\n"
            "5,SBER,B,100000000001,12,2,102,2,91,100\n"
            "6,SBER,S,100000000001,11,2,101,1,92,101\n"
            "7,SBER,B,100000000001,12,2,102,1,92,101\n"
            "8,MOEX,S,100000001,11,1,88,7,,\n"
            "9,SBER,S,100000002,11,0,101,3,,\n"
            "10,SBER,B,100000003,80,1,0,2,,\n"
            "11,SBER,B,100000003,80,0,0,2,,\n"
        )
        original = self.archive.read_bytes()
        with self.branch() as history:
            self.assertEqual(history.event_count, 2)
            # Remove the best ask. At the next instant, historical buy 12
            # must trade before the explicit, better-priced ask 77 arrives.
            self.assertEqual(history.submit_many([
                bt.OrderCommand.market(CUTOFF, "SBER", "buy", 70, 2),
                bt.OrderCommand.limit("100000000001", "SBER", "sell", 77, 1, "99"),
            ]), 7)
            self.assertEqual(
                [(x.price, x.visible) for x in history.snapshot("SBER").asks],
                [("99", 1), ("101", 1)],
            )
            self.assertEqual(history.advance_to("100000002"), 1)
            self.assertEqual(history.advance_to("100000002"), 0)
            self.assertEqual(len(history.snapshot("SBER").asks), 1)
            # Leave market order 80 for automatic replay on context exit.
        self.assertEqual(self.archive.read_bytes(), original)
        self.assertEqual((history.event_count, history.skipped_cancels), (14, 1))
        rows = pq.read_table(self.output).to_pylist()
        self.assertEqual([r["NO"] for r in rows], list(range(1, 15)))
        self.assertEqual({r["SECCODE"] for r in rows}, {"SBER"})
        self.assertEqual(
            [r["origin"] for r in rows],
            ["historical"] * 2 + ["generated"] * 3 + ["rematched"] * 3
            + ["generated"] + ["rematched"] * 5,
        )
        trades = [r for r in rows if r["ACTION"] == 2]
        self.assertTrue({91, 92}.isdisjoint(r["TRADENO"] for r in trades))
        self.assertEqual(
            [(r["ORDERNO"], r["VOLUME"], r["TRADEPRICE"]) for r in trades[::2]],
            [(10, 2, "100"), (11, 3, "101"), (77, 1, "99")],
        )
        self.assertEqual(
            [(r["ORDERNO"], r["VOLUME"]) for r in rows if r["ACTION"] == 0],
            [(11, 1), (80, 1)],
        )
        engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "1000"))
        self.assertEqual(engine.run(self.output).event_count, len(rows))
        self.assertEqual(engine.snapshot("SBER").asks, [])
        self.assertEqual(engine.snapshot("SBER").bids, [])

    def test_stale_cancels_cannot_remove_a_replacement_with_the_same_id(self):
        self.write_source(
            "3,SBER,S,100000001,10,0,100,2,,\n"
            "4,SBER,S,100000001,11,0,101,4,,\n"
        )
        source = self.root / "original.parquet"
        with bt.AlternativeHistory([self.archive], DATE, "100000001", INSTRUMENTS, source):
            pass
        history = self.branch(source)
        history.submit(bt.OrderCommand.market(CUTOFF, "SBER", "buy", 20, 6))
        history.submit(bt.OrderCommand.limit(CUTOFF, "SBER", "sell", 10, 2, "100"))
        self.assertEqual(history.advance_to("100000001"), 0)
        self.assertEqual(history.skipped_cancels, 2)
        self.assertEqual(history.snapshot("SBER").asks[0].visible, 2)
        self.assertEqual(history.finish(), 8)
        self.assertEqual(pq.read_table(self.output)["origin"].to_pylist()[:2], ["inherited"] * 2)

    def test_partial_original_trade_across_windows_and_larger_new_cancel(self):
        self.write_source(
            "3,SBER,B,100000001,12,1,100,1,,\n"
            "4,SBER,S,100000001,10,2,100,1,91,100\n"
            "5,SBER,B,100000002,12,2,100,1,91,100\n"
            "6,SBER,S,235959999999,10,0,100,1,,\n"
        )
        with self.branch() as history:
            history.submit(bt.OrderCommand.limit(CUTOFF, "SBER", "sell", 77, 1, "99"))
            # The original pair is pending, but the new match has both legs.
            self.assertEqual(history.advance_to("100000001"), 3)
            self.assertEqual(history.snapshot("SBER").asks[0].visible, 2)
            self.assertEqual(history.advance_to("100000002"), 0)
        rows = pq.read_table(self.output).to_pylist()
        self.assertEqual([r["TRADEPRICE"] for r in rows if r["ACTION"] == 2], ["99", "99"])
        self.assertEqual((rows[-1]["ORDERNO"], rows[-1]["ACTION"], rows[-1]["VOLUME"]), (10, 0, 2))
        self.assertEqual(history.skipped_cancels, 0)

    def test_late_source_errors_discard_every_row(self):
        for suffix, error in [
            ("3,SBER,S,100000001,10,2,100,1,7,100\n", "UnmatchedTrade"),
            ("3,SBER,S,100000001,10,0,100,2,,\nmalformed\n", "line 5"),
            ("3,SBER,S,100000001,999,0,100,1,,\n", "UnknownOrder"),
        ]:
            with self.subTest(error=error):
                self.write_source(suffix)
                history = self.branch()
                with self.assertRaisesRegex(RuntimeError, error):
                    history.finish()
                self.assertEqual(list(self.root.iterdir()), [self.archive])

    def test_corrupt_zip_checksum_prevents_publication(self):
        # A syntactically valid edit to a stored member leaves its CRC stale.
        with ZipFile(self.archive, "w") as archive:
            archive.writestr(
                f"OrderLog{DATE}.txt", HEADER + PREFIX + "3,SBER,B,100000001,80,1,98,1,,\n"
            )
        corrupted = self.archive.read_bytes().replace(b",98,1,,", b",97,1,,")
        self.archive.write_bytes(corrupted)
        with self.assertRaisesRegex(RuntimeError, "(?i)checksum|crc"):
            with self.branch():
                pass
        self.assertEqual(self.archive.read_bytes(), corrupted)
        self.assertEqual(list(self.root.iterdir()), [self.archive])

    def test_explicit_cancellation_after_historical_cancellation_still_fails(self):
        self.write_source("3,SBER,S,100000001,10,0,100,2,,\n")
        history = self.branch()
        with self.assertRaisesRegex(RuntimeError, "unknown order"):
            history.submit(bt.OrderCommand.cancel("100000001", "SBER", "sell", 10))
        self.assertEqual(list(self.root.iterdir()), [self.archive])

    def test_clock_cannot_reverse_even_if_no_rows_were_emitted(self):
        self.write_source("3,SBER,B,100000004,20,1,99,1,,\n")
        for action in (
            lambda h: h.advance_to("100000001"),
            lambda h: h.submit(bt.OrderCommand.market("100000001", "SBER", "buy", 20, 1)),
        ):
            history = self.branch()
            self.assertEqual(history.advance_to("100000002"), 0)
            with self.assertRaises(RuntimeError):
                action(history)
            with self.assertRaisesRegex(RuntimeError, "closed"):
                history.finish()
            self.assertEqual(list(self.root.iterdir()), [self.archive])

    def test_invalid_source_trade_and_conflicting_add_discard_output(self):
        for suffix, error in [
            ("3,SBER,S,100000001,10,2,100,3,7,100\n", "Overfill"),
            ("3,SBER,B,100000001,99,1,98,1,,\n", "99"),
        ]:
            with self.subTest(error=error):
                self.write_source(suffix)
                original = self.archive.read_bytes()
                with self.assertRaisesRegex(RuntimeError, error):
                    with self.branch() as history:
                        history.submit(bt.OrderCommand.limit(CUTOFF, "SBER", "buy", 99, 2, "98"))
                self.assertEqual(self.archive.read_bytes(), original)
                self.assertEqual(list(self.root.iterdir()), [self.archive])
