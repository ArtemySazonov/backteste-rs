"""Failures at the PyO3 boundary must not mutate a book or publish output."""

import pytest

import backteste_rs as bt


INSTRUMENTS = [("X", 2, 0)]
DAY = "20240229"
TIME = "100000000"


@pytest.fixture
def log(tmp_path):
    path = tmp_path / f"OrderLog{DAY}.csv"
    path.write_text(
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
        "1,X,S,100000000,1,1,10,3,,\n"
        "2,X,S,100000000,2,1,11,2,,\n",
        encoding="utf-8",
    )
    return path


@pytest.mark.parametrize(
    "specs",
    [[], [(" ", 0, 0)], [("X", 39, 0)], [("X", 0, 39)], INSTRUMENTS * 2],
)
def test_instrument_validation_is_shared(specs):
    with pytest.raises(ValueError):
        bt.FeatureConfig(specs)
    with pytest.raises(ValueError):
        bt.BacktestConfig(specs, "10")


@pytest.mark.parametrize(
    "options",
    [
        {"observation": "before_trade"},
        {"fee_rate": "-0.01"},
        {"max_position": 0},
        {"max_live_orders": 0},
        {"completed_trade_pair_limit": 0},
        {"pending_trade_pair_limit": 0},
        {"max_execution_reports": 0},
    ],
)
def test_engine_rejects_bad_risk_and_sampling_settings(options):
    with pytest.raises(ValueError):
        bt.BacktestConfig(INSTRUMENTS, "10", **options)


@pytest.mark.parametrize(
    "strategy",
    [
        lambda: bt.Strategy("unknown", 1, "X", "buy", 1),
        lambda: bt.Strategy("once_after_events", 1, " ", "buy", 1),
        lambda: bt.Strategy.imbalance(" ", 1, "0.5", 1),
        lambda: bt.Strategy("once_after_events", 0, "X", "buy", 1),
        lambda: bt.Strategy("once_after_events", 1, "X", "buy", 0),
        lambda: bt.Strategy.imbalance("X", 0, "0.5", 1),
        lambda: bt.Strategy.imbalance("X", 1, "1.01", 1),
        lambda: bt.Strategy.imbalance("X", 1, "0", 1),
    ],
)
def test_strategy_configuration_fails_before_replay(strategy):
    with pytest.raises(ValueError):
        strategy()


def test_immutable_strategy_attributes_have_consistent_defaults():
    once = bt.Strategy("once_after_events", 2, "X", "buy", 3, limit_price="10")
    assert (once.kind, once.instrument, once.side) == ("once_after_events", "X", "buy")
    assert (once.after_events, once.quantity, once.limit_price) == (2, 3, "10")
    assert (once.depth, once.threshold) == (0, None)
    signal = bt.Strategy.imbalance("X", 5, "0.2", 7)
    assert (signal.depth, signal.threshold, signal.side) == (5, "0.2", "both")
    assert (signal.after_events, signal.limit_price) == (0, None)
    with pytest.raises(AttributeError):
        signal.threshold = "1"


@pytest.mark.parametrize(
    "command",
    [
        lambda: bt.OrderCommand.market(TIME, "X", "buy", 3, 0),
        lambda: bt.OrderCommand.limit(TIME, "X", "buy", 3, 0, "10"),
        lambda: bt.OrderCommand.cancel(TIME, " ", "buy", 3),
        lambda: bt.OrderCommand.cancel("240000000", "X", "buy", 3),
    ],
)
def test_invalid_commands_are_rejected_before_submission(command):
    with pytest.raises(ValueError):
        command()


def test_failed_queries_leave_the_loaded_book_unchanged(log):
    engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "1"))
    engine.load_until([log], DAY, TIME)
    order = bt.MarketOrder("X", "buy", 1)
    with pytest.raises(ValueError, match="depth"):
        engine.snapshot("X", 0)
    with pytest.raises(RuntimeError, match="unknown instrument"):
        engine.snapshot("Y")
    with pytest.raises(RuntimeError, match="UnknownInstrument"):
        engine.quote_market_order(bt.MarketOrder("Y", "buy", 1))
    with pytest.raises(RuntimeError, match="InsufficientCash"):
        engine.submit_ioc_limit(order, "10")
    snapshot = engine.snapshot("X")
    assert (snapshot.instrument, snapshot.sequence, snapshot.completeness) == (
        "X", 2, "UnknownStartup"
    )
    assert [(level.price, level.visible) for level in snapshot.asks] == [("10", 3), ("11", 2)]
    assert engine.quote_market_order(order).vwap == "10"


