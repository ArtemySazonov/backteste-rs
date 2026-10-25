import io
import json
import threading

import pytest

import backteste_rs


HEADER = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"


def test_completed_trade_pair_limit_is_configurable_and_positive():
    config = backteste_rs.BacktestConfig(
        [("AAA", 2, 0)], "1000", completed_trade_pair_limit=7
    )
    assert config is not None
    with pytest.raises(ValueError, match="all caps must be positive"):
        backteste_rs.BacktestConfig([("AAA", 2, 0)], "1000", completed_trade_pair_limit=0)


def test_strategy_runs_multi_instrument_log_and_returns_exact_fill(tmp_path):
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
    path = tmp_path / "orders.csv"
    path.write_text(HEADER + rows, encoding="utf-8")
    result = backteste_rs.BacktestEngine(config).run(str(path))

    assert result.event_count == 2
    assert result.final_cash_rub == "989.75"
    assert len(result.executions) == 1
    execution = result.executions[0]
    assert execution.vwap == "10.25"
    assert execution.remainder == 0
    assert execution.fills[0].price == "10.25"
    assert execution.fills[0].quantity == 1


@pytest.mark.parametrize("side", ["hold", "BUY", ""])
def test_invalid_order_side_raises_value_error(side):
    with pytest.raises(ValueError, match="side must be 'buy' or 'sell'"):
        backteste_rs.MarketOrder("AAA", side, 1)


@pytest.mark.parametrize("quantity", [0])
def test_invalid_order_quantity_raises_value_error(quantity):
    with pytest.raises(ValueError, match="quantity must be positive"):
        backteste_rs.MarketOrder("AAA", "buy", quantity)


def test_invalid_configuration_decimal_raises_value_error():
    with pytest.raises(ValueError, match="invalid decimal"):
        backteste_rs.BacktestConfig([("AAA", 2, 0)], "not-money")


@pytest.mark.parametrize(
    ("field", "expected"),
    [
        ("engine", "stock"),
        ("market", "shares"),
        ("board", "TQBR"),
        ("security", "SBER"),
        ("lot_size", 10),
        ("minimum_tick", "0.01"),
        ("price_decimals", 2),
        ("currency", "RUB"),
        (
            "source_url",
            "https://iss.moex.com/iss/engines/stock/markets/shares/boards/TQBR/securities/SBER.json?iss.meta=off",
        ),
    ],
)
def test_iss_metadata_fetch_returns_expected_fields(monkeypatch, field, expected):
    payload = {
        "securities": {
            "columns": [
                "SECID",
                "BOARDID",
                "LOTSIZE",
                "DECIMALS",
                "MINSTEP",
                "CURRENCYID",
            ],
            "data": [
                ["SBER", "TQBR", 10, 2, "0.01", "RUB"],
                ["SBER", "FQBR", 100, 0, "1", "RUB"],
            ],
        }
    }
    monkeypatch.setattr(
        "urllib.request.urlopen",
        lambda url, timeout: io.BytesIO(json.dumps(payload).encode("utf-8")),
    )

    metadata = backteste_rs.IssInstrumentMetadata.fetch(
        "stock", "shares", "TQBR", "SBER"
    )

    assert getattr(metadata, field) == expected


@pytest.mark.parametrize(
    ("engine", "market", "board", "security"),
    [
        ("", "shares", "TQBR", "SBER"),
        ("stock", "shares/../", "TQBR", "SBER"),
        ("stock", "shares", "TQBR?", "SBER"),
        ("stock", "shares", "TQBR", "SBER#"),
    ],
)
def test_iss_metadata_fetch_rejects_invalid_url_segments(
    engine, market, board, security
):
    with pytest.raises(
        ValueError,
        match="must be non-empty URL-safe identifiers",
    ):
        backteste_rs.IssInstrumentMetadata.fetch(engine, market, board, security)


@pytest.mark.parametrize(
    "payload",
    [
        {},
        {"securities": {"data": []}},
        {"securities": {"columns": ["SECID"], "data": []}},
        {
            "securities": {
                "columns": [
                    "SECID",
                    "BOARDID",
                    "LOTSIZE",
                    "DECIMALS",
                    "MINSTEP",
                    "CURRENCYID",
                ],
                "data": [
                    ["SBER", "TQBR", 1, 2, "0.01", "RUB"],
                    ["SBER", "TQBR", 1, 2, "0.01", "RUB"],
                ],
            }
        },
        {
            "securities": {
                "columns": [
                    "SECID",
                    "BOARDID",
                    "LOTSIZE",
                    "DECIMALS",
                    "MINSTEP",
                    "CURRENCYID",
                ],
                "data": [["SBER", "TQBR", None, 2, "0.01", "RUB"]],
            }
        },
        {
            "securities": {
                "columns": [
                    "SECID",
                    "BOARDID",
                    "LOTSIZE",
                    "DECIMALS",
                    "MINSTEP",
                    "CURRENCYID",
                ],
                "data": [["SBER", "TQBR", 1, -1, "0.01", "RUB"]],
            }
        },
        {
            "securities": {
                "columns": [
                    "SECID",
                    "BOARDID",
                    "LOTSIZE",
                    "DECIMALS",
                    "MINSTEP",
                    "CURRENCYID",
                ],
                "data": [["SBER", "TQBR", 1, 2, "0", "RUB"]],
            }
        },
        {
            "securities": {
                "columns": [
                    "SECID",
                    "BOARDID",
                    "LOTSIZE",
                    "DECIMALS",
                    "MINSTEP",
                    "CURRENCYID",
                ],
                "data": [["SBER", "TQBR", 1, 2, "0.01", ""]],
            }
        },
    ],
)
def test_iss_metadata_fetch_rejects_malformed_or_invalid_responses(
    monkeypatch, payload
):
    monkeypatch.setattr(
        "urllib.request.urlopen",
        lambda url, timeout: io.BytesIO(json.dumps(payload).encode("utf-8")),
    )

    with pytest.raises(ValueError):
        backteste_rs.IssInstrumentMetadata.fetch("stock", "shares", "TQBR", "SBER")


def test_iss_metadata_fetch_uses_timeout_and_reports_network_errors(monkeypatch):
    def fail_request(url, timeout):
        assert timeout == 10
        raise OSError("offline")

    monkeypatch.setattr("urllib.request.urlopen", fail_request)

    with pytest.raises(RuntimeError, match="MOEX ISS request failed: OSError: offline"):
        backteste_rs.IssInstrumentMetadata.fetch("stock", "shares", "TQBR", "SBER")


def test_run_releases_gil_during_file_replay(tmp_path):
    config = backteste_rs.BacktestConfig([("AAA", 2, 0)], "1000")
    engine = backteste_rs.BacktestEngine(config)
    started = threading.Event()
    counter = [0]

    def worker():
        started.set()
        while not finished.is_set():
            counter[0] += 1

    finished = threading.Event()
    path = tmp_path / "orders.csv"
    with path.open("w", encoding="utf-8") as output:
        output.write(HEADER)
        for order_id in range(1, 100_001):
            output.write(
                f"{order_id},AAA,S,100000000,{order_id},1,10,1,,\n"
            )
    thread = threading.Thread(target=worker)
    thread.start()
    assert started.wait(timeout=1)
    before = counter[0]
    engine.run(str(path))
    finished.set()
    thread.join(timeout=1)

    assert not thread.is_alive()
    assert counter[0] > before