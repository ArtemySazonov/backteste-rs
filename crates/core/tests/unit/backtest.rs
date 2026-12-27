use super::*;

impl BacktestEngine {
    pub(crate) fn apply_event(&mut self, e: OrderEvent) -> Result<bool, RunError> {
        self.apply(&e)
    }
}
