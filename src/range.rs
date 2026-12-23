//! Parsing of single-range HTTP `Range` headers, as media elements send them.

use std::num::ParseIntError;

#[derive(Debug, PartialEq, Eq)]
pub enum RangeRequest {
    /// No usable range: send the whole file.
    Full,
    /// Bytes `start..=end`, both inside the file.
    Partial {
        start: u64,
        end: u64,
    },
    Unsatisfiable,
}

pub fn parse(header: &str, size: u64) -> RangeRequest {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return RangeRequest::Full;
    };
    let Some((first, last)) = spec.split_once('-') else {
        return RangeRequest::Full;
    };
    if spec.contains(',') {
        return RangeRequest::Full;
    }
    match (first.trim(), last.trim()) {
        ("", "") => RangeRequest::Full,
        ("", suffix) => parse_suffix(suffix, size),
        (start, end) => parse_bounded(start, end, size),
    }
}

fn parse_suffix(suffix: &str, size: u64) -> RangeRequest {
    match suffix.parse::<u64>() {
        Err(_) => RangeRequest::Full,
        Ok(0) => RangeRequest::Unsatisfiable,
        Ok(_) if size == 0 => RangeRequest::Unsatisfiable,
        Ok(length) => RangeRequest::Partial {
            start: size.saturating_sub(length),
            end: size - 1,
        },
    }
}

fn parse_bounded(start: &str, end: &str, size: u64) -> RangeRequest {
    let Ok(start) = start.parse::<u64>() else {
        return RangeRequest::Full;
    };
    let end: Result<u64, ParseIntError> = if end.is_empty() {
        Ok(u64::MAX)
    } else {
        end.parse::<u64>()
    };
    match end {
        Err(_) => RangeRequest::Full,
        Ok(_) if start >= size => RangeRequest::Unsatisfiable,
        Ok(end) if end < start => RangeRequest::Full,
        Ok(end) => RangeRequest::Partial {
            start,
            end: end.min(size - 1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! parse_tests {
        ($($name:ident: $header:expr, $size:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(parse($header, $size), $expected);
            }
        )*};
    }

    parse_tests! {
        parse_open_ended_range_reaches_the_last_byte: "bytes=0-", 100 => RangeRequest::Partial { start: 0, end: 99 },
        parse_bounded_range_returns_it: "bytes=10-19", 100 => RangeRequest::Partial { start: 10, end: 19 },
        parse_end_past_size_is_clamped: "bytes=90-500", 100 => RangeRequest::Partial { start: 90, end: 99 },
        parse_last_byte_only_returns_it: "bytes=99-99", 100 => RangeRequest::Partial { start: 99, end: 99 },
        parse_suffix_returns_the_tail: "bytes=-10", 100 => RangeRequest::Partial { start: 90, end: 99 },
        parse_suffix_longer_than_file_returns_all: "bytes=-500", 100 => RangeRequest::Partial { start: 0, end: 99 },
        parse_zero_suffix_is_unsatisfiable: "bytes=-0", 100 => RangeRequest::Unsatisfiable,
        parse_start_at_size_is_unsatisfiable: "bytes=100-", 100 => RangeRequest::Unsatisfiable,
        parse_any_range_of_empty_file_is_unsatisfiable: "bytes=0-", 0 => RangeRequest::Unsatisfiable,
        parse_reversed_range_is_ignored: "bytes=20-10", 100 => RangeRequest::Full,
        parse_multiple_ranges_are_ignored: "bytes=0-1,5-6", 100 => RangeRequest::Full,
        parse_other_unit_is_ignored: "items=0-1", 100 => RangeRequest::Full,
        parse_garbage_is_ignored: "bytes=a-b", 100 => RangeRequest::Full,
    }
}
