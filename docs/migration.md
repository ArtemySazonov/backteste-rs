# Upgrading backteste-rs

## 0.5.0rc2 development candidate

Pin `0.5.0-rc.2` in Cargo and `0.5.0rc2` for Python. The [clocked StraML API](straml.md#standalone-decision-clock) adds `Program::compile` and `on_clock` for Rust hosts. Existing `Strategy` callers retain their quote boundaries and external parameter binding. To migrate, bind constants in the declaration, choose a fixed clock origin, sample only eligible as-of data and return an explicit decision. Retest any warm-up or gap behaviour. An inventory target is expressed in units, whereas a buy or sell specifies lots. The Python signatures and archive format are unchanged.

## 0.5.0rc1 development candidate

This is the first candidate with the opt-in Rust [StraML module](straml.md). Version 0.4.1 has no StraML compiler. Bind parameters with `straml::Strategy::compile` and pass the result to `add_strategy` or call `on_quote` directly. Existing strategy factories and Python bindings are unchanged. Vendored builds need the updated core and its `peg` dependency.

Use `0.5.0-rc.1` for Cargo and `0.5.0rc1` for Python. The [release guide](release.md) explains how these correspond to the same candidate.

## Changes in 0.4.1

The first packaged release is 0.4.1. The 0.4.0 tag was kept for provenance after CI detected a checkout that lost the tag annotation. No engine behaviour changed between these two tags.

## Changes in 0.4.0

Install the [GitHub package](release.md) by digest. Keep the four local crates at the same version. The default engine counts trades outside a positive order-price limit. Inspect `trade_price_anomalies` or pass `reject_trade_price_anomalies=True` to stop at the first discrepancy. This setting is independent of `fail_on_rejection` and the optional current ISS snapshot. Cash, position and attribution calculations use checked exact arithmetic. A failed archive run leaves the previous inputs intact.

## Changes in 0.3.0

The default book remains the tree. Rust callers constructing an `Observation` directly must supply `updated` and `session`. Existing native strategies inherit a no-op `on_execution` method. The new [TWAP example](blocks.md) is opt-in. Existing streaming calls retain their argument order.

The Rust helpers `date_from_ymd` and `parse_session_date` return a `time::Date`. The first accepts numeric eight-digit ledger keys. The second requires exactly eight ASCII digits and preserves support for leading zeroes in four-digit years. Both use the Gregorian calendar. A valid date alone gives no information about trading hours or settlement.

## Combining the streaming and development APIs

Keep the four crates and the Python distribution on the same release. Python builds use the locked PyO3 0.29 release. Use `backteste_rs.__version__` to check the installed extension. Older 0.1.0 wheels lack `FeatureConfig`, `calculate_features`, `OrderCommand` and `AlternativeHistory`.

The optional [current ISS metadata](python.md#current-moex-iss-metadata) must be passed by keyword as `iss_metadata=[snapshot]`. The positional argument after `completed_trade_pair_limit` remains `max_live_orders`. The current metadata cannot change historical order sizes or prices.

The default records strategy risk rejections in reports. For strict runs, use `BacktestConfig(..., fail_on_rejection=True)` or call `engine.set_fail_on_rejection(true)?` before the first observation in Rust. This preserves the development branch's abort behavior. Direct order submissions still return errors. Malformed input and unexpected execution failures always stop replay.

## Moving from plain replay to archives

Existing `Strategy("once_after_events", ...)`, `BacktestConfig`, `BacktestEngine.run(path)` and `submit_market_order` calls still work. Plain replay accepts arbitrary filenames, requires all symbols to be configured and returns in-memory executions and rejection tuples (event count, symbol, reason). Use `submit_ioc_limit(order, limit_price)` to cap a direct order and `snapshot(symbol, depth)` to inspect historical levels.

For multi-day inputs, construct a fresh engine and call `run_archives(paths, output_dir)` once with all dates. This API filters symbols and persists fills, rejections and executions to disk. The returned report contains counts and metrics. Its `executions` and `rejections` lists are empty. Use `orders` and `fills` datasets for detailed results. Choose a new output path and a new engine for each independent run.

Use `calculate_features` for feature-only export. In combined runs, `BacktestConfig` controls all replay limits. `FeatureConfig` controls columns, depth, sampling and output batch size. Standalone feature export uses its own configured replay limits.

Rust callers can continue using the original strategy factory. New strategies should implement `NativeStrategy` with a borrowed observation. Level now includes `order_count`. Review exhaustive matches for new error variants. The completed trade limit reserves a slot on the first leg. Strategy risk failures are visible in reports and other execution failures abort replay. Use a fresh engine after any replay error.

Rust `ReplayConfig` struct literals that specify every field must now include `book_backend: OrderBookBackend::Tree` or use `..ReplayConfig::default()`. Older serialized configurations still load as trees. See [L3 storage](core.md#l3-storage) for ring sizing and Python options.

## Paper fill behavior change

Earlier builds consumed a private copy of depth. Paper orders now see all visible historical volume until the next market update. Remove any nonzero `impact_per_unit`. Existing impact fields return zero. Compare `executed_volume` and `vwap` on reports or in the orders table. For a request with no account effects use `quote_market_order` or configure `quote_only=True` for a full run. Use [AlternativeHistory](alternative-history.md) for experiments where one order must affect the next.
