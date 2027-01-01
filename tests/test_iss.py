"""The setup helper must never fetch during replay or choose the wrong board."""

import io
import json
from unittest.mock import Mock

import pytest

import backteste_rs as bt

FIELDS = ["SECID", "BOARDID", "LOTSIZE", "DECIMALS", "MINSTEP", "CURRENCYID"]
ROW = ["SBER", "TQBR", 10, 2, "0.01", "RUB"]
URL = "https://iss.moex.com/iss/engines/stock/markets/shares/boards/TQBR/securities/SBER.json?iss.meta=off"


def response(monkeypatch, payload):
    if not isinstance(payload, bytes):
        payload = json.dumps(payload).encode()
    stream = io.BytesIO(payload)
    request = Mock(return_value=stream)
    monkeypatch.setattr("urllib.request.urlopen", request)
    return stream, request


def fetch():
    return bt.IssInstrumentMetadata.fetch("stock", "shares", "TQBR", "SBER")


def test_board_metadata_is_exact_read_only_and_never_resizes_historical_orders(
    monkeypatch, tmp_path
):
    other = ["SBER", "FQBR", 100, 0, "1", "RUB"]
    stream, request = response(
        monkeypatch, {"securities": {"columns": FIELDS[::-1], "data": [other[::-1], ROW[::-1]]}}
    )
    meta = fetch()
    assert stream.closed
    assert (meta.engine, meta.market, meta.board, meta.security) == (
        "stock",
        "shares",
        "TQBR",
        "SBER",
    )
    assert (meta.lot_size, meta.minimum_tick, meta.price_decimals, meta.currency) == (
        10,
        "0.01",
        2,
        "RUB",
    )
    assert meta.source_url == URL
    assert meta.retrieved_at.startswith("unix-seconds:")
    assert "does not validate historical" in meta.historical_limit
    with pytest.raises(AttributeError):
        meta.lot_size = 100

    with pytest.raises(ValueError, match="must match a configured instrument"):
        bt.BacktestConfig([("OTHER", 2, 0)], "1000", iss_metadata=[meta])
    cfg = bt.BacktestConfig(
        [("SBER", 2, 0)],
        "1000",
        observation="each_record",
        strategies=[bt.Strategy("once_after_events", 1, "SBER", "buy", 1)],
        iss_metadata=[meta],
    )
    assert cfg.iss_metadata[0].lot_size == 10
    path = tmp_path / "orders.csv"
    path.write_text(
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
        "1,SBER,S,100000000,1,1,100,1,,\n",
        encoding="utf-8",
    )
    report = bt.BacktestEngine(cfg).run(path)
    assert report.final_cash_rub == "900"
    assert report.executions[0].executed_volume == 1
    request.assert_called_once_with(URL, timeout=10)


@pytest.mark.parametrize("cash, failure", [("1", "InsufficientCash"), ("1000", "TradePriceOutsideLimit")])
def test_current_metadata_does_not_override_strict_replay_policies(
    tmp_path, monkeypatch, cash, failure
):
    _, request = response(monkeypatch, {"securities": {"columns": FIELDS, "data": [ROW]}})
    config = bt.BacktestConfig(
        [("SBER", 2, 0)],
        cash,
        observation="each_record",
        strategies=[bt.Strategy("once_after_events", 1, "SBER", "buy", 1)],
        iss_metadata=[fetch()],
        fail_on_rejection=True,
        reject_trade_price_anomalies=True,
    )
    source = tmp_path / "OrderLog20200218.csv"
    source.write_text(
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
        "1,SBER,S,100000000,1,1,100,1,,\n"
        "2,SBER,B,100000001,2,1,100,1,,\n"
        "3,SBER,S,100000002,1,2,100,1,7,101\n"
        "4,SBER,B,100000002,2,2,100,1,7,101\n",
        encoding="utf-8",
    )
    with pytest.raises(RuntimeError, match=failure):
        bt.BacktestEngine(config).run_archives([source], tmp_path / "result")
    assert list(tmp_path.iterdir()) == [source]
    request.assert_called_once_with(URL, timeout=10)


@pytest.mark.parametrize(
    "segments",
    [
        ("", "shares", "TQBR", "SBER"),
        ("stock", "shares/../", "TQBR", "SBER"),
        ("stock", "shares", "TQBR?", "SBER"),
        ("stock", "shares", "TQBR", "SBER#"),
    ],
)
def test_invalid_url_segments_fail_before_io(monkeypatch, segments):
    _, request = response(monkeypatch, {})
    with pytest.raises(ValueError, match="must be non-empty URL-safe identifiers"):
        bt.IssInstrumentMetadata.fetch(*segments)
    request.assert_not_called()


@pytest.mark.parametrize(
    "payload",
    [
        b"malformed",
        {},
        {"securities": {"data": []}},
        {"securities": {"columns": ["SECID"], "data": []}},
        {"securities": {"columns": FIELDS, "data": []}},
        {"securities": {"columns": FIELDS, "data": [ROW, ROW]}},
        {"securities": {"columns": FIELDS, "data": [ROW[:2]]}},
        {"securities": {"columns": FIELDS + ["BOARDID"], "data": [ROW]}},
        {"securities": {"columns": FIELDS, "data": [["SBER", "FQBR", *ROW[2:]]]}},
        b" " * (1_048_576 + 1),
    ],
    ids=[
        "invalid-json",
        "no-block",
        "no-columns",
        "missing-fields",
        "empty",
        "ambiguous",
        "truncated",
        "duplicate-column",
        "wrong-board",
        "oversized",
    ],
)
def test_invalid_payloads_close_the_response(monkeypatch, payload):
    stream, _ = response(monkeypatch, payload)
    with pytest.raises(ValueError):
        fetch()
    assert stream.closed


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("LOTSIZE", None),
        ("LOTSIZE", 0),
        ("LOTSIZE", 1.5),
        ("DECIMALS", -1),
        ("DECIMALS", 39),
        ("DECIMALS", None),
        ("MINSTEP", "0"),
        ("MINSTEP", -1),
        ("MINSTEP", "nan"),
        ("CURRENCYID", ""),
        ("CURRENCYID", "  "),
        ("CURRENCYID", 3),
    ],
)
def test_invalid_metadata_fields(monkeypatch, field, value):
    row = ROW.copy()
    row[FIELDS.index(field)] = value
    response(monkeypatch, {"securities": {"columns": FIELDS, "data": [row]}})
    with pytest.raises(ValueError, match=field):
        fetch()


def test_fetch_reports_timeout_and_closes_failed_reads(monkeypatch):
    failed = Mock(side_effect=OSError("offline"))
    monkeypatch.setattr("urllib.request.urlopen", failed)
    with pytest.raises(RuntimeError, match="MOEX ISS request failed: OSError: offline"):
        fetch()
    failed.assert_called_once_with(URL, timeout=10)
    stream = Mock()
    stream.read.side_effect = TimeoutError("timeout")
    monkeypatch.setattr("urllib.request.urlopen", Mock(return_value=stream))
    with pytest.raises(RuntimeError, match="MOEX ISS response failed"):
        fetch()
    stream.close.assert_called_once_with()
