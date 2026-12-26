//! Rate limits: how they're written in the config, and how long a refused client waits.

use std::time::Duration;

use tachyon_db::rates::Hit;

/// At most `limit` hits in any `window`, counted as a sliding window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub limit: u32,
    pub window: Duration,
}

/// `N/min` or `N/hour` with `N` at least 1, or `off` for no limit.
pub fn parse_rate(s: &str) -> Result<Option<Rate>, String> {
    if s == "off" {
        return Ok(None);
    }
    let refused = || format!("`{s}` isn't a rate; use N/min or N/hour with N at least 1, or off");
    let (n, unit) = s.split_once('/').ok_or_else(refused)?;
    let window = match unit {
        "min" => Duration::from_secs(60),
        "hour" => Duration::from_secs(3_600),
        _ => return Err(refused()),
    };
    // Digits only: `parse` would take a leading `+`. Counts are Postgres `int`s.
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused());
    }
    match n.parse::<u32>() {
        Ok(limit) if limit >= 1 && i32::try_from(limit).is_ok() => Ok(Some(Rate { limit, window })),
        _ => Err(refused()),
    }
}

/// The request limits. `Default` is what a server runs with unless its config says.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitsConfig {
    /// Writes from callers who aren't signed in, per client.
    pub anonymous_writes: Option<Rate>,
    /// Failed sign-ins and bad keys, per client.
    pub credential_failures: Option<Rate>,
    /// Requests this server handles at once.
    pub max_in_flight: usize,
    /// Of those, the most from callers who aren't signed in.
    pub anonymous_in_flight: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        let per_minute = |limit| {
            Some(Rate {
                limit,
                window: Duration::from_secs(60),
            })
        };
        Self {
            anonymous_writes: per_minute(20),
            credential_failures: per_minute(30),
            max_in_flight: 512,
            anonymous_in_flight: 384,
        }
    }
}

/// Whole seconds until the next hit would be allowed: until the sliding count
/// `previous × (1 − elapsed) + current` is at most `limit − 1`. At least 1, never more
/// than the window: a longer wait (any refusal at limit 1, say) is reported as the
/// window, so the client may be refused once more when it comes back.
#[allow(
    dead_code,
    reason = "the limiter that sends Retry-After comes in a later step"
)]
pub(crate) fn retry_after(h: &Hit, rate: &Rate) -> u64 {
    let room = f64::from(rate.limit) - 1.0;
    let (previous, current) = (f64::from(h.previous.max(0)), f64::from(h.current.max(0)));
    // Where the count gets low enough, as a fraction of this window from its start.
    let target = if current > room {
        // This window's hits alone keep it over: wait for the next window, where they
        // become the previous ones and slide out as it goes.
        1.0 + (1.0 - room / current).max(0.0)
    } else if previous > 0.0 {
        (1.0 - (room - current) / previous).max(h.elapsed)
    } else {
        h.elapsed
    };
    let window = rate.window.as_secs_f64();
    let secs = ((target - h.elapsed) * window).ceil();
    // `as` saturates, and NaN becomes 0, which the clamp lifts to 1.
    (secs as u64).clamp(1, rate.window.as_secs().max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(previous: i32, current: i32, elapsed: f64) -> Hit {
        Hit {
            allowed: false,
            current,
            previous,
            elapsed,
        }
    }

    #[test]
    fn rates_parse_minutes_hours_and_off() {
        assert_eq!(
            parse_rate("20/min").unwrap(),
            Some(Rate {
                limit: 20,
                window: Duration::from_secs(60)
            })
        );
        assert_eq!(
            parse_rate("5/hour").unwrap(),
            Some(Rate {
                limit: 5,
                window: Duration::from_secs(3_600)
            })
        );
        assert_eq!(parse_rate("off").unwrap(), None);
        assert_eq!(
            parse_rate("2147483647/min").unwrap().unwrap().limit,
            2_147_483_647
        );
        for bad in [
            "0/min",
            "-1/min",
            "x/min",
            "20",
            "20/day",
            "/min",
            "",
            "20/minute",
            "+5/min",
            "20 / min",
            " 20/min",
            "20/min ",
            "2147483648/min",
            "4294967296/min",
        ] {
            let err = parse_rate(bad).unwrap_err();
            assert!(err.contains("N/min or N/hour"), "{bad}: {err}");
        }
    }

    #[test]
    fn per_second_rates_are_refused() {
        let err = parse_rate("10/sec").unwrap_err();
        assert_eq!(
            err,
            "`10/sec` isn't a rate; use N/min or N/hour with N at least 1, or off"
        );
        assert!(parse_rate("10/s").is_err());
    }

    #[test]
    fn retry_after_is_never_longer_than_the_window() {
        let rate = Rate {
            limit: 3,
            window: Duration::from_secs(60),
        };
        for h in [
            hit(0, 1_000, 0.0),
            hit(1_000_000, 1_000_000, 0.0),
            hit(i32::MAX, i32::MAX, 0.5),
            hit(3, 3, 0.999),
            hit(0, 0, 0.0),
        ] {
            let s = retry_after(&h, &rate);
            assert!((1..=60).contains(&s), "{h:?}: {s}");
        }
    }

    /// The sliding count `secs` after `h`, rolling into the next window if it ends.
    fn count_after(h: &Hit, rate: &Rate, secs: u64) -> f64 {
        let e = h.elapsed + secs as f64 / rate.window.as_secs_f64();
        if e < 1.0 {
            f64::from(h.previous) * (1.0 - e) + f64::from(h.current)
        } else {
            f64::from(h.current) * (2.0 - e).max(0.0)
        }
    }

    #[test]
    fn retry_after_reaches_under_the_limit() {
        for (limit, window) in [(3, 60), (20, 60), (30, 60), (5, 3_600), (1, 60)] {
            let rate = Rate {
                limit,
                window: Duration::from_secs(window),
            };
            let limit = f64::from(limit);
            for previous in 0..=40 {
                for current in 0..=40 {
                    for tenth in 0..10 {
                        let h = hit(previous, current, f64::from(tenth) / 10.0);
                        let s = retry_after(&h, &rate);
                        assert!((1..=window).contains(&s), "{h:?}: {s}");
                        if s < window {
                            // Waiting that long lets the next hit in...
                            let after = count_after(&h, &rate, s);
                            assert!(after + 1.0 <= limit + 1e-9, "{h:?} {limit}: {s}s, {after}");
                            // ...and a second less, unless already 1, wouldn't have, give or
                            // take rounding, where a second late is the safe side.
                            if s > 1 {
                                let sooner = count_after(&h, &rate, s - 1);
                                assert!(
                                    sooner + 1.0 > limit - 1e-9,
                                    "{h:?} {limit}: {s}s, {sooner}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
