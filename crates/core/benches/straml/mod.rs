//! Identical inputs and result checks for the test suite and Criterion.
use backteste_rs_core::{
    straml::{Strategy, Value},
    Book, Decimal, DepthSignals, EventSeq, InstrumentId, MarketOrder, Observation, OrderAction,
    OrderEvent, OrderId, Request, Side, Timestamp, Twap, TwapCursor, TwapSchedule,
};
use std::collections::HashMap;
use std::hint::black_box;
use std::time::Duration;

pub const QUOTES: u64 = 1024;
const LOT: u64 = 10;
const SECOND: u64 = 1_000_000;
const TWAP: &str = include_str!("../../examples/twap.straml");
const SIGNAL: &str = r#"
    strategy signal(target: ticker) {
        frequency = 1s;
        var mean = ma(midprice, 32, 0.95);
        var forecast = ar(midprice, 1.5, -0.5);
        fn check_trigger() { midprice > mean && forecast > midprice }
        fn action() { buy(target, 1, ask) }
    }
"#;

/// Use the same parent and horizon as the quote workload. The parity
/// test checks every child to catch an accidental change to the example.
pub fn clock_source() -> String {
    include_str!("../../examples/clock.straml")
        .replace("lots = 7", &format!("lots = {QUOTES}"))
        .replace("timedelta = 3s", &format!("timedelta = {QUOTES}s"))
}

pub fn quotes() -> Vec<DepthSignals> {
    (0..QUOTES)
        .map(|i| {
            let mid = 10_000 + i128::from(i);
            DepthSignals::from_levels(
                [(Decimal::new(mid - 1, 2).unwrap(), 50)],
                [(Decimal::new(mid + 1, 2).unwrap(), 50)],
                1,
            )
            .unwrap()
        })
        .collect()
}

#[derive(Clone, Copy)]
pub enum Case {
    Twap,
    Throttled,
    MovingAverageAr,
}

pub const CASES: [(&str, Case); 3] = [
    ("twap", Case::Twap),
    ("throttled", Case::Throttled),
    ("ma_ar", Case::MovingAverageAr),
];

pub const TWAP_CASES: [(&str, Case); 2] = [CASES[0], CASES[1]];

fn target(id: &InstrumentId) -> (&'static str, Value) {
    (
        "target",
        Value::Ticker {
            instrument: id.clone(),
            lot_size: LOT,
        },
    )
}

fn compile_twap(id: &InstrumentId, source: &str) -> Strategy {
    Strategy::compile(
        source,
        [
            target(id),
            ("position", Value::Lots(QUOTES)),
            ("horizon", Value::Timedelta(Duration::from_secs(QUOTES))),
        ],
    )
    .unwrap()
}

impl Case {
    pub fn compile(self, id: &InstrumentId) -> Strategy {
        match self {
            Self::Twap | Self::Throttled => compile_twap(id, TWAP),
            Self::MovingAverageAr => Strategy::compile(SIGNAL, [target(id)]).unwrap(),
        }
    }

    pub fn run(self, mut decide: impl FnMut(usize, u64) -> Result<Option<Request>, String>) {
        let (step, expected) = match self {
            Self::Twap => (SECOND, QUOTES),
            Self::Throttled => (1_000, 2),
            // Rising prices trigger on every sample from the 32nd onwards.
            Self::MovingAverageAr => (SECOND, QUOTES - 31),
        };
        let mut orders = 0;
        let mut units = 0;
        for i in 0..QUOTES {
            if let Some(request) = black_box(decide(i as usize, i * step).unwrap()) {
                orders += 1;
                units += request.order.quantity;
            }
        }
        assert_eq!((orders, units), (expected, expected * LOT));
    }
}

fn schedule() -> TwapSchedule {
    TwapSchedule::new(0, QUOTES * SECOND, QUOTES, QUOTES * LOT, LOT).unwrap()
}

/// The direct feed example uses the current ask as its IOC limit. Reuse
/// the core scheduler and cursor with the same quote and request boundary.
pub fn native_quotes(
    id: &InstrumentId,
) -> impl FnMut(&InstrumentId, u64, DepthSignals) -> Result<Option<Request>, String> {
    let instrument = id.clone();
    let schedule = schedule();
    let mut cursor = TwapCursor::default();
    move |updated, micros, quote| {
        if *updated != instrument {
            return Ok(None);
        }
        let (Some((bid, bids)), Some((ask, asks))) = (quote.best_bid, quote.best_ask) else {
            return Ok(None);
        };
        if bid <= Decimal::default() || bid >= ask || bids == 0 || asks == 0 {
            return Ok(None);
        }
        Ok(cursor.take(&schedule, 1, micros).map(|slice| Request {
            order: MarketOrder {
                instrument: instrument.clone(),
                side: Side::Buy,
                quantity: slice.quantity,
            },
            limit: Some(ask),
        }))
    }
}

// The built-in Twap takes a fixed limit. Give both NativeStrategy instances
// the same nonbinding price and the same prebuilt L3 book on each decision.
const CAP: &str = "200";

pub fn native_book(id: &InstrumentId) -> Twap {
    Twap::new(
        id.clone(),
        Side::Buy,
        schedule(),
        Some(CAP.parse().unwrap()),
        true,
    )
    .unwrap()
}

pub fn straml_book(id: &InstrumentId) -> Strategy {
    compile_twap(id, &TWAP.replace(", ask)", &format!(", {CAP})")))
}

pub struct Snapshots {
    books: Vec<HashMap<InstrumentId, Book>>,
    positions: HashMap<InstrumentId, u64>,
}

impl Snapshots {
    pub fn new(id: &InstrumentId, quotes: &[DepthSignals]) -> Self {
        let books = quotes
            .iter()
            .map(|quote| {
                let mut book = Book::new();
                for (seq, side, level) in [
                    (1, Side::Buy, quote.best_bid),
                    (2, Side::Sell, quote.best_ask),
                ] {
                    let (price, volume) = level.unwrap();
                    book.apply(&OrderEvent {
                        sequence: EventSeq(seq),
                        instrument: id.clone(),
                        side,
                        timestamp: Timestamp {
                            raw: String::new(),
                            micros_since_midnight: 0,
                        },
                        order_id: OrderId(seq),
                        action: OrderAction::Add,
                        price,
                        volume,
                        trade_id: None,
                        trade_price: None,
                    })
                    .unwrap();
                }
                assert_eq!(book.signals(1).unwrap(), *quote);
                HashMap::from([(id.clone(), book)])
            })
            .collect();
        Self {
            books,
            positions: HashMap::new(),
        }
    }

    pub fn view<'a>(&'a self, id: &'a InstrumentId, i: usize, micros: u64) -> Observation<'a> {
        Observation {
            session: 1,
            updated: id,
            quote_only: true,
            books: &self.books[i],
            positions: &self.positions,
            cash: Decimal::default(),
            event_count: i as u64 + 1,
            micros,
        }
    }
}