def test_rejected_command_batch_drops_all_staged_history(log, tmp_path):
    path = tmp_path / "fork.parquet"
    before = log.read_bytes()
    history = bt.AlternativeHistory([log], DAY, TIME, INSTRUMENTS, path)
    with pytest.raises(ValueError, match="depth"):
        history.snapshot("X", 0)
    commands = [
        bt.OrderCommand.market(TIME, "X", "buy", 11, 4),
        bt.OrderCommand.cancel(TIME, "X", "sell", 1),
    ]
    with pytest.raises(RuntimeError, match="unknown order"):
        history.submit_many(commands)
    with pytest.raises(RuntimeError, match="closed"):
        history.snapshot("X")
    with pytest.raises(RuntimeError, match="closed"):
        history.advance_to(TIME)
    with pytest.raises(RuntimeError, match="closed"):
        history.finish()
    assert log.read_bytes() == before
    assert list(tmp_path.iterdir()) == [log]


def test_history_quote_overflow_does_not_consume_depth(log, tmp_path):
    log.write_text(log.read_text().replace(",10,3,", f",{2**127 - 1},3,").replace(",11,2,", ",0,2,"))
    path = tmp_path / "fork.parquet"
    history = bt.AlternativeHistory([log], DAY, TIME, INSTRUMENTS, path)
    with pytest.raises(RuntimeError, match="Overflow"):
        history.quote_market_order(bt.MarketOrder("X", "buy", 3))
    assert history.snapshot("X").asks[-1].visible == 3
    history.abort()
    assert not path.exists()


@pytest.mark.parametrize(
    "options",
    [{"max_live_orders": 0}, {"pending_trade_pair_limit": 0}, {"completed_trade_pair_limit": 0}],
)
def test_history_caps_and_output_path_are_validated_up_front(log, tmp_path, options):
    with pytest.raises(ValueError, match="replay limits"):
        bt.AlternativeHistory([log], DAY, TIME, INSTRUMENTS, tmp_path / "fork.parquet", **options)
    with pytest.raises(RuntimeError, match="parquet"):
        bt.AlternativeHistory([log], DAY, TIME, INSTRUMENTS, tmp_path / "invalid.csv")


@pytest.mark.parametrize(
    ("response", "message"),
    [(None, "dict"), ([], "dict"), ({}, "no columns")],
)
def test_bad_batched_feature_output_is_never_published(log, tmp_path, response, message):
    output = tmp_path / "analysis"
    with pytest.raises(RuntimeError, match=message):
        bt.calculate_features(
            [log], bt.FeatureConfig(INSTRUMENTS), output, python_features=lambda _: response
        )
    assert not output.exists()


def test_feature_and_replay_selection_must_agree(log, tmp_path):
    output = tmp_path / "analysis"
    engine = bt.BacktestEngine(bt.BacktestConfig(INSTRUMENTS, "100"))
    with pytest.raises(RuntimeError, match="instruments must match"):
        engine.run_archives([log], output, features=bt.FeatureConfig([("Y", 2, 0)]))
    with pytest.raises(RuntimeError, match="requires feature configuration"):
        engine.run_archives([log], output, python_features=lambda batch: {})
    with pytest.raises(RuntimeError, match="no events"):
        bt.calculate_features([log], bt.FeatureConfig([("Y", 2, 0)]), output)
    assert not output.exists()


def test_strategy_templates_and_lazy_executions_are_independent_across_engines(log):
    plan = bt.Strategy("once_after_events", 1, "X", "buy", 2)
    config = bt.BacktestConfig(INSTRUMENTS, "100", observation="each_record", strategies=[plan])
    for _ in range(2):
        report = bt.BacktestEngine(config).run(log)
        first = report.executions
        assert [(fill.price, fill.quantity) for fill in first[0].fills] == [("10", 2)]
        first.clear()
        assert report.executions[0].executed_volume == 2


def test_sparse_export_emits_only_the_second_observation(log, tmp_path):
    import pyarrow.parquet as pq

    output = tmp_path / "sampled"
    features = bt.FeatureConfig(INSTRUMENTS, features=["top_of_book"], every=2)
    report = bt.calculate_features([log], features, output)
    assert (report.event_count, report.feature_count) == (2, 1)
    assert pq.read_table(output / "features", columns=["seq"])["seq"].to_pylist() == [2]


def test_fatal_sweep_overflow_cannot_be_recorded_as_a_risk_rejection(log, tmp_path):
    log.write_text(log.read_text().replace(",10,3,", f",{2**127 - 1},3,"))
    before = log.read_bytes()
    output = tmp_path / "overflow"
    config = bt.BacktestConfig(
        INSTRUMENTS,
        "100",
        observation="each_record",
        strategies=[bt.Strategy("once_after_events", 1, "X", "buy", 3)],
    )
    engine = bt.BacktestEngine(config)
    with pytest.raises(RuntimeError, match="Overflow"):
        engine.run_archives([log], output)
    assert not output.exists()
    assert log.read_bytes() == before
