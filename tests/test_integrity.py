"""Financial and file-format contracts across the installed Python boundary."""

import json
import os
import unittest
from decimal import ROUND_DOWN, Decimal, localcontext
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile

import pyarrow as pa
import pyarrow.parquet as pq

import backteste_rs as bt

DATE = "20240229"
CUTOFF = "100002000"
INSTRUMENTS = [("X", 6, 0)]
HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"


def engine(cash="1000", **options):
    config = bt.BacktestConfig(INSTRUMENTS, cash, observation="each_record", **options)
    return bt.BacktestEngine(config)


class IntegrityTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.path = self.root / f"OrderLog{DATE}.txt"
        self.output = self.root / "results"
        self.branch = self.root / "branch.parquet"

    def source(self, rows):
        self.path.write_text(HEADER + rows, encoding="utf-8")
        return self.path

    def reject_history(self, table, diagnostic):
        bad = self.root / "damaged.parquet"
        pq.write_table(table, bad, row_group_size=1, compression="zstd")
        with self.assertRaisesRegex(RuntimeError, diagnostic):
            engine().run(bad)
        with self.assertRaisesRegex(RuntimeError, diagnostic):
            engine().run_archives([bad], self.output)
        with (
            self.assertRaisesRegex(RuntimeError, diagnostic),
            bt.AlternativeHistory([bad], DATE, CUTOFF, INSTRUMENTS, self.branch),
        ):
            pass
        self.assertFalse(self.branch.exists())
        self.assertFalse(self.output.exists())

    def test_dense_history_positions_are_checked_before_filtering(self):
        src = self.source(
            "9,X,S,100000000,10,1,100,10,,\n"
            "2,X,S,100000000,10,0,100,10,,\n"
            "7,X,B,100000000,11,1,99,10,,\n"
        )
        full = self.root / "complete.parquet"
        with bt.AlternativeHistory([src], DATE, CUTOFF, INSTRUMENTS, full):
            pass
        table = pq.read_table(full)
        self.assertEqual(table["NO"].to_pylist(), [1, 2, 3])
        control = engine()
        self.assertEqual(control.run(full).event_count, 3)
        self.assertEqual(control.snapshot("X").asks, [])
        for indices in ([2], [0, 2]):
            with self.subTest(indices=indices):
                self.reject_history(table.take(indices), "nonconsecutive NO")

    def test_feature_callback_cannot_redirect_a_later_relative_input(self):
        first = self.source("1,X,S,100000000,1,1,100,2,,\n")
        second = self.root / "OrderLog20240301.txt"
        second.write_text(HEADER + "1,X,S,100000000,1,1,101,2,,\n")
        other = self.root / "other"
        other.mkdir()
        (other / second.name).write_text(HEADER + "1,X,S,100000000,1,1,999,2,,\n")

        def analysis(batch):
            os.chdir(other)
            return {"observed_seq": batch["seq"]}

        backtest = engine(strategies=[bt.Strategy("once_after_events", 2, "X", "buy", 1)])
        before = Path.cwd()
        try:
            os.chdir(self.root)
            report = backtest.run_archives(
                [first.name, second.name],
                self.output.name,
                bt.FeatureConfig(INSTRUMENTS, batch_size=1),
                analysis,
            )
        finally:
            os.chdir(before)
        self.assertEqual(report.final_cash_rub, "899")
        self.assertEqual(pq.read_table(self.output / "fills")["price"].to_pylist(), ["101"])

    def test_header_only_replay_cannot_silently_expire_a_first_day_twap(self):
        empty = self.root / "header.txt"
        empty.write_text(HEADER)
        day = self.source(
            "1,X,S,100000000,1,1,100,10,,\n"
            "2,X,B,100000001,2,1,99,10,,\n"
        )
        plan = bt.Strategy.twap(
            "X", "buy", 1, start="100000000", end="100100000", slices=1
        )
        control = engine(strategies=[plan]).run_archives([day], self.root / "control")
        self.assertEqual((control.execution_count, control.final_cash_rub), (1, "900"))
        reused = engine(strategies=[plan])
        self.assertEqual(reused.run(empty).event_count, 0)
        with self.assertRaisesRegex(RuntimeError, "fresh engine"):
            reused.run_archives([day], self.output)
        self.assertFalse(self.output.exists())
        with self.assertRaisesRegex(RuntimeError, "fresh engine"):
            reused.load_until([day], DATE, CUTOFF)

    def test_replacing_a_discovered_session_aborts_before_trading_on_new_data(self):
        first = self.source("1,X,S,100000000,1,1,100,2,,\n")
        for kind in ["plain", "parquet"]:
            with self.subTest(kind=kind):
                output = self.root / f"results-{kind}"
                second = self.root / "OrderLog20240301.txt"
                replacement = self.root / "other" / second.name
                replacement.parent.mkdir(exist_ok=True)
                for path, price in [(second, 101), (replacement, 999)]:
                    path.write_text(HEADER + f"1,X,S,100000000,1,1,{price},2,,\n")
                    if kind == "parquet":
                        with bt.AlternativeHistory(
                            [path], "20240301", CUTOFF, INSTRUMENTS, path.with_suffix(".parquet")
                        ):
                            pass
                if kind == "parquet":
                    second = second.with_suffix(".parquet")
                    replacement = replacement.with_suffix(".parquet")
                else:
                    self.assertEqual(second.stat().st_size, replacement.stat().st_size)
                os.utime(
                    replacement,
                    ns=(replacement.stat().st_atime_ns, second.stat().st_mtime_ns + 2_000_000_000),
                )

                def analysis(batch):
                    if batch["seq"][0].as_py() == 1:
                        replacement.replace(second)
                    return {"observed_seq": batch["seq"]}

                backtest = engine(strategies=[bt.Strategy("once_after_events", 2, "X", "buy", 1)])
                with self.assertRaisesRegex(RuntimeError, "changed after discovery"):
                    backtest.run_archives(
                        [first, second],
                        output,
                        bt.FeatureConfig(INSTRUMENTS, batch_size=1),
                        analysis,
                    )
                self.assertFalse(output.exists())
                self.assertFalse(list(self.root.glob(".backteste-*")))
                with self.assertRaisesRegex(RuntimeError, "Unavailable"):
                    backtest.submit_market_order(bt.MarketOrder("X", "buy", 1))

    def test_discarded_history_suffix_still_belongs_to_the_same_session(self):
        src = self.source("1,X,S,100000000,10,1,100,10,,\n")
        full = self.root / "complete.parquet"
        with bt.AlternativeHistory([src], DATE, CUTOFF, INSTRUMENTS, full) as branch:
            branch.submit(bt.OrderCommand.limit("100003000", "X", "sell", 11, 5, "105"))
        table = pq.read_table(full)
        bad = self.root / "damaged.parquet"
        for field, value in [
            ("session_date", "20240301"),
            ("cutoff_micros", 1),
            ("TIME", "100003000"),
        ]:
            with self.subTest(field=field):
                index = table.schema.get_field_index(field)
                values = table[field].to_pylist()
                values[1] = value
                column = pa.array(values, type=table.field(index).type)
                altered = table.set_column(index, table.field(index), column)
                pq.write_table(altered, bad, row_group_size=1, compression="zstd")
                diagnostic = f"row 2: .*{field}"
                with self.assertRaisesRegex(RuntimeError, diagnostic):
                    engine().load_until([bad], DATE, CUTOFF)
                with (
                    self.assertRaisesRegex(RuntimeError, diagnostic),
                    bt.AlternativeHistory([bad], DATE, CUTOFF, INSTRUMENTS, self.branch),
                ):
                    pass
                self.assertFalse(self.branch.exists())

    def test_generated_trade_legs_have_one_origin_even_across_row_groups(self):
        src = self.source("1,X,S,100000000,10,1,100,10,,\n")
        full = self.root / "complete.parquet"
        with bt.AlternativeHistory([src], DATE, CUTOFF, INSTRUMENTS, full) as branch:
            branch.submit(bt.OrderCommand.market(CUTOFF, "X", "buy", 11, 5))
        table = pq.read_table(full)
        origins = table["origin"].to_pylist()
        self.assertEqual(origins[-2:], ["generated", "generated"])
        origins[-1] = "rematched"
        index = table.schema.get_field_index("origin")
        mixed = table.set_column(index, table.field(index), pa.array(origins))
        self.reject_history(mixed, r"row 4: .*origin.*trade \d+")
        self.reject_history(table.slice(0, 3), r"incomplete synthetic trade \d+")

    def test_quoted_fields_cannot_swallow_malformed_numeric_tokens(self):
        zipped = self.root / "daily.zip"
        for symbol in ["X", "Y"]:
            for price, size in [('"1"2.3', "10"), ("12.3", '"1"0')]:
                with self.subTest(symbol=symbol, price=price, size=size):
                    with ZipFile(zipped, "w", compression=ZIP_DEFLATED) as archive:
                        archive.writestr(
                            self.path.name,
                            HEADER + '1,X,B,100000000,1,1,"10","1",,\r\n'
                            f"2,{symbol},S,100001000,2,1,{price},{size},,\r\n",
                        )
                    original = zipped.read_bytes()
                    with self.assertRaisesRegex(RuntimeError, "line 3: malformed CSV"):
                        engine().run_archives([zipped], self.output)
                    self.assertFalse(self.output.exists())
                    self.assertEqual(original, zipped.read_bytes())

    def test_opaque_symbols_keep_separate_liquidity(self):
        src = self.source(
            "1,X,S,100000000,10,1,100,2,,\n"
            '2," X ",S,100000001,12,1,10,5,,\n'
            "3,X,B,100000002,13,1,99,5,,\n"
        )
        backtest = engine(strategies=[bt.Strategy("once_after_events", 2, "X", "buy", 1)])
        report = backtest.run_archives([src], self.output)
        self.assertEqual(report.final_cash_rub, "900")
        self.assertEqual((report.event_count, report.skipped_count), (2, 1))
        with bt.AlternativeHistory(
            [src], DATE, CUTOFF, [*INSTRUMENTS, (" X ", 6, 0)], self.branch
        ) as history:
            self.assertEqual(history.snapshot(" X ").asks[0].price, "10")
            self.assertEqual(history.snapshot("X").asks[0].price, "100")
        self.assertEqual(pq.read_table(self.branch)["SECCODE"].to_pylist(), ["X", " X ", "X"])

    def test_skipped_symbol_cannot_hide_a_regressing_timestamp(self):
        src = self.source(
            "1,X,S,100000000,10,1,100,10,,\n"
            "2,Y,S,110000000,333,1,20,1,,\n"
            "3,X,S,100001000,10,0,100,10,,\n"
        )
        diagnostic = "line 4: decreasing TIME"
        with self.assertRaisesRegex(RuntimeError, diagnostic):
            engine().run_archives([src], self.output)
        with self.assertRaisesRegex(RuntimeError, diagnostic):
            engine().load_until([src], DATE, CUTOFF)
        for future in (True, False):
            with (
                self.assertRaisesRegex(RuntimeError, diagnostic),
                bt.AlternativeHistory(
                    [src], DATE, CUTOFF, INSTRUMENTS, self.branch, replay_future=future
                ),
            ):
                pass
            self.assertFalse(self.branch.exists())
        self.assertFalse(self.output.exists())

    def test_second_timestamps_retain_type_time_zone_and_validity(self):
        src = self.source(
            "1,X,S,100000000,10,1,100,10,,\n"
            "2,X,B,100000001,12,1,99,10,,\n"
            "3,X,S,100000002,13,1,101,10,,\n"
        )
        zones = {"plain": None, "utc": "UTC", "moscow": "Europe/Moscow"}

        def seconds(batch):
            self.assertEqual(len(batch), 3)
            return {
                name: pa.array([-1, None, 1729000000], type=pa.timestamp("s", tz=tz))
                for name, tz in zones.items()
            }

        cfg = bt.FeatureConfig(INSTRUMENTS)
        bt.calculate_features([src], cfg, self.output, seconds)
        table = pq.read_table(self.output / "features")
        for name, zone in zones.items():
            self.assertEqual(table[name].type, pa.timestamp("ms", tz=zone))
            self.assertEqual(
                table[name].cast(pa.int64()).to_pylist(), [-1000, None, 1729000000000]
            )

        def overflow(batch):
            return {"bad": pa.array([2**63 - 1] * len(batch), type=pa.timestamp("s"))}

        bad = self.root / "overflow"
        with self.assertRaisesRegex(RuntimeError, "timestamp overflow in bad"):
            bt.calculate_features([src], cfg, bad, overflow)
        self.assertFalse(bad.exists())

    def test_arrow_field_names_must_survive_the_c_interface(self):
        src = self.source(
            "1,X,S,100000000,10,1,100,10,,\n"
            "2,X,B,100000001,12,1,99,10,,\n"
        )

        def amounts(batch):
            units = "RUB" if batch["seq"][0].as_py() == 1 else "USD"
            return {f"amount\0{units}": batch["seq"]}

        cfg = bt.FeatureConfig(INSTRUMENTS, batch_size=1)
        with self.assertRaisesRegex(RuntimeError, "feature column"):
            bt.calculate_features([src], cfg, self.output, amounts)
        self.assertEqual(list(self.root.iterdir()), [src])

    def test_partial_sale_with_wide_basis_matches_an_independent_decimal_ledger(self):
        src = self.source(
            "1,X,S,100000000,10,1,234.567891,1000001,,\n"
            "2,X,B,100000001,12,1,234,1000001,,\n"
        )
        fee = Decimal("0.000123456789012345")
        with localcontext() as ctx:
            ctx.prec = 100
            cost = Decimal("234.567891") * 1000001 * (1 + fee)
            for sold in [999999, 1000000, 1000001]:
                with self.subTest(sold=sold):
                    backtest = engine(
                        "300000000",
                        fee_rate=str(fee),
                        strategies=[
                            bt.Strategy("once_after_events", 1, "X", "buy", 1000001),
                            bt.Strategy("once_after_events", 2, "X", "sell", sold),
                        ],
                    )
                    report = backtest.run_archives([src], self.root / f"sale-{sold}")
                    credit = 234 * sold * (1 - fee)
                    released = (
                        cost
                        if sold == 1000001
                        else (cost * sold / 1000001).quantize(
                            Decimal("1e-12"), rounding=ROUND_DOWN
                        )
                    )
                    self.assertEqual(
                        Decimal(report.final_cash_rub), 300000000 - cost + credit
                    )
                    self.assertEqual(Decimal(report.realized_pnl), credit - released)

    def test_trade_price_policy_is_shared_by_the_tree_and_ring_backends(self):
        for capacity in [None, 1]:
            for bid, ask, price, anomalies in [
                (100, 100, 90000, 1),
                (100, 100, 80, 1),
                (99, 101, 100, 1),
                (103, 99, 101, 0),
                (0, 98, 100, 0),
                (100, 0, 99, 0),
            ]:
                with self.subTest(bid=bid, ask=ask, price=price, capacity=capacity):
                    src = self.source(
                        f"1,X,S,100000000,10,1,{ask},10,,\n"
                        f"2,X,B,100001000,11,1,{bid},10,,\n"
                        f"3,X,S,100002000,10,2,{ask},10,1,{price}\n"
                        f"4,X,B,100002000,11,2,{bid},10,1,{price}\n"
                    )
                    report = engine(ring_capacity=capacity).run(src)
                    self.assertEqual(report.trade_price_anomalies, anomalies)
                    strict = engine(
                        ring_capacity=capacity, reject_trade_price_anomalies=True
                    )
                    if anomalies:
                        with self.assertRaisesRegex(
                            RuntimeError, "TradePriceOutsideLimit"
                        ):
                            strict.run_archives([src], self.output)
                        self.assertFalse(self.output.exists())
                    else:
                        self.assertEqual(strict.run(src).event_count, 4)
        src = self.source(
            "1,X,S,100000000,10,1,100,10,,\n"
            "2,X,B,100001000,11,1,100,10,,\n"
            "3,X,S,100002000,10,2,100,10,1,90000\n"
            "4,X,B,100002000,11,2,100,10,1,90000\n"
        )
        backtest = engine()
        backtest.run_archives([src], self.output)
        self.assertEqual(backtest.trade_price_anomalies, 1)
        summary = json.loads((self.output / "summary.json").read_text())
        self.assertEqual(summary["trade_price_anomalies"], 1)
        self.assertEqual(summary["sources"][0]["trade_price_anomalies"], 1)
