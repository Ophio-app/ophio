// SPDX-License-Identifier: Apache-2.0
//! Account errors reported by agy in JSON-RPC error replies. Model text is
//! never evidence of a quota or sign-in problem.
use protocol::time::Timestamp;
use serde_json::Value;

/// What an error reply from agy means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The account or key is out of usage for now.
    UsageLimited { resets_at: Option<Timestamp> },
    /// The sign-in or key was refused.
    SignedOut,
    /// Another error, said in agy's words.
    Other,
}

pub(crate) fn read_error(error: &Value, now: Timestamp) -> Refusal {
    classify(
        error["code"].as_i64(),
        error["message"].as_str().unwrap_or_default(),
        now,
    )
}

fn classify(code: Option<i64>, text: &str, now: Timestamp) -> Refusal {
    match code {
        Some(401) => return Refusal::SignedOut,
        Some(429) => {
            return Refusal::UsageLimited {
                resets_at: resets_at(text, now),
            };
        }
        _ => {}
    }
    let upper = text.to_ascii_uppercase();
    if [
        "RESOURCE_EXHAUSTED",
        "QUOTA_EXHAUSTED",
        "(CODE 429)",
        "ERROR 429",
        "INDIVIDUAL QUOTA REACHED",
        "CREDITS BALANCE IS TOO LOW",
    ]
    .iter()
    .any(|mark| upper.contains(mark))
    {
        return Refusal::UsageLimited {
            resets_at: resets_at(text, now),
        };
    }
    if ["UNAUTHENTICATED", "ERROR 401", "(CODE 401)"]
        .iter()
        .any(|mark| upper.contains(mark))
    {
        return Refusal::SignedOut;
    }
    Refusal::Other
}

/// When the quota returns: Google's own time for it, else its delay from now.
pub(crate) fn resets_at(text: &str, now: Timestamp) -> Option<Timestamp> {
    if let Some(at) = after(text, "quotaResetTimeStamp:").and_then(rfc3339) {
        return Some(at);
    }
    ["quotaResetDelay:", "retryDelay:"]
        .iter()
        .find_map(|key| after(text, key).and_then(go_duration))
        .and_then(|ms| now.0.checked_add(ms).map(Timestamp))
}

fn after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let start = text.find(key)? + key.len();
    let rest = text[start..].trim_start_matches([' ', '"']);
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, ',' | ']' | '}' | '"' | ';'))
        .unwrap_or(rest.len());
    Some(&rest[..end]).filter(|s| !s.is_empty())
}

/// A Go duration such as `1h2m3.5s` or `300ms`, in milliseconds.
fn go_duration(text: &str) -> Option<i64> {
    let mut total = 0f64;
    let mut rest = text;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let (unit, len) = if rest.starts_with("ms") {
            (1.0, 2)
        } else if rest.starts_with('h') {
            (3_600_000.0, 1)
        } else if rest.starts_with('m') {
            (60_000.0, 1)
        } else if rest.starts_with('s') {
            (1000.0, 1)
        } else {
            return None;
        };
        total += number * unit;
        rest = &rest[len..];
    }
    (total.is_finite() && (0.0..1e13).contains(&total)).then_some(total as i64)
}

/// `2026-11-20T10:00:00Z` or with an offset, in Unix milliseconds.
fn rfc3339(text: &str) -> Option<Timestamp> {
    let b = text.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let num = |bytes: &[u8]| {
        bytes.iter().try_fold(0i64, |value, digit| {
            digit
                .is_ascii_digit()
                .then(|| value * 10 + i64::from(digit - b'0'))
        })
    };
    let (year, month, day) = (num(&b[0..4])?, num(&b[5..7])?, num(&b[8..10])?);
    let (hour, minute, second) = (num(&b[11..13])?, num(&b[14..16])?, num(&b[17..19])?);
    if b[13] != b':'
        || b[16] != b':'
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &b[19..];
    if let Some(frac) = rest.strip_prefix(b".") {
        let end = frac.iter().take_while(|c| c.is_ascii_digit()).count();
        if end == 0 {
            return None;
        }
        rest = &frac[end..];
    }
    let offset = match rest {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let hours = num(&[*h1, *h2])?;
            let minutes = num(&[*m1, *m2])?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let minutes = hours * 60 + minutes;
            if *sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset * 60;
    Timestamp::from_unix_seconds(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_errors_are_usage_limits_with_their_reset() {
        let now = Timestamp(1_000_000);
        assert_eq!(
            classify(
                None,
                "⚠ RESOURCE_EXHAUSTED (code 429): reason:QUOTA_EXHAUSTED quotaResetDelay:1h2m3s",
                now
            ),
            Refusal::UsageLimited {
                resets_at: Some(Timestamp(1_000_000 + 3_723_000))
            }
        );
        assert_eq!(
            classify(
                None,
                "⚠ Individual quota reached. quotaResetTimeStamp:\"2026-11-20T10:00:00Z\"",
                now
            ),
            Refusal::UsageLimited {
                resets_at: Timestamp::from_unix_seconds(1_795_168_800)
            }
        );
        assert_eq!(
            classify(None, "Your AI credits balance is too low to continue.", now),
            Refusal::UsageLimited { resets_at: None }
        );
    }

    #[test]
    fn refused_sign_ins_and_other_errors() {
        let now = Timestamp(0);
        assert_eq!(
            classify(
                None,
                "⚠ agent executor error: Error 401, Message: x, Status: UNAUTHENTICATED",
                now
            ),
            Refusal::SignedOut
        );
        assert_eq!(
            classify(None, "⚠ NOT_FOUND (code 404): model", now),
            Refusal::Other
        );
    }

    #[test]
    fn times_and_durations_parse() {
        assert_eq!(go_duration("300ms"), Some(300));
        assert_eq!(go_duration("1.5s"), Some(1500));
        assert_eq!(go_duration("abc"), None);
        assert_eq!(rfc3339("1970-01-01T01:00:00+01:00"), Some(Timestamp(0)));
        assert_eq!(rfc3339("1970-01-01T00:00:01.250Z"), Some(Timestamp(1000)));
    }

    #[test]
    fn malformed_unicode_reset_times_do_not_panic() {
        for time in [
            "1970-01-01T0é0:00:00Z",
            "1970-01-01T00:00:00é1234",
            "1970-01-01T00:00:00+0é00",
        ] {
            assert_eq!(rfc3339(time), None);
            assert_eq!(
                resets_at(
                    &format!("quotaResetTimeStamp:{time} retryDelay:1s"),
                    Timestamp(5)
                ),
                Some(Timestamp(1005))
            );
        }
    }
}
