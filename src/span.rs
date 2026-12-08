use chrono::Duration;

pub fn parse(text: &str) -> Result<Duration, String> {
    let wrong = || format!("`{text}` isn't a length of time like 45m, 4h or 30d");
    let unit = text.chars().last().ok_or_else(wrong)?;
    let digits = &text[..text.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(wrong());
    }
    let amount: i64 = digits.parse().map_err(|_| wrong())?;
    match unit {
        'm' => Ok(Duration::minutes(amount)),
        'h' => Ok(Duration::hours(amount)),
        'd' => Ok(Duration::days(amount)),
        _ => Err(wrong()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_minutes_hours_and_days() {
        assert_eq!(parse("45m"), Ok(Duration::minutes(45)));
        assert_eq!(parse("4h"), Ok(Duration::hours(4)));
        assert_eq!(parse("30d"), Ok(Duration::days(30)));
        for bad in ["", "h", "4", "4 h", "-4h", "4w", "1.5h"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
