from os import PathLike
from typing import Any, Callable, Optional, Sequence, Union

_Path = Union[str, PathLike[str]]
_Instruments = Sequence[tuple[str, int, int]]
_Transform = Callable[[Any], dict[str, Any]]  # pyarrow.RecordBatch -> new Arrow arrays

class Strategy:
    kind: str
    after_events: int
    instrument: str
    side: str
    quantity: int
    depth: int
    threshold: Optional[str]
    limit_price: Optional[str]
    def __init__(
        self, kind: str, after_events: int, instrument: str, side: str, quantity: int,
        *, limit_price: Optional[str] = None,
    ) -> None: ...
    @staticmethod
    def imbalance(instrument: str, depth: int, threshold: str, quantity: int) -> Strategy: ...

class BacktestConfig:
    def __init__(
        self, instruments: _Instruments, starting_cash_rub: str,
        fee_rate: str = "0", impact_per_unit: str = "0",
        pending_trade_pair_limit: int = 100_000,
        max_execution_reports: int = 1_000_000, max_position: int = 1_000_000_000,
        observation: str = "completed_trade_pair", strategies: Sequence[Strategy] = (),
        completed_trade_pair_limit: int = 1_000_000, max_live_orders: int = 5_000_000,
    ) -> None: ...

class FeatureConfig:
    def __init__(
        self, instruments: _Instruments, features: Optional[Sequence[str]] = None,
        depth: int = 5, batch_size: int = 65536, every: int = 1,
        interval_micros: Optional[int] = None, *, pending_trade_pair_limit: int = 100_000,
        completed_trade_pair_limit: int = 1_000_000, max_live_orders: int = 5_000_000,
    ) -> None: ...

class MarketOrder:
    instrument: str
    side: str
    quantity: int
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
    rejections: list[tuple[int, str, str]]
    event_count: int
    skipped_count: int
    feature_count: int
    execution_count: int
    rejection_count: int
    final_cash_rub: str
    final_equity_rub: str
    realized_pnl: str
    unrealized_pnl: str
    max_drawdown: str
    total_return: str
    turnover: str

class Level:
    price: str
    visible: int
    order_count: int

class BookSnapshot:
    instrument: str
    sequence: int
    bids: list[Level]
    asks: list[Level]
    completeness: str

class BacktestEngine:
    def __init__(self, config: BacktestConfig) -> None: ...
    def run(self, path: _Path) -> RunReport: ...
    def run_archives(
        self, paths: Sequence[_Path], output_dir: _Path,
        features: Optional[FeatureConfig] = None, python_features: Optional[_Transform] = None,
    ) -> RunReport: ...
    def snapshot(self, instrument: str, depth: int = 10) -> BookSnapshot: ...
    def submit_market_order(self, order: MarketOrder) -> ExecutionReport: ...
    def submit_ioc_limit(self, order: MarketOrder, limit_price: str) -> ExecutionReport: ...

def calculate_features(
    paths: Sequence[_Path], config: FeatureConfig, output_dir: _Path,
    python_features: Optional[_Transform] = None,
) -> RunReport: ...
