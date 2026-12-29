//! Minimal ISO-8601 / RFC 3339 timestamp parser returning Unix milliseconds.

/// Parse an ISO-8601 timestamp (`YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SSZ`,
/// `YYYY-MM-DDTHH:MM:SS.sssZ`, `YYYY-MM-DDTHH:MM:SS+HH:MM`) or raw Unix ms integer.
pub fn parse_timestamp_ms(input: &str) -> Result<i64, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("timestamp must not be empty".into());
    }
    if let Ok(ms) = s.parse::<i64>() {
        return Ok(ms);
    }
    let (date_part, rest) = match s.find(['T', 't', ' ']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 {
        return Err(format!(
            "invalid timestamp \"{s}\" (expected ISO-8601 like 2026-12-29T00:00:00Z or 2026-12-29)"
        ));
    }
    let year: i64 = date_parts[0]
        .parse()
        .map_err(|_| format!("invalid year in \"{s}\""))?;
    let month: u32 = date_parts[1]
        .parse()
        .map_err(|_| format!("invalid month in \"{s}\""))?;
    let day: u32 = date_parts[2]
        .parse()
        .map_err(|_| format!("invalid day in \"{s}\""))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!("out-of-range date in \"{s}\""));
    }
    let days = days_from_civil(year, month, day);
    let mut total_secs = days * 86_400;
    let mut millis: i64 = 0;

    if let Some(time_and_tz) = rest {
        let (time_part, tz_offset_secs) = split_tz(time_and_tz)?;
        let (hms, frac_ms) = match time_part.split_once('.') {
            Some((h, f)) => (h, parse_frac_ms(f)?),
            None => (time_part, 0),
        };
        let tparts: Vec<&str> = hms.split(':').collect();
        if tparts.len() < 2 || tparts.len() > 3 {
            return Err(format!("invalid time in \"{s}\""));
        }
        let hour: i64 = tparts[0]
            .parse()
            .map_err(|_| format!("invalid hour in \"{s}\""))?;
        let min: i64 = tparts[1]
            .parse()
            .map_err(|_| format!("invalid minute in \"{s}\""))?;
        let sec: i64 = if tparts.len() == 3 {
            tparts[2]
                .parse()
                .map_err(|_| format!("invalid second in \"{s}\""))?
        } else {
            0
        };
        if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
            return Err(format!("out-of-range time in \"{s}\""));
        }
        total_secs += hour * 3600 + min * 60 + sec - tz_offset_secs;
        millis = frac_ms;
    }
    Ok(total_secs * 1000 + millis)
}

fn split_tz(s: &str) -> Result<(&str, i64), String> {
    if let Some(stripped) = s.strip_suffix('Z').or_else(|| s.strip_suffix('z')) {
        return Ok((stripped, 0));
    }
    if let Some(idx) = s.rfind(['+', '-']) {
        let time_part = &s[..idx];
        let sign: i64 = if s.as_bytes()[idx] == b'+' { 1 } else { -1 };
        let off = &s[idx + 1..];
        let (oh, om) = match off.split_once(':') {
            Some((h, m)) => (h, m),
            None if off.len() == 4 => (&off[..2], &off[2..]),
            _ => return Err(format!("invalid timezone offset \"{off}\"")),
        };
        let h: i64 = oh
            .parse()
            .map_err(|_| format!("invalid tz hour \"{off}\""))?;
        let m: i64 = om
            .parse()
            .map_err(|_| format!("invalid tz minute \"{off}\""))?;
        return Ok((time_part, sign * (h * 3600 + m * 60)));
    }
    Ok((s, 0))
}

fn parse_frac_ms(frac: &str) -> Result<i64, String> {
    if frac.is_empty() || !frac.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid fractional seconds \"{frac}\""));
    }
    let padded = format!("{frac:0<3}");
    padded[..3]
        .parse::<i64>()
        .map_err(|_| format!("invalid fractional seconds \"{frac}\""))
}

/// Howard Hinnant's `days_from_civil` (inverse of `rvaultwiki_core::format_utc`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso8601_and_raw_ms() {
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(parse_timestamp_ms("2026-06-11").unwrap(), 1_781_136_000_000);
        assert_eq!(
            parse_timestamp_ms("2000-02-29T00:00:00Z").unwrap(),
            951_782_400_000
        );
        assert_eq!(
            parse_timestamp_ms("2000-02-29T10:30:00+10:30").unwrap(),
            951_782_400_000
        );
        assert_eq!(parse_timestamp_ms("123456").unwrap(), 123456);
    }
}
