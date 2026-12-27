//! Replay every generated command independently. A rejected final row
//! must leave the entire command available for an exact retry.
use super::*;

fn instruction(index: u64, buy: bool, word: u16, volume: u64, book: &Book) -> Command {
    let side = if buy { Side::Buy } else { Side::Sell };
    // Target a previous order when the generated ID still exists.
    let previous = OrderId(1 + u64::from(word) % index);
    let cancel = word.is_multiple_of(5) && book.remaining(side, previous).is_some();
    let price = price(word);
    let action = if cancel {
        CommandAction::Cancel
    } else if price == Decimal::default() {
        CommandAction::Market { quantity: volume }
    } else {
        CommandAction::Limit {
            price,
            quantity: volume,
        }
    };
    Command {
        instrument: symbol(),
        micros: index,
        side,
        order_id: if cancel { previous } else { OrderId(index) },
        action,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn complete_sweeps_are_replayable_as_atomic_groups(
        input in prop::collection::vec((any::<bool>(), any::<u16>(), 1_u64..100), 1..64),
        capacity in 1_usize..67,
    ) {
        let config = ReplayConfig { book_backend: ring(capacity, 2), ..ReplayConfig::default() };
        let mut branch = HistoryBranch::load(
            &mut Rows(Vec::new().into_iter()), &instruments(), 0, config, 256, |_| Ok(())
        ).unwrap();
        let mut ledger = Book::new();
        let mut checked = IncrementalReplay::new(&instruments(), ReplayConfig::default(), 256).unwrap();
        for (i, (buy, word, volume)) in input.into_iter().enumerate() {
            let cmd = instruction(i as u64 + 1, buy, word, volume, &ledger);
            let mut rows = Vec::new();
            branch.submit(&cmd, |row| {
                rows.push(row.clone());
                Ok(())
            }).unwrap();
            let last = rows.last_mut().unwrap();
            let quantity = last.volume;
            last.volume = 0;
            prop_assert_eq!(ledger.apply_batch(&rows), Err(BookError::InvalidEvent));
            compare(&ledger, checked.book(&symbol()).unwrap());
            rows.last_mut().unwrap().volume = quantity;
            ledger.apply_batch(&rows).unwrap();
            for row in &rows {
                checked.apply(row).unwrap();
            }
            compare(&ledger, checked.book(&symbol()).unwrap());
            compare(&ledger, branch.book(&symbol()).unwrap());
            prop_assert_eq!(ledger.sequence().0, branch.event_count());
        }
        checked.finish().unwrap();
        branch.finish().unwrap();
    }
}
