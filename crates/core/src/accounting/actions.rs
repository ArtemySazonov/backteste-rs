use super::*;

impl Transaction {
    pub(super) fn apply(&mut self, event: &LedgerEvent) -> Result<(), String> {
        use LedgerEvent::*;
        match event {
            Fill { terms, fill } => {
                // A broker can confirm a partial lot. Apply the price grid, but
                // enforce full lots on instructions, not on executions.
                terms.validate_order(fill.price, terms.lot_size)?;
                self.trade(
                    terms,
                    signed_units(fill.quantity, fill.side)?,
                    fill.price,
                    fill.settlement_date,
                )?;
                self.income(
                    &fill.fee_currency,
                    ZERO.checked_sub(fill.fee)?,
                    None,
                    Account::Fees,
                )
            }
            Transfer { currency, amount } => {
                let cash = self.cash(currency, *amount, None)?;
                self.post(currency, *amount, cash, Account::Capital)
            }
            Restrict { currency, amount } => self.restrict(currency, *amount, ZERO),
            Collateral {
                currency,
                restricted,
                initial_margin,
            } => self.restrict(currency, *restricted, *initial_margin),
            Settle { through } => self.settle(*through),
            Terms(terms) => self.register(terms),
            Distribution {
                instrument,
                units,
                per_unit,
                payment_date,
            } => {
                let p = self
                    .state
                    .holdings
                    .get(instrument)
                    .ok_or("unregistered distribution")?;
                if !matches!(p.terms.product, Product::Bond { .. } | Product::Equity)
                    || *per_unit < ZERO
                {
                    return Err("invalid security distribution".into());
                }
                let code = p.terms.currency.clone();
                let amount = per_unit.checked_mul(Decimal::new((*units).into(), 0)?)?;
                self.income(
                    &code,
                    amount,
                    Some(*payment_date),
                    Account::Distributions(instrument.clone()),
                )
            }
            BorrowCost {
                currency,
                amount,
                payment_date,
            } => {
                if *amount < ZERO {
                    return Err("negative borrow cost".into());
                }
                self.income(
                    currency,
                    ZERO.checked_sub(*amount)?,
                    Some(*payment_date),
                    Account::Borrow,
                )
            }
            Split {
                instrument,
                numerator,
                denominator,
            } => self.split(instrument, *numerator, *denominator),
            Amortize {
                terms,
                payment_date,
            } => self.amortize(terms, *payment_date),
            Redeem {
                instrument,
                payment_date,
            } => {
                let p = self.active(instrument)?;
                if !matches!(p.terms.product, Product::Bond { .. }) {
                    return Err("expected bond".into());
                }
                self.close(instrument, Decimal::new(100, 0)?, *payment_date)
            }
            Clear {
                instrument,
                price,
                payment_date,
            } => self.clear(instrument, *price, *payment_date),
            Expire {
                instrument,
                underlying_price,
                payment_date,
            } => {
                let p = self.active(instrument)?;
                let price = match p.terms.product {
                    Product::Future { .. } => {
                        // A flat account still records a final clearing mark.
                        // There is no closing trade to validate it in that case.
                        if p.quantity == 0 {
                            p.terms.notional(*underlying_price, 1)?;
                        }
                        *underlying_price
                    }
                    Product::Option { .. } => p.terms.intrinsic(*underlying_price)?,
                    _ => return Err("expected derivative".into()),
                };
                self.close(instrument, price, *payment_date)
            }
            Exercise {
                instrument,
                contracts,
                underlying,
                settlement_date,
            } => self.exercise(instrument, *contracts, underlying, *settlement_date),
        }
    }

    fn settle(&mut self, through: u32) -> Result<(), String> {
        date_from_ymd(through)?;
        if through < self.state.through {
            return Err("decreasing settlement date".into());
        }
        for p in self.state.holdings.values_mut() {
            while p
                .deliveries
                .first_key_value()
                .is_some_and(|(&day, _)| day <= through)
            {
                let (_, units) = p.deliveries.pop_first().ok_or("missing delivery")?;
                p.settled = p.settled.checked_add(units).ok_or("delivery overflow")?;
            }
        }
        let mut settled = Vec::new();
        for (code, b) in &mut self.state.balances {
            let first = settled.len();
            while b
                .pending
                .first_key_value()
                .is_some_and(|(&day, _)| day <= through)
            {
                let (day, due) = b.pending.pop_first().ok_or("missing settlement")?;
                settled.push((code.clone(), day, due));
            }
            b.settled = b.settled.checked_net(
                settled[first..]
                    .iter()
                    .map(|(_, _, due)| (due.receivable, due.payable)),
            )?;
        }
        for (code, day, due) in settled {
            self.post(
                &code,
                due.receivable,
                Account::Cash,
                Account::Unsettled(day),
            )?;
            self.post(&code, due.payable, Account::Unsettled(day), Account::Cash)?;
        }
        self.state.through = through;
        Ok(())
    }

    fn active(&mut self, id: &str) -> Result<&mut Holding, String> {
        self.state
            .holdings
            .get_mut(id)
            .filter(|p| !p.terminated)
            .ok_or_else(|| format!("unknown or terminated instrument {id}"))
    }

