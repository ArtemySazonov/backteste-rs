"""Risk failures remain inspectable in both replay modes."""

import json
from zipfile import ZipFile

import pytest

import backteste_rs as bt


@pytest.mark.parametrize("strict", [False, True])
def test_archive_rejection_policy_cannot_publish_partial_results(tmp_path, strict):
    path = tmp_path / "source.zip"
    with ZipFile(path, "w") as archive:
        archive.writestr(
            "OrderLog20200218.csv",
            "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
            "1,AAA,S,100000000,1,1,100,2,,\n"
            "2,AAA,S,100000001,2,1,99,1,,\n",
        )
    original = path.read_bytes()
    output = tmp_path / "report"
    config = bt.BacktestConfig(
        [("AAA", 2, 0)],
        "10",
        observation="each_record",
        strategies=[bt.Strategy("once_after_events", 1, "AAA", "buy", 1)],
        fail_on_rejection=strict,
    )
    assert config.fail_on_rejection is strict
    engine = bt.BacktestEngine(config)
    if strict:
        with pytest.raises(RuntimeError, match="InsufficientCash"):
            engine.run_archives([path], output)
        assert list(tmp_path.iterdir()) == [path]
        with pytest.raises(RuntimeError):
            engine.submit_market_order(bt.MarketOrder("AAA", "buy", 1))
    else:
        report = engine.run_archives([path], output)
        assert report.rejection_count == 1
        assert report.execution_count == 0
        assert report.event_count == 2
        assert report.final_cash_rub == "10"
        summary = json.loads((output / "summary.json").read_text())
        assert summary["config"]["fail_on_rejection"] is False
    assert path.read_bytes() == original
