use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;

use crate::decimal;

const ISS_BASE_URL: &str = "https://iss.moex.com/iss/engines";

#[pyclass(name = "IssInstrumentMetadata")]
#[derive(Clone)]
pub(crate) struct IssInstrumentMetadataPy {
    #[pyo3(get)]
    pub(crate) engine: String,
    #[pyo3(get)]
    pub(crate) market: String,
    #[pyo3(get)]
    pub(crate) board: String,
    #[pyo3(get)]
    pub(crate) security: String,
    #[pyo3(get)]
    pub(crate) lot_size: u64,
    #[pyo3(get)]
    pub(crate) minimum_tick: String,
    #[pyo3(get)]
    pub(crate) price_decimals: u32,
    #[pyo3(get)]
    pub(crate) currency: String,
    #[pyo3(get)]
    pub(crate) retrieved_at: String,
    #[pyo3(get)]
    pub(crate) source_url: String,
    #[pyo3(get)]
    pub(crate) historical_limit: String,
}

pub(crate) fn parse_iss_metadata(
    payload: &str,
    engine: &str,
    market: &str,
    board: &str,
    security: &str,
    source_url: &str,
    retrieved_at: &str,
) -> PyResult<IssInstrumentMetadataPy> {
    let value: serde_json::Value = serde_json::from_str(payload)
        .map_err(|error| PyValueError::new_err(format!("invalid ISS JSON: {error}")))?;
    let block = value
        .get("securities")
        .ok_or_else(|| PyValueError::new_err("ISS response has no securities block"))?;
    let columns = block
        .get("columns")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| PyValueError::new_err("ISS securities block has no columns"))?;
    let rows = block
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| PyValueError::new_err("ISS securities block has no data"))?;
    let column_index = |name: &str| {
        columns
            .iter()
            .position(|column| column.as_str() == Some(name))
            .ok_or_else(|| PyValueError::new_err(format!("ISS response is missing {name}")))
    };
    let fields = [
        "SECID",
        "BOARDID",
        "LOTSIZE",
        "DECIMALS",
        "MINSTEP",
        "CURRENCYID",
    ];
    let indices = fields
        .iter()
        .map(|name| column_index(name))
        .collect::<PyResult<Vec<_>>>()?;
    let matching = rows
        .iter()
        .filter(|row| {
            row.get(indices[0]).and_then(serde_json::Value::as_str) == Some(security)
                && row.get(indices[1]).and_then(serde_json::Value::as_str) == Some(board)
        })
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err(PyValueError::new_err(if matching.is_empty() {
            format!("ISS has no {security} row on board {board}")
        } else {
            format!("ISS returned ambiguous rows for {security} on board {board}")
        }));
    }
    let row = matching[0];
    let value_at = |index: usize| {
        row.get(index)
            .ok_or_else(|| PyValueError::new_err("ISS row is shorter than its columns"))
    };
    let text_at = |index: usize, field: &str| -> PyResult<String> {
        let value = value_at(index)?;
        if value.is_null() {
            return Err(PyValueError::new_err(format!("ISS {field} is null")));
        }
        Ok(value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string()))
    };
    let lot_size = text_at(indices[2], "LOTSIZE")?
        .parse::<u64>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| PyValueError::new_err("ISS LOTSIZE must be a positive integer"))?;
    let price_decimals = text_at(indices[3], "DECIMALS")?
        .parse::<u32>()
        .map_err(|_| PyValueError::new_err("ISS DECIMALS must be a non-negative integer"))?;
    let minimum_tick = text_at(indices[4], "MINSTEP")?;
    let tick = decimal(&minimum_tick)?;
    if tick.coefficient() <= 0 {
        return Err(PyValueError::new_err("ISS MINSTEP must be positive"));
    }
    let currency = text_at(indices[5], "CURRENCYID")?;
    if currency.is_empty() {
        return Err(PyValueError::new_err("ISS CURRENCYID must not be empty"));
    }
    Ok(IssInstrumentMetadataPy {
        engine: engine.into(),
        market: market.into(),
        board: board.into(),
        security: security.into(),
        lot_size,
        minimum_tick,
        price_decimals,
        currency,
        retrieved_at: retrieved_at.into(),
        source_url: source_url.into(),
        historical_limit: "Current ISS metadata does not validate historical instrument terms or replay volume units.".into(),
    })
}

