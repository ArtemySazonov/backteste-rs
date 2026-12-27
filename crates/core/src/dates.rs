//! Gregorian session labels. Exchange hours and clearing rules belong to
//! the venue calendar. These conversions never consult a clock or time zone.
use time::{Date, Month};

fn decode(value: u32) -> Option<Date> {
    let year = value / 10_000;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let month = Month::try_from(((value / 100) % 100) as u8).ok()?;
    Date::from_calendar_date(year as i32, month, (value % 100) as u8).ok()
}

/// Convert an eight-digit integer YYYYMMDD to a calendar date. A numeric
/// ledger key cannot represent leading zeroes, so the first year is 1000.
pub fn date_from_ymd(value: u32) -> Result<Date, String> {
    if value >= 10_000_000 {
        if let Some(date) = decode(value) {
            return Ok(date);
        }
    }
    Err(format!("invalid YYYYMMDD date {value}"))
}

/// Parse exactly eight ASCII digits, including any leading zeroes in the
/// four-digit year. Source labels retain their width and exclude year zero.
pub fn parse_session_date(text: &str) -> Result<Date, String> {
    if text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit()) {
        if let Some(date) = text.parse().ok().and_then(decode) {
            return Ok(date);
        }
    }
    Err(format!("invalid YYYYMMDD session date: {text}"))
}
