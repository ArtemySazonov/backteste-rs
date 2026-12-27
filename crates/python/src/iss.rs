//! Current board metadata is an explicit setup input. Replay never fetches it
//! or derives historical units from the current lot or tick.
use super::{invalid, runtime};
use backteste_rs_core::{Decimal, MAX_DECIMAL_SCALE};
use pyo3::{
    prelude::*,
    types::{PyBytes, PyDict},
};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

const ISS_BASE_URL: &str = "https://iss.moex.com/iss/engines";
const MAX_RESPONSE: usize = 1 << 20;

/// A single board-qualified snapshot from the MOEX ISS securities table.
#[pyclass(name = "IssInstrumentMetadata", frozen, get_all, from_py_object)]
#[derive(Clone, Debug)]
pub(super) struct IssInstrumentMetadataPy {
    engine: String,
    market: String,
    board: String,
    pub(super) security: String,
    lot_size: u64,
    minimum_tick: String,
    price_decimals: u32,
    currency: String,
    retrieved_at: String,
    source_url: String,
    historical_limit: String,
}

struct Instrument<'a> {
    engine: &'a str,
    market: &'a str,
    board: &'a str,
    security: &'a str,
}

impl Instrument<'_> {
    fn url(&self) -> Result<String, String> {
        for segment in [self.engine, self.market, self.board, self.security] {
            if segment.is_empty()
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err(
                    "engine, market, board, and security must be non-empty URL-safe identifiers"
                        .into(),
                );
            }
        }
        Ok(format!(
            "{ISS_BASE_URL}/{}/markets/{}/boards/{}/securities/{}.json?iss.meta=off",
            self.engine, self.market, self.board, self.security
        ))
    }

    fn parse(
        &self,
        payload: &[u8],
        source_url: String,
        retrieved_at: String,
    ) -> Result<IssInstrumentMetadataPy, String> {
        let response: Value =
            serde_json::from_slice(payload).map_err(|e| format!("invalid ISS JSON: {e}"))?;
        let block = response
            .get("securities")
            .ok_or("ISS response has no securities block")?;
        let columns = block["columns"]
            .as_array()
            .ok_or("ISS securities block has no columns")?;
        let rows = block["data"]
            .as_array()
            .ok_or("ISS securities block has no data")?;
        let column = |name: &str| {
            let mut matching = columns
                .iter()
                .enumerate()
                .filter(|(_, key)| key.as_str() == Some(name));
            let (index, _) = matching
                .next()
                .ok_or_else(|| format!("ISS response is missing {name}"))?;
            if matching.next().is_some() {
                return Err(format!("duplicate ISS column {name}"));
            }
            Ok(index)
        };
        let sec = column("SECID")?;
        let board = column("BOARDID")?;
        let lot = column("LOTSIZE")?;
        let decimals = column("DECIMALS")?;
        let tick = column("MINSTEP")?;
        let ccy = column("CURRENCYID")?;
        let mut matching = rows.iter().filter(|row| {
            row[sec].as_str() == Some(self.security) && row[board].as_str() == Some(self.board)
        });
        let row = matching
            .next()
            .ok_or_else(|| format!("ISS has no {} row on board {}", self.security, self.board))?;
        if matching.next().is_some() {
            return Err(format!(
                "ISS returned ambiguous rows for {} on board {}",
                self.security, self.board
            ));
        }
        // serde_json's arbitrary_precision feature keeps numeric ticks in base ten.
        let number = |index: usize, field: &str| match &row[index] {
            Value::String(s) => Ok(s.to_owned()),
            Value::Number(n) => Ok(n.to_string()),
            _ => Err(format!("missing or invalid ISS {field}")),
        };
        let lot_size = number(lot, "LOTSIZE")?
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("ISS LOTSIZE must be a positive integer")?;
        let price_decimals = number(decimals, "DECIMALS")?
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= MAX_DECIMAL_SCALE)
            .ok_or("ISS DECIMALS must be an integer from 0 to 38")?;
        let minimum_tick = number(tick, "MINSTEP")?;
        let parsed = minimum_tick
            .parse::<Decimal>()
            .map_err(|_| "invalid ISS MINSTEP")?;
        if parsed <= Decimal::default() {
            return Err("ISS MINSTEP must be positive".into());
        }
        let currency = row[ccy]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("ISS CURRENCYID must be a non-empty string")?;
        Ok(IssInstrumentMetadataPy {
            engine: self.engine.into(),
            market: self.market.into(),
            board: self.board.into(),
            security: self.security.into(),
            lot_size,
            price_decimals,
            minimum_tick,
            currency: currency.into(),
            retrieved_at,
            source_url,
            historical_limit: "Current ISS metadata does not validate historical instrument terms \
                               or replay volume units."
                .into(),
        })
    }
}

