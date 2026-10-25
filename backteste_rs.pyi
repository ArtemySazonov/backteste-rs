from typing import Optional, Sequence
class IssInstrumentMetadata:
    engine: str
    market: str
    board: str
    security: str
    lot_size: int
    minimum_tick: str
    price_decimals: int
    currency: str
    retrieved_at: str
    source_url: str
    historical_limit: str

    @staticmethod
    def fetch(engine: str, market: str, board: str, security: str) -> IssInstrumentMetadata: ...




class Strategy:
    def __init__(
        self,
        kind: str,
        after_events: int,
        instrument: str,
        side: str,
        quantity: int,
    ) -> None: ...


class BacktestConfig:
    iss_metadata: list[IssInstrumentMetadata]

    def __init__(
        self,
        instruments: Sequence[tuple[str, int, int]],
        starting_cash_rub: str,
        fee_rate: str = "0",
        impact_per_unit: str = "0",
        pending_trade_pair_limit: int = 100_000,
        max_execution_reports: int = 1_000_000,
        max_position: int = 1_000_000_000,
        observation: str = "completed_trade_pair",
        strategies: Sequence[Strategy] = (),
        completed_trade_pair_limit: int = 1_000_000,
        iss_metadata: Sequence[IssInstrumentMetadata] = (),
    ) -> None: ...


class MarketOrder:
    def __init__(self, instrument: str, side: str, quantity: int) -> None: ...


class Fill:
    price: str
    quantity: int
    fee: str
    impact: str


class ExecutionReport:
    fills: list[Fill]
    vwap: Optional[str]
    remainder: int
    fees: str
    impact_proxy: str


class RunReport:
    executions: list[ExecutionReport]
    final_cash_rub: str
    event_count: int


class BacktestEngine:
    def __init__(self, config: BacktestConfig) -> None: ...
    def run(self, path: str) -> RunReport: ...
    def submit_market_order(self, order: MarketOrder) -> ExecutionReport: ...
