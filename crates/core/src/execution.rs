use crate::{BacktestEngine, Decimal, ExecutionError, ExecutionReport, Fill, MarketOrder, Side};

impl BacktestEngine {
    pub fn submit_market_order(
        &mut self,
        order: MarketOrder,
    ) -> Result<ExecutionReport, ExecutionError> {
        if self.executions.len() >= self.config.replay.max_execution_reports {
            return Err(ExecutionError::ReportLimit);
        }
        if order.quantity == 0 {
            return Err(ExecutionError::InvalidQuantity);
        }
        if order.side == Side::Sell
            && self.positions.get(&order.instrument).copied().unwrap_or(0) < order.quantity
        {
            return Err(ExecutionError::InsufficientPosition);
        }
        let (bids, asks) = self
            .liquidity
            .get(&order.instrument)
            .ok_or(ExecutionError::UnknownInstrument)?;
        let levels = if order.side == Side::Buy { asks } else { bids };
        let mut remaining = order.quantity;
        let mut fills = Vec::new();
        let mut notional = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let mut fees = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let mut impact_total = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let prices: Vec<_> = if order.side == Side::Buy {
            levels.keys().copied().collect()
        } else {
            levels.keys().rev().copied().collect()
        };
        for price in prices {
            if remaining == 0 {
                break;
            }
            if price.coefficient() == 0 {
                continue;
            }
            let available = if order.side == Side::Buy {
                self.liquidity.get(&order.instrument).unwrap().1.get(&price)
            } else {
                self.liquidity.get(&order.instrument).unwrap().0.get(&price)
            }
            .copied()
            .unwrap_or(0);
            let quantity = remaining.min(available);
            if quantity == 0 {
                continue;
            }
            let value = price
                .checked_mul_u64(quantity)
                .map_err(|_| ExecutionError::Overflow)?;
            let fee = value
                .checked_mul(self.config.replay.fee_schedule.rate)
                .map_err(|_| ExecutionError::Overflow)?;
            let impact = self
                .config
                .replay
                .impact
                .per_unit
                .checked_mul_u64(quantity)
                .map_err(|_| ExecutionError::Overflow)?;
            notional = notional
                .checked_add(value)
                .map_err(|_| ExecutionError::Overflow)?;
            fees = fees
                .checked_add(fee)
                .map_err(|_| ExecutionError::Overflow)?;
            impact_total = impact_total
                .checked_add(impact)
                .map_err(|_| ExecutionError::Overflow)?;
            fills.push(Fill {
                price,
                quantity,
                fee,
                impact,
            });
            remaining -= quantity;
        }
        let total = notional
            .checked_add(fees)
            .map_err(|_| ExecutionError::Overflow)?;
        let new_cash = if order.side == Side::Buy {
            self.cash
                .checked_sub(total)
                .map_err(|_| ExecutionError::Overflow)?
        } else {
            self.cash
                .checked_add(
                    notional
                        .checked_sub(fees)
                        .map_err(|_| ExecutionError::Overflow)?,
                )
                .map_err(|_| ExecutionError::Overflow)?
        };
        if order.side == Side::Buy && new_cash.coefficient() < 0 {
            return Err(ExecutionError::InsufficientCash);
        }
        let filled = order.quantity - remaining;
        let old_position = self.positions.get(&order.instrument).copied().unwrap_or(0);
        let new_position = if order.side == Side::Buy {
            old_position
                .checked_add(filled)
                .ok_or(ExecutionError::Overflow)?
        } else {
            old_position - filled
        };
        if new_position > self.config.replay.max_position {
            return Err(ExecutionError::PositionLimit);
        }
        let vwap = if remaining < order.quantity {
            Some(
                notional
                    .checked_div(
                        Decimal::new((order.quantity - remaining) as i128, 0)
                            .map_err(|_| ExecutionError::Overflow)?,
                        12,
                    )
                    .map_err(|_| ExecutionError::Overflow)?,
            )
        } else {
            None
        };
        let (bids, asks) = self
            .liquidity
            .get_mut(&order.instrument)
            .expect("liquidity entry remains present after the initial lookup");
        for fill in &fills {
            let book = if order.side == Side::Buy {
                &mut *asks
            } else {
                &mut *bids
            };
            let rem = book.get(&fill.price).copied().unwrap_or(0) - fill.quantity;
            if rem == 0 {
                book.remove(&fill.price);
            } else {
                book.insert(fill.price, rem);
            }
        }
        self.cash = new_cash;
        let position = self.positions.entry(order.instrument).or_default();
        *position = new_position;
        let report = ExecutionReport {
            fills,
            vwap,
            remainder: remaining,
            fees,
            impact_proxy: impact_total,
        };
        self.executions.push(report.clone());
        Ok(report)
    }
}
