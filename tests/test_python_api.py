import tempfile
import threading
import unittest
from pathlib import Path

import backteste_rs


HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"


class PythonApiTests(unittest.TestCase):
    def test_empty_instrument_rejected_at_strategy_construction(self):
        for symbol in ("", "  "):
            with self.assertRaises(ValueError):
                backteste_rs.Strategy.imbalance(symbol, 1, "0.5", 1)
            with self.assertRaises(ValueError):
                backteste_rs.Strategy("once_after_events", 1, symbol, "buy", 1)

    def test_completed_trade_pair_limit_is_configurable_and_positive(self):
        config = backteste_rs.BacktestConfig(
            [("AAA", 2, 0)], "1000", completed_trade_pair_limit=7
        )
        self.assertIsNotNone(config)
        with self.assertRaisesRegex(ValueError, "all caps must be positive"):
            backteste_rs.BacktestConfig(
                [("AAA", 2, 0)], "1000", completed_trade_pair_limit=0
            )

    def test_strategy_runs_multi_instrument_log_and_returns_exact_fill(self):
        rows = (
            "1,AAA,S,100000000,1,1,10.25,2,,\n"
            "2,BBB,S,100000000,2,1,20,1,,\n"
        )
        strategy = backteste_rs.Strategy("once_after_events", 2, "AAA", "buy", 1)
        config = backteste_rs.BacktestConfig(
            [("AAA", 2, 0), ("BBB", 2, 0)],
            "1000",
            observation="each_record",
            strategies=[strategy],
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "orders.csv"
            path.write_text(HEADER + rows, encoding="utf-8")
            result = backteste_rs.BacktestEngine(config).run(str(path))

        self.assertEqual(result.event_count, 2)
        self.assertEqual(result.final_cash_rub, "989.75")
        self.assertEqual(len(result.executions), 1)
        execution = result.executions[0]
        self.assertEqual(execution.vwap, "10.25")
        self.assertEqual(execution.remainder, 0)
        self.assertEqual(execution.fills[0].price, "10.25")
        self.assertEqual(execution.fills[0].quantity, 1)

    def test_invalid_configuration_and_order_raise_value_error(self):
        with self.assertRaisesRegex(ValueError, "side must be 'buy' or 'sell'"):
            backteste_rs.MarketOrder("AAA", "hold", 1)
        with self.assertRaisesRegex(ValueError, "quantity must be positive"):
            backteste_rs.MarketOrder("AAA", "buy", 0)
        with self.assertRaisesRegex(ValueError, "invalid decimal"):
            backteste_rs.BacktestConfig([("AAA", 2, 0)], "not-money")

    def test_run_releases_gil_during_file_replay(self):
        config = backteste_rs.BacktestConfig([("AAA", 2, 0)], "1000")
        engine = backteste_rs.BacktestEngine(config)
        started = threading.Event()
        counter = [0]

        def worker():
            started.set()
            while not finished.is_set():
                counter[0] += 1

        finished = threading.Event()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "orders.csv"
            with path.open("w", encoding="utf-8") as output:
                output.write(HEADER)
                for order_id in range(1, 100_001):
                    output.write(
                        f"{order_id},AAA,S,100000000,{order_id},1,10,1,,\n"
                    )
            thread = threading.Thread(target=worker)
            thread.start()
            self.assertTrue(started.wait(timeout=1))
            before = counter[0]
            engine.run(str(path))
            finished.set()
            thread.join(timeout=1)

        self.assertFalse(thread.is_alive())
        self.assertGreater(counter[0], before)


if __name__ == "__main__":
    unittest.main()