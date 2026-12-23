/// What to send for a request, given its `Range` header.
#[derive(Debug, PartialEq, Eq)]
pub enum RangeOutcome {
    /// Send everything (no header, or one we are allowed to ignore).
    Full,
    /// Send `start..end` (end exclusive, never empty).
    Partial { start: u64, end: u64 },
    /// Reply 416.
    Unsatisfiable,
}

/// Parses a single-range `Range` header. Malformed and multi-range headers are ignored, which
/// RFC 9110 permits, so the client simply gets the whole file.
pub fn parse_range(header: Option<&str>, size: u64) -> RangeOutcome {
    let Some(spec) = header.and_then(strip_bytes_unit) else {
        return RangeOutcome::Full;
    };
    let Some((first, last)) = spec.split_once('-') else {
        return RangeOutcome::Full;
    };
    let (first, last) = (first.trim(), last.trim());

    if first.is_empty() {
        return match parse_number(last) {
            None => RangeOutcome::Full,
            Some(0) => RangeOutcome::Unsatisfiable,
            Some(_) if size == 0 => RangeOutcome::Unsatisfiable,
            Some(suffix) => RangeOutcome::Partial { start: size.saturating_sub(suffix), end: size },
        };
    }

    let Some(start) = parse_number(first) else {
        return RangeOutcome::Full;
    };
    let end = if last.is_empty() {
        size
    } else {
        match parse_number(last) {
            Some(last) if last >= start => last.saturating_add(1).min(size),
            _ => return RangeOutcome::Full,
        }
    };
    if start >= size {
        RangeOutcome::Unsatisfiable
    } else {
        RangeOutcome::Partial { start, end }
    }
}

fn strip_bytes_unit(header: &str) -> Option<&str> {
    let (unit, spec) = header.split_once('=')?;
    unit.trim().eq_ignore_ascii_case("bytes").then_some(spec)
}

/// Digits only: `u64::from_str` alone would also accept a leading `+`.
fn parse_number(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{RangeOutcome::*, parse_range};

    #[test]
    fn satisfiable_ranges() {
        for (header, start, end) in [
            ("bytes=0-0", 0, 1),
            ("bytes=0-99", 0, 100),
            ("bytes=10-19", 10, 20),
            ("bytes=90-", 90, 100),
            ("bytes=90-500", 90, 100),
            ("bytes=90-18446744073709551615", 90, 100),
            ("bytes=-10", 90, 100),
            ("bytes=-500", 0, 100),
            ("Bytes= 5 - 6 ", 5, 7),
        ] {
            assert_eq!(parse_range(Some(header), 100), Partial { start, end }, "{header}");
        }
    }

    #[test]
    fn unsatisfiable_ranges() {
        for (header, size) in
            [("bytes=100-", 100), ("bytes=100-200", 100), ("bytes=-0", 100), ("bytes=0-", 0), ("bytes=-5", 0)]
        {
            assert_eq!(parse_range(Some(header), size), Unsatisfiable, "{header}");
        }
    }

    #[test]
    fn ignored_headers_send_the_whole_file() {
        assert_eq!(parse_range(None, 100), Full);
        for header in [
            "", "bytes", "bytes=", "bytes=-", "bytes=a-b", "bytes=5-2", "bytes=+1-5", "items=0-5",
            "bytes=0-1,5-6", "bytes=99999999999999999999999-",
        ] {
            assert_eq!(parse_range(Some(header), 100), Full, "{header}");
        }
    }

    #[test]
    fn offsets_beyond_4_gib() {
        let size = 10 << 30;
        let start = 5 << 30;
        assert_eq!(parse_range(Some(&format!("bytes={start}-")), size), Partial { start, end: size });
    }
}