fn valid_iss_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

#[pymethods]
impl IssInstrumentMetadataPy {
    #[staticmethod]
    fn fetch(
        py: Python<'_>,
        engine: &str,
        market: &str,
        board: &str,
        security: &str,
    ) -> PyResult<Self> {
        if ![engine, market, board, security]
            .iter()
            .all(|value| valid_iss_segment(value))
        {
            return Err(PyValueError::new_err(
                "engine, market, board, and security must be non-empty URL-safe identifiers",
            ));
        }
        let url = format!("{ISS_BASE_URL}/{engine}/markets/{market}/boards/{board}/securities/{security}.json?iss.meta=off");
        let request = py.import_bound("urllib.request")?;
        let kwargs = pyo3::types::PyDict::new_bound(py);
        kwargs.set_item("timeout", Duration::from_secs(10).as_secs_f64())?;
        let response = request
            .call_method("urlopen", (&url,), Some(&kwargs))
            .map_err(|error| {
                PyRuntimeError::new_err(format!("MOEX ISS request failed: {error}"))
            })?;
        let bytes: Vec<u8> = response.call_method0("read")?.extract().map_err(|error| {
            PyRuntimeError::new_err(format!("MOEX ISS response failed: {error}"))
        })?;
        let payload = String::from_utf8(bytes).map_err(|error| {
            PyRuntimeError::new_err(format!("MOEX ISS response is not UTF-8: {error}"))
        })?;
        let retrieved_at = format!(
            "unix-seconds:{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        );
        parse_iss_metadata(
            &payload,
            engine,
            market,
            board,
            security,
            &url,
            &retrieved_at,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISS: &str = r#"{"securities":{"columns":["SECID","BOARDID","LOTSIZE","DECIMALS","MINSTEP","CURRENCYID"],"data":[["SBER","TQBR",1,2,0.01,"SUR"]]}}"#;

    #[test]
    fn parses_exact_board_scoped_iss_metadata() {
        pyo3::prepare_freethreaded_python();
        let result = parse_iss_metadata(
            ISS,
            "stock",
            "shares",
            "TQBR",
            "SBER",
            "https://iss.example",
            "unix-seconds:1",
        )
        .unwrap();
        assert_eq!(result.lot_size, 1);
        assert_eq!(result.minimum_tick, "0.01");
        assert_eq!(result.currency, "SUR");
        assert_eq!(result.board, "TQBR");
        assert!(result
            .historical_limit
            .contains("does not validate historical"));
    }

    #[test]
    fn rejects_missing_columns_missing_rows_and_invalid_metadata() {
        pyo3::prepare_freethreaded_python();
        let missing_column = r#"{"securities":{"columns":["SECID"],"data":[]}}"#;
        assert!(
            parse_iss_metadata(missing_column, "s", "m", "b", "x", "url", "t")
                .err()
                .unwrap()
                .to_string()
                .contains("missing BOARDID")
        );
        let no_match = r#"{"securities":{"columns":["SECID","BOARDID","LOTSIZE","DECIMALS","MINSTEP","CURRENCYID"],"data":[]}}"#;
        assert!(parse_iss_metadata(no_match, "s", "m", "b", "x", "url", "t")
            .err()
            .unwrap()
            .to_string()
            .contains("no x row on board b"));
        let invalid = ISS.replace("0.01", "0");
        assert!(
            parse_iss_metadata(&invalid, "s", "m", "TQBR", "SBER", "url", "t")
                .err()
                .unwrap()
                .to_string()
                .contains("MINSTEP must be positive")
        );
    }
}
