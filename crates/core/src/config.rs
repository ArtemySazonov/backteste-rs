use crate::decimal::{DEFAULT_MAX_EXECUTION_REPORTS, DEFAULT_MAX_POSITION};
use crate::Decimal;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationBoundary {
    EachRecord,
    CompletedTradePair,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeSchedule {
    pub rate: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImpactModel {
    pub per_unit: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayConfig {
    pub pending_trade_pair_limit: usize,
    pub completed_trade_pair_limit: usize,
    pub max_execution_reports: usize,
    pub max_position: u64,
    pub observation: ObservationBoundary,
    pub fee_schedule: FeeSchedule,
    pub impact: ImpactModel,
}
impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            pending_trade_pair_limit: 100_000,
            completed_trade_pair_limit: 1_000_000,
            max_execution_reports: DEFAULT_MAX_EXECUTION_REPORTS,
            max_position: DEFAULT_MAX_POSITION,
            observation: ObservationBoundary::CompletedTradePair,
            fee_schedule: FeeSchedule {
                rate: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
            impact: ImpactModel {
                per_unit: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
        }
    }
}
