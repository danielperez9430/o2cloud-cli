//! `--bwlimit`: a limit on how fast a run transfers, shared by all its
//! uploads and downloads (with `-j`, the parallel transfers share it).
//!
//! A token bucket: each byte sent or received takes a token, tokens come
//! back at the limit's rate, and up to a tenth of a second of them can
//! build up (so short pauses don't slow the run down). Taking more than
//! there are leaves a debt, which the taker waits off; waits under a few
//! milliseconds are left to add up instead, as timers can't wait that
//! little, which would otherwise keep the rate well under the limit.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;
// tokio's clock, so a test can run it paused and fast-forward the waits.
use tokio::time::Instant;

/// The slowest limit allowed: below it, a transfer could go two minutes
/// without moving a chunk and be taken for a dead connection (see
/// `api::STALL_TIMEOUT`).
pub const MIN_RATE: u64 = 16 * 1024;

/// How many bytes a throttled upload reads at a time (64 KiB, against
/// the reader's 4 KiB): fewer waits, and the rate holds.
pub const CHUNK: usize = 64 * 1024;

struct Bucket {
    /// Bytes per second.
    rate: f64,
    /// The most tokens that can build up.
    burst: f64,
    state: Mutex<State>,
}

struct State {
    /// Below zero: a debt to wait off.
    tokens: f64,
    last: Instant,
}

static LIMIT: OnceLock<Bucket> = OnceLock::new();

/// Limit the run to `rate` bytes a second (0: no limit). Once per run.
pub fn set(rate: u64) {
    if rate > 0 {
        let _ = LIMIT.set(Bucket::new(rate));
    }
}

/// Whether a limit is set.
pub fn limited() -> bool {
    LIMIT.get().is_some()
}

/// Take `bytes` tokens, waiting as long as the limit says (nothing
/// without a limit).
pub async fn take(bytes: usize) {
    if let Some(bucket) = LIMIT.get() {
        bucket.take(bytes).await;
    }
}

impl Bucket {
    fn new(rate: u64) -> Self {
        let rate = rate as f64;
        let burst = (rate / 10.0).max(CHUNK as f64);
        Bucket {
            rate,
            burst,
            state: Mutex::new(State {
                tokens: burst,
                last: Instant::now(),
            }),
        }
    }

    /// How long to wait after taking `bytes` now.
    fn charge(&self, bytes: usize, now: Instant) -> Duration {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = now.saturating_duration_since(state.last).as_secs_f64();
        // Two takers can read the clock in one order and lock in the
        // other: the clock never goes back, or tokens would be counted
        // twice.
        state.last = state.last.max(now);
        state.tokens = (state.tokens + elapsed * self.rate).min(self.burst);
        state.tokens -= bytes as f64;
        if state.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-state.tokens / self.rate)
        }
    }

    async fn take(&self, bytes: usize) {
        let wait = self.charge(bytes, Instant::now());
        // Shorter than a timer tick: left as a debt the next take waits.
        if wait >= Duration::from_millis(5) {
            tokio::time::sleep(wait).await;
        }
    }
}

/// A rate as `--bwlimit` takes it, as rsync's does: a number of KiB a
/// second, or with a suffix: `K`/`KiB`, `M`/`MiB`, `G`/`GiB` (1024-based)
/// or `KB`, `MB`, `GB` (1000-based), any case, decimals allowed (`1.5M`).
/// `0` is no limit. In bytes a second.
pub fn parse_rate(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let value: f64 = number
        .parse()
        .map_err(|_| format!("'{}' isn't a rate: try 500K or 10M (bytes a second)", text))?;
    let unit = unit.trim().to_ascii_lowercase();
    let unit = unit.strip_suffix("/s").unwrap_or(&unit);
    let factor: f64 = match unit {
        "" | "k" | "kib" => 1024.0,
        "b" => 1.0,
        "m" | "mib" => 1024.0 * 1024.0,
        "g" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        _ => {
            return Err(format!(
                "'{}': unknown unit; use K, M or G (bytes a second, as rsync)",
                text
            ))
        }
    };
    let rate = (value * factor).round();
    if !rate.is_finite() || rate > u64::MAX as f64 {
        return Err(format!("'{}' is too large", text));
    }
    let rate = rate as u64;
    if rate != 0 && rate < MIN_RATE {
        return Err(format!(
            "'{}' is too slow: at least 16K (16 KiB a second), or 0 for no limit",
            text
        ));
    }
    Ok(rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_rate() {
        let k = 1024;
        for (text, want) in [
            ("100", 100 * k),
            ("16K", 16 * k),
            ("500k", 500 * k),
            ("500KiB", 500 * k),
            ("10M", 10 * k * k),
            ("1.5M", 3 * k * k / 2),
            ("1g", k * k * k),
            ("10MB", 10_000_000),
            ("2mb/s", 2_000_000),
            ("20000b", 20_000),
            (" 10M ", 10 * k * k),
            ("0", 0),
        ] {
            assert_eq!(parse_rate(text), Ok(want), "{text}");
        }
        for bad in [
            "", "M", "ten", "10X", "-5M", "10 M B", "1.2.3M", "15K", "100b",
        ] {
            assert!(parse_rate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_bucket_charge() {
        let start = Instant::now();
        let bucket = Bucket::new(1_000_000); // 1 MB/s, burst 100 KB
                                             // The burst goes at once; past it, the wait is the debt.
        assert_eq!(bucket.charge(100_000, start), Duration::ZERO);
        let wait = bucket.charge(50_000, start);
        assert!((wait.as_secs_f64() - 0.05).abs() < 1e-6, "{wait:?}");
        // Half a second later the debt is paid and more tokens are back,
        // but never more than the burst.
        let later = start + Duration::from_secs(10);
        assert_eq!(bucket.charge(100_000, later), Duration::ZERO);
        assert!(bucket.charge(1, later) > Duration::ZERO);
        // A taker that read the clock earlier but locks later doesn't
        // turn the clock back (which would count its time twice).
        let debt = bucket.charge(0, later);
        let _ = bucket.charge(0, later - Duration::from_secs(5));
        assert_eq!(bucket.charge(0, later), debt);
    }

    #[tokio::test(start_paused = true)]
    async fn test_bucket_holds_the_rate_across_takers() {
        // Two transfers sharing 1 MiB/s, in 64 KiB chunks, for 4 MiB in
        // all: about 4 s less the first burst, whoever takes them.
        let bucket = std::sync::Arc::new(Bucket::new(1 << 20));
        let start = tokio::time::Instant::now();
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let bucket = bucket.clone();
            tasks.push(tokio::spawn(async move {
                for _ in 0..32 {
                    bucket.take(CHUNK).await;
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        let took = start.elapsed().as_secs_f64();
        let want = 4.0 - bucket.burst / bucket.rate;
        assert!(
            (took - want).abs() < 0.1,
            "took {took} s, want about {want} s"
        );
    }
}
