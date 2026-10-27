# Execution and Accounting

## Liquidity model

The engine builds a private consumable liquidity view from currently visible non-zero-price levels. A buy sweeps asks from lowest price upward. A sell sweeps bids from highest price downward. Historical depth is not changed by a simulated order, but the private view is consumed by fills.

The private view refreshes only when a later historical event changes the affected price level. An unchanged level is not reused by repeated strategy orders. This is a simulator approximation. It is not exchange FIFO, matching, queue priority, or a claim that a historical order would have received the fill.

Zero-price levels remain visible in snapshots but are skipped as executable liquidity. An order can therefore return an unfilled remainder without an execution error.

## Exact arithmetic

Prices, cash, fees, impact, notional, and VWAP use the core `Decimal` type. Decimal text is parsed in base 10. Operations are checked for overflow, invalid scale, and division by zero. Binary floating point is not part of the accounting path.

For each fill with price $p$ and quantity $q$:

$$
N_i = p_i q_i,
\qquad F_i = N_i r,
\qquad I_i = q_i k
$$

where $r$ is `FeeSchedule.rate` and $k$ is `ImpactModel.per_unit`. Aggregate values are:

$$
N = \sum_i N_i,
\qquad F = \sum_i F_i,
\qquad I = \sum_i I_i.
$$

Reported VWAP is $N / \sum_i q_i$, truncated toward zero to 12 decimal places. The exact notional remains the basis for cash and fees. Impact is reported as `impact_proxy`; it is not added to the fill price or cash arithmetic.

Buy cash changes by $-(N+F)$. A buy fails with `InsufficientCash` when the resulting cash is negative. Sell cash changes by $+(N-F)$. Sell execution has no cash-floor check, so a fee rate above 100 percent can produce a negative cash change. This follows the configured formula and is not a realistic-fee assertion.

## Worked sweep

Assume a buy order for 12 units. The visible asks are 5 units at 100 and 7 units at 101. Configure `fee_rate="0.01"` and `impact_per_unit="0.2"`.

| Level | Quantity | Price | Notional | Fee | Impact |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 5 | 100 | 500 | 5 | 1 |
| 2 | 7 | 101 | 707 | 7.07 | 1.4 |
| Total | 12 | | 1207 | 12.07 | 2.4 |

The report has two fills, `remainder=0`, `fees="12.07"`, and `impact_proxy="2.4"`. VWAP is the 12-decimal truncated value of `1207 / 12`, or `100.583333333333`. Buy cash decreases by `1219.07`. The impact proxy does not add another `2.4` to that cash debit.

## Position and report limits

Sell quantity cannot exceed the simulated long position. The configured `max_position` bounds the post-fill position. `max_execution_reports` bounds retained reports. Pending and completed pair limits are separate. All caps must be positive in the Python constructor. A limit error occurs before the corresponding cash, position, or shadow-liquidity mutation.

There is no PnL report, mark-to-market value, realized/unrealized split, latency, cancel execution report, or exchange fee schedule. `RunReport` returns executions, final RUB cash, and event count. It does not return a portfolio valuation.

## Failure atomicity

An individual market-order validation or accounting failure does not commit that order's cash, position, liquidity, or report. A later feed, book, pairing, or execution failure does not roll back earlier successful events. `RunError::Poisoned` prevents reuse of a failed engine. Recreate the engine for a clean replay.