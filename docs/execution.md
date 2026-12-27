# Execution and accounting

## Which operation to use

| Operation | Liquidity after the call | Portfolio effect |
| --- | --- | --- |
| `quote_market_order` | Historical depth retained | No booking |
| Market or IOC order in paper mode | Historical depth retained | Book actual fills and fees |
| Run with `quote_only=True` | Historical depth retained | No ledger or risk check |
| [Alternative history](alternative-history.md) | Scenario orders can consume or add depth | Separate order log for replay |

A buy visits the asks from cheapest to most expensive. A sell visits bids in reverse price order. The IOC limit is inclusive. Zero-price historical orders cannot supply priced liquidity. VWAP is the sum of price times executed units divided by executed units. An unfilled request has no VWAP. Every request reports the unfilled remainder.

For example, with two units offered at 10.25 and one unit requested, a paper buy spends 10.25 plus fees. A second request for three units still sees the two historical units and leaves a remainder of one. A source cancellation or trade may change this result.

## Risk and errors

The built-in paper account uses RUB, prohibits unbacked sales, and requires cash for filled value and fees. It checks the resulting position against the configured limit before booking. Execution uses checked decimals. A failed operation leaves that order's ledger and historical depth unchanged.

By default, insufficient cash, insufficient inventory and position-limit breaches appear as strategy rejections. Plain replay exposes rejection records. Archive replay writes them to the orders dataset. Set `fail_on_rejection=True` or call `set_fail_on_rejection(true)` before replay for the strict behavior of the development branch. A rejection then fails the run. Direct order methods return their errors to the caller in either mode.

Arithmetic failures, invalid source data, report limits and output failures abort replay. A failed run requires a fresh engine. Prior successful events are not rolled back in memory. An aborted archive job does not publish its staged output.

## Interpretation

The [accounting contract](core.md) defines fees, marking, cost basis and drawdown. Legacy impact fields are zero. Nonzero `impact_per_unit` is refused. Reusing displayed depth can overstate executable liquidity across repeated requests. The paper model makes no claim about exchange queue priority or causal market impact.