#[pymethods]
impl IssInstrumentMetadataPy {
    /// Fetch current terms for exactly one board and security, with a ten-second timeout.
    #[staticmethod]
    fn fetch(
        py: Python<'_>,
        engine: &str,
        market: &str,
        board: &str,
        security: &str,
    ) -> PyResult<Self> {
        let instrument = Instrument {
            engine,
            market,
            board,
            security,
        };
        let url = instrument.url().map_err(invalid)?;
        let kwargs = PyDict::new(py);
        kwargs.set_item("timeout", 10)?;
        let response = py
            .import("urllib.request")?
            .call_method("urlopen", (&url,), Some(&kwargs))
            .map_err(|e| runtime(format!("MOEX ISS request failed: {e}")))?;
        let read = response.call_method1("read", (MAX_RESPONSE + 1,));
        let closed = response.call_method0("close");
        let body = read
            .and_then(|data| data.cast_into::<PyBytes>().map_err(Into::into))
            .map_err(|e| runtime(format!("MOEX ISS response failed: {e}")))?;
        closed.map_err(|e| runtime(format!("MOEX ISS close failed: {e}")))?;
        let payload = body.as_bytes();
        if payload.len() > MAX_RESPONSE {
            return Err(invalid("MOEX ISS response exceeds 1 MiB"));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| runtime(e.to_string()))?;
        instrument
            .parse(payload, url, format!("unix-seconds:{}", now.as_secs()))
            .map_err(invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ISS: &str = r#"{"securities":{"columns":["SECID","BOARDID","LOTSIZE","DECIMALS","MINSTEP","CURRENCYID"],"data":[["SBER","TQBR",1,2,0.01,"SUR"]]}}"#;

    fn parse(data: &str) -> Result<IssInstrumentMetadataPy, String> {
        let instrument = Instrument {
            engine: "stock",
            market: "shares",
            board: "TQBR",
            security: "SBER",
        };
        instrument.parse(data.as_bytes(), instrument.url()?, "unix-seconds:1".into())
    }

    #[test]
    fn parses_exact_board_scoped_iss_metadata() {
        let meta = parse(ISS).unwrap();
        assert_eq!(meta.lot_size, 1);
        assert_eq!(meta.minimum_tick, "0.01");
        assert_eq!(meta.currency, "SUR");
        assert_eq!(meta.board, "TQBR");
        assert!(meta
            .historical_limit
            .contains("does not validate historical"));
        let precise = "0.012345678901234567890123456789";
        assert_eq!(
            parse(&ISS.replace("0.01", precise)).unwrap().minimum_tick,
            precise
        );
    }

    #[test]
    fn rejects_missing_columns_missing_rows_and_invalid_metadata() {
        for (payload, reason) in [
            (
                r#"{"securities":{"columns":["SECID"],"data":[]}}"#.to_owned(),
                "missing BOARDID",
            ),
            (ISS.replace("SBER", "OTHER"), "no SBER row"),
            (ISS.replace("0.01", "0"), "MINSTEP"),
            (ISS.replace("0.01", "false"), "MINSTEP"),
            (
                ISS.replace("\"LOTSIZE\"", "\"LOTSIZE\",\"LOTSIZE\""),
                "duplicate ISS column LOTSIZE",
            ),
        ] {
            assert!(parse(&payload).unwrap_err().contains(reason));
        }
    }
}
