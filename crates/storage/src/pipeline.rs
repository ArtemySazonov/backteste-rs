//! Multi-session orchestration shared by Rust and the Python extension.
use super::{Output, Transform};
use crate::session::days;
use backteste_rs_core::{BacktestEngine, FeatureConfig, Metrics, RunStats};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub struct ArchiveJob<'a> {
    pub paths: &'a [PathBuf],
    pub output_dir: &'a Path,
    pub features: Option<&'a FeatureConfig>,
    pub batch_size: usize,
    /// Descriptions for externally registered native strategies.
    pub strategies: Vec<Value>,
}

pub struct Summary {
    pub stats: RunStats,
    pub metrics: Option<Metrics>,
}

// A short final feature batch is flushed after run_session returns. Its
// transform can still fail or unwind before publication completes.
struct ArchiveRun<'a> {
    engine: &'a mut BacktestEngine,
    published: bool,
}

impl Drop for ArchiveRun<'_> {
    fn drop(&mut self) {
        if !self.published {
            self.engine.invalidate();
        }
    }
}

pub fn run_archives<'a>(
    engine: &mut BacktestEngine,
    job: ArchiveJob<'_>,
    transform: Option<&'a mut Transform<'a>>,
) -> Result<Summary, String> {
    if !engine.is_fresh() {
        return Err("archive replay requires a fresh engine".into());
    }
    if let Some(features) = job.features {
        features.validate()?;
    }
    if transform.is_some() && job.features.is_none() {
        return Err("python_features requires feature configuration".into());
    }
    let sessions = days(job.paths)?;
    let custom_features = transform.is_some();
    let mut out = Output::new(job.output_dir, job.batch_size, transform)?;
    out.quote_only = engine.quote_only();
    let mut run = ArchiveRun {
        engine,
        published: false,
    };
    let result = (|| {
        let engine = &mut *run.engine;
        let mut sources = Vec::new();
        for session in sessions {
            out.start_day(&session.date)?;
            let before = engine.stats();
            session.read(None, |source| {
                engine
                    .run_session(source, &mut out, job.features)
                    .map_err(|e| format!("{e:?}"))
            })?;
            let stats = engine.stats();
            sources.push(json!({
                "date": session.date,
                "path": session.path.to_string_lossy(),
                "member": session.member,
                "event_count": stats.event_count - before.event_count,
                "trade_price_anomalies": stats.trade_price_anomalies-before.trade_price_anomalies,
                "skipped_count": stats.skipped - before.skipped
            }));
        }
        let stats = engine.stats();
        if stats.event_count == 0 {
            return Err("no events for configured instruments".into());
        }
        let metrics = engine
            .account()
            .map(|p| p.metrics())
            .transpose()
            .map_err(|e| format!("{e:?}"))?;
        let cfg = engine.config();
        let instruments: Vec<_> = cfg
            .instruments
            .iter()
            .map(|i| json!([i.id.0, i.price_scale, i.quantity_scale]))
            .collect();
        let mut strategies: Vec<_> = cfg
            .strategies
            .iter()
            .map(|s| {
                json!({
                    "kind": s.kind,
                    "instrument": s.instrument.0,
                    "side": format!("{:?}", s.side),
                    "quantity": s.quantity,
                    "after_events": s.after_events
                })
            })
            .collect();
        strategies.extend(job.strategies);
        let features = job.features.map(|f| {
            json!({
                "features": f.features,
                "depth": f.depth,
                "every": f.every,
                "interval_micros": f.interval_micros,
                "python_features": custom_features
            })
        });
        let performance = metrics.map(|m| {
            json!({
                "final_cash_rub": m.cash.to_string(),
                "final_equity_rub": m.equity.to_string(),
                "total_return": m.total_return.to_string(),
                "turnover": m.turnover.to_string(),
                "max_drawdown": m.max_drawdown.to_string(),
                "realized_pnl": m.realized_pnl.to_string(),
                "unrealized_pnl": m.unrealized_pnl.to_string()
            })
        });
        out.finish(json!({
            "mode": if engine.quote_only() {"quotes"} else if engine.account().is_some() {"paper"} else {"features"},
            "version": env!("CARGO_PKG_VERSION"),
            "sources": sources,
            "book_completeness": "UnknownStartup",
            "event_count": stats.event_count,
            "skipped_count": stats.skipped,
            "trade_price_anomalies": stats.trade_price_anomalies,
            "feature_count": stats.features,
            "execution_count": stats.executed,
            "rejection_count": stats.rejected,
            "performance": performance,
            "config": {
                "instruments": instruments,
                "strategies": strategies,
                "features": features,
                "batch_size": job.batch_size,
                "starting_cash_rub": cfg.starting_cash_rub.to_string(),
                "fee_rate": cfg.replay.fee_schedule.rate.to_string(),
                "impact_per_unit": cfg.replay.impact.per_unit.to_string(),
                "max_position": cfg.replay.max_position,
                "max_live_orders": engine.max_live_orders(),
                "fail_on_rejection": engine.fail_on_rejection(),
                "book_backend": cfg.replay.book_backend,
                "reject_trade_price_anomalies": cfg.replay.reject_trade_price_anomalies,
                "pending_trade_pair_limit": cfg.replay.pending_trade_pair_limit,
                "completed_trade_pair_limit": cfg.replay.completed_trade_pair_limit,
                "observation": format!("{:?}",cfg.replay.observation)
            }
        }))?;
        Ok(Summary { stats, metrics })
    })();
    run.published = result.is_ok();
    result
}
