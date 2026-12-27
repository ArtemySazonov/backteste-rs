# Upgrading to 0.3.0

The default book remains the tree. Rust callers constructing an `Observation` directly must supply `updated` and `session`. Existing native strategies inherit a no-op `on_execution` method. The new [TWAP example](blocks.md) is opt-in. The Python entry points remain compatible.

The Rust helpers `date_from_ymd` and `parse_session_date` return a `time::Date`. The first accepts numeric eight-digit ledger keys. The second requires exactly eight ASCII digits and preserves support for leading zeroes in four-digit years. Both use the Gregorian calendar. A valid date alone gives no information about trading hours or settlement.

## Moving from plain replay to archives

Existing `Strategy("once_after_events", ...)`, `BacktestConfig`, `BacktestEngine.run(path)` and `submit_market_order` calls still work. Plain replay accepts arbitrary filenames, requires all symbols to be configured and returns in-memory executions and rejection tuples (event count, symbol, reason). Use `submit_ioc_limit(order, limit_price)` to cap a direct order and `snapshot(symbol, depth)` to inspect historical levels.

For multi-day inputs, construct a fresh engine and call `run_archives(paths, output_dir)` once with all dates. This API filters symbols and persists fills, rejections and executions to disk. The returned report contains counts and metrics. Its `executions` and `rejections` lists are empty. Use `orders` and `fills` datasets for detailed results. Choose a new output path and a new engine for each independent run.

Use `calculate_features` for feature-only export. In combined runs, `BacktestConfig` controls all replay limits. `FeatureConfig` controls columns, depth, sampling and output batch size. Standalone feature export uses its own configured replay limits.

Rust callers can continue using the original strategy factory. New strategies should implement `NativeStrategy` with a borrowed observation. Level now includes `order_count`. Review exhaustive matches for new error variants. The completed trade limit reserves a slot on the first leg. Strategy risk failures are visible in reports and other execution failures abort replay. Use a fresh engine after any replay error.

Rust `ReplayConfig` struct literals that specify every field must now include `book_backend: OrderBookBackend::Tree` or use `..ReplayConfig::default()`. Older serialized configurations still load as trees. See [L3 storage](core.md#l3-storage) for ring sizing and Python options.

## Paper fill behavior change

Earlier builds consumed a private copy of depth. Paper orders now see all visible historical volume until the next market update. Remove any nonzero `impact_per_unit`. Existing impact fields return zero. Compare `executed_volume` and `vwap` on reports or in the orders table. For a request with no account effects use `quote_market_order` or configure `quote_only=True` for a full run. Use [AlternativeHistory](alternative-history.md) for experiments where one order must affect the next.
