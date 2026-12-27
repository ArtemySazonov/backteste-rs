//! Transactional result directories. Only completed runs are visible at the
//! requested destination. Parquet writers and Arrow batches never span days.
pub mod alternative;
pub mod history;
pub mod pipeline;
pub mod session;
mod stream;
mod table;
use std::fs;
use std::path::{Path, PathBuf};

use arrow_array::RecordBatch;
use backteste_rs_core::{
    Decimal, ExecutionError, ExecutionReport, FeatureRow, InstrumentId, MarketOrder, Metrics,
    ResultSink, Side,
};
use table::{Cell::*, Table};
use tempfile::TempDir;

/// Append columns to one feature batch. Never used on the strategy input path.
pub type Transform<'a> = dyn FnMut(RecordBatch) -> Result<RecordBatch, String> + 'a;

pub struct Output<'a> {
    features: Table<'a>,
    orders: Table<'a>,
    fills: Table<'a>,
    equity: Table<'a>,
    positions: Table<'a>,
    order_id: u64,
    quote_only: bool,
    destination: PathBuf,
    // Drop open writers before cleaning up the staging directory.
    stage: TempDir,
    poisoned: bool,
}

impl<'a> Output<'a> {
    pub fn new(
        path: &Path,
        batch_size: usize,
        transform: Option<&'a mut Transform<'a>>,
    ) -> Result<Self, String> {
        if !(1..=1_048_576).contains(&batch_size) {
            return Err("batch_size must be in 1..=1048576".into());
        }
        let destination = std::path::absolute(path).map_err(error)?;
        check_destination(&destination)?;
        let parent = destination.parent().ok_or("missing output parent")?;
        fs::create_dir_all(parent).map_err(error)?;
        let stage = tempfile::Builder::new()
            .prefix(".backteste-")
            .tempdir_in(parent)
            .map_err(error)?;
        let mut features = Table::new("features", batch_size);
        features.transform = transform;
        Ok(Self {
            features,
            orders: Table::new("orders", batch_size),
            fills: Table::new("fills", batch_size),
            equity: Table::new("equity", batch_size),
            positions: Table::new("positions", batch_size),
            order_id: 0,
            quote_only: false,
            destination,
            stage,
            poisoned: false,
        })
    }

    fn write(&mut self, f: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        if self.poisoned {
            return Err("cannot continue a failed output run".into());
        }
        self.poisoned = true;
        f(self)?;
        self.poisoned = false;
        Ok(())
    }

    fn tables(&mut self) -> [&mut Table<'a>; 5] {
        [
            &mut self.features,
            &mut self.orders,
            &mut self.fills,
            &mut self.equity,
            &mut self.positions,
        ]
    }

    /// The caller validates calendar dates during input discovery.
    pub fn start_day(&mut self, date: &str) -> Result<(), String> {
        self.write(|out| {
            if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
                return Err("expected YYYYMMDD".into());
            }
            let root = out.stage.path().to_owned();
            for table in out.tables() {
                table.start_day(&root, date)?;
            }
            Ok(())
        })
    }

    pub fn finish(mut self, summary: serde_json::Value) -> Result<(), String> {
        self.write(|out| {
            for table in out.tables() {
                table.finish_day()?;
            }
            Ok(())
        })?;
        let file = fs::File::create_new(self.stage.path().join("summary.json")).map_err(error)?;
        serde_json::to_writer_pretty(&file, &summary).map_err(error)?;
        file.sync_all().map_err(error)?;
        publish(self.stage.path(), &self.destination)?;
        let _ = self.stage.keep();
        Ok(())
    }
}