    fn restrict(&mut self, currency: &str, total: Decimal, margin: Decimal) -> Result<(), String> {
        if total < ZERO {
            return Err("negative restriction".into());
        }
        if margin < ZERO || margin > total {
            return Err("invalid initial margin attribution".into());
        }
        let b = self.wallet(currency)?;
        let delta = total.checked_sub(b.restricted)?;
        b.restricted = total;
        b.initial_margin = margin;
        self.post(currency, delta, Account::Restricted, Account::Cash)
    }

    fn split(&mut self, id: &str, numerator: u64, denominator: u64) -> Result<(), String> {
        let p = self.active(id)?;
        if !matches!(p.terms.product, Product::Equity) || numerator == 0 || denominator == 0 {
            return Err("invalid split".into());
        }
        let scale = |qty: i64| {
            let units = i128::from(qty) * i128::from(numerator);
            if units % i128::from(denominator) != 0 {
                return Err("fractional split requires cash in lieu");
            }
            let adjusted =
                i64::try_from(units / i128::from(denominator)).map_err(|_| "split overflow")?;
            if adjusted == i64::MIN {
                return Err("split overflow");
            }
            Ok(adjusted)
        };
        p.quantity = scale(p.quantity)?;
        p.settled = scale(p.settled)?;
        for units in p.deliveries.values_mut() {
            *units = scale(*units)?;
        }
        Ok(())
    }

    fn amortize(&mut self, terms: &InstrumentTerms, due: u32) -> Result<(), String> {
        let p = self.active(&terms.id)?;
        let (Product::Bond { nominal: old, .. }, Product::Bond { nominal: next, .. }) =
            (&p.terms.product, &terms.product)
        else {
            return Err("expected bond".into());
        };
        if next >= old {
            return Err("nominal must decrease".into());
        }
        terms.validate()?;
        if p.terms.currency != terms.currency || p.terms.version >= terms.version {
            return Err("amortization requires the next same-currency terms".into());
        }
        let principal = old.checked_sub(*next)?;
        let amount = principal.checked_mul(Decimal::new(p.quantity.into(), 0)?)?;
        let released = p.basis.checked_mul_div(principal, *old, 18)?;
        let realized = amount.checked_sub(released)?;
        p.basis = p.basis.checked_sub(released)?;
        p.terms = terms.clone();
        let asset = self.cash(&terms.currency, amount, Some(due))?;
        self.realize(&terms.currency, realized)?;
        self.post(
            &terms.currency,
            released,
            asset.clone(),
            Account::Cost(terms.id.clone()),
        )?;
        self.post(
            &terms.currency,
            realized,
            asset,
            Account::Realized(terms.id.clone()),
        )
    }

    fn clear(&mut self, id: &str, price: Decimal, due: u32) -> Result<(), String> {
        let p = self.active(id)?;
        if !p.terms.margined() {
            return Err("expected margined instrument".into());
        }
        let code = p.terms.currency.clone();
        let value = signed(
            p.terms.notional(price, p.quantity.unsigned_abs())?,
            p.quantity < 0,
        )?;
        let variation = value.checked_sub(p.basis)?;
        p.basis = value;
        self.income(&code, variation, Some(due), Account::Realized(id.into()))
    }

    fn close(&mut self, id: &str, price: Decimal, due: u32) -> Result<(), String> {
        date_from_ymd(due)?;
        let p = self.active(id)?;
        let terms = p.terms.clone();
        let quantity = p.quantity;
        if quantity != 0 {
            self.trade(&terms, -quantity, price, due)?;
        }
        self.active(id)?.terminated = true;
        Ok(())
    }

    fn exercise(
        &mut self,
        id: &str,
        contracts: u64,
        asset: &InstrumentTerms,
        due: u32,
    ) -> Result<(), String> {
        let p = self.active(id)?;
        let option = p.terms.clone();
        let Product::Option {
            kind,
            strike,
            ref underlying,
            multiplier,
            ..
        } = option.product
        else {
            return Err("expected option".into());
        };
        if asset.id != *underlying
            || option.currency != asset.currency
            || !matches!(asset.product, Product::Equity | Product::Future { .. })
            || contracts > p.quantity.unsigned_abs()
        {
            return Err("invalid underlying or exercise quantity".into());
        }
        let is_long = p.quantity > 0;
        let close = if is_long { Side::Sell } else { Side::Buy };
        let delivery = if is_long == (kind == OptionKind::Call) {
            Side::Buy
        } else {
            Side::Sell
        };
        asset.validate()?;
        // A futures option multiplier is currency per quoted point. Convert
        // through the underlying's contract size before delivering contracts.
        let delivery_size = if let Product::Future { tick_value } = asset.product {
            let numerator = asset.tick_size.checked_mul_u64(multiplier)?;
            let units = numerator.checked_div(tick_value, 0)?;
            if units.checked_mul(tick_value)? != numerator {
                return Err("fractional futures contract on exercise".into());
            }
            u64::try_from(units.coefficient()).map_err(|_| "exercise overflow")?
        } else {
            multiplier
        };
        let units = contracts
            .checked_mul(delivery_size)
            .ok_or("exercise overflow")?;
        self.trade(&option, signed_units(contracts, close)?, ZERO, due)?;
        self.trade(asset, signed_units(units, delivery)?, strike, due)
    }
}