fn check_destination(path: &Path) -> Result<(), String> {
    match path.symlink_metadata() {
        Ok(_) => Err(format!("output already exists: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(error(e)),
    }
}

fn publish(stage: &Path, destination: &Path) -> Result<(), String> {
    check_destination(destination)?;
    // std::fs::rename can overwrite a concurrently created empty directory.
    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "android"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, stage, CWD, destination, RenameFlags::NOREPLACE).map_err(error)
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple", target_os = "android")))]
    fs::rename(stage, destination).map_err(error)
}

fn error(e: impl std::fmt::Display) -> String {
    format!("result output: {e}")
}

impl ResultSink for Output<'_> {
    fn feature(
        &mut self,
        seq: u64,
        micros: u64,
        id: &InstrumentId,
        row: FeatureRow,
    ) -> Result<(), String> {
        self.write(|out| {
            out.features.push(
                seq,
                micros,
                Some(id),
                row.values.into_iter().map(|(name, v)| (name, Float(v))),
            )
        })
    }

    fn execution(
        &mut self,
        seq: u64,
        micros: u64,
        order: &MarketOrder,
        limit: Option<Decimal>,
        result: Result<&ExecutionReport, &ExecutionError>,
    ) -> Result<(), String> {
        self.write(|out| {
            out.order_id = out.order_id.checked_add(1).ok_or("order id overflow")?;
            let order_id = UInt(out.order_id);
            let side = Text(Some(match order.side {
                Side::Buy => "buy",
                Side::Sell => "sell",
            }));
            let report = result.ok();
            let rejection = result.err().map(|e| format!("{e:?}"));
            if out.quote_only {
                return out.orders.push(
                    seq,
                    micros,
                    Some(&order.instrument),
                    [
                        ("order_id", order_id),
                        ("side", side),
                        ("quantity", UInt(order.quantity)),
                        ("limit_price", Money(limit)),
                        (
                            "executed_volume",
                            UInt(report.map_or(0, ExecutionReport::executed_volume)),
                        ),
                        ("vwap", Money(report.and_then(|r| r.vwap))),
                    ],
                );
            }
            out.orders.push(
                seq,
                micros,
                Some(&order.instrument),
                [
                    ("order_id", order_id),
                    ("side", side),
                    ("quantity", UInt(order.quantity)),
                    ("limit_price", Money(limit)),
                    (
                        "executed_volume",
                        UInt(report.map_or(0, ExecutionReport::executed_volume)),
                    ),
                    (
                        "remainder",
                        UInt(report.map_or(order.quantity, |r| r.remainder)),
                    ),
                    ("vwap", Money(report.and_then(|r| r.vwap))),
                    ("fees", Money(report.map(|r| r.fees))),
                    ("impact_proxy", Money(report.map(|r| r.impact_proxy))),
                    ("rejection", Text(rejection.as_deref())),
                ],
            )?;
            if let Some(report) = report {
                for (i, fill) in report.fills.iter().enumerate() {
                    out.fills.push(
                        seq,
                        micros,
                        Some(&order.instrument),
                        [
                            ("order_id", order_id),
                            ("fill_index", UInt(i as u64)),
                            ("side", side),
                            ("quantity", UInt(fill.quantity)),
                            ("price", Money(Some(fill.price))),
                            ("fee", Money(Some(fill.fee))),
                            ("impact", Money(Some(fill.impact))),
                        ],
                    )?;
                }
            }
            Ok(())
        })
    }

    fn equity(&mut self, seq: u64, micros: u64, metrics: &Metrics) -> Result<(), String> {
        self.write(|out| {
            out.equity.push(
                seq,
                micros,
                None,
                [
                    ("cash", Money(Some(metrics.cash))),
                    ("equity", Money(Some(metrics.equity))),
                    ("realized_pnl", Money(Some(metrics.realized_pnl))),
                    ("unrealized_pnl", Money(Some(metrics.unrealized_pnl))),
                    ("turnover", Money(Some(metrics.turnover))),
                    ("max_drawdown", Money(Some(metrics.max_drawdown))),
                    ("total_return", Money(Some(metrics.total_return))),
                ],
            )
        })
    }

    fn position(
        &mut self,
        seq: u64,
        micros: u64,
        id: &InstrumentId,
        quantity: u64,
        average: Option<Decimal>,
    ) -> Result<(), String> {
        self.write(|out| {
            out.positions.push(
                seq,
                micros,
                Some(id),
                [
                    ("quantity", UInt(quantity)),
                    ("average_cost", Money(average)),
                ],
            )
        })
    }
}

#[cfg(test)]
#[path = "../tests/unit/mod.rs"]
mod tests;
