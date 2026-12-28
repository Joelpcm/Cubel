//! Slows down those who guess passwords, codes and keys.

use crate::connect::{Code, Error, Result};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    net::IpAddr,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(15 * 60);
const PER_ADDRESS: u32 = 10;
/// Higher: a low one would let anybody lock somebody else out on purpose.
const PER_TARGET: u32 = 50;

#[derive(Default)]
pub struct Limiter(Mutex<HashMap<String, (u32, Instant)>>);

/// An attempt, already counted.
pub struct Attempt<'a> {
    limiter: &'a Limiter,
    keys: [String; 2],
}

impl Limiter {
    /// Count an attempt on `target` before checking it, so that many at once
    /// cannot slip through.
    pub fn attempt(&self, address: IpAddr, target: &str) -> Result<Attempt<'_>> {
        let keys = [format!("from {}", network(address)), format!("on {}", target.to_lowercase())];
        let mut table = self.0.lock();
        let moment = Instant::now();
        table.retain(|_, (_, since)| moment.duration_since(*since) < WINDOW);
        let spent = |key: &String, limit| table.get(key).is_some_and(|(count, _)| *count >= limit);
        if spent(&keys[0], PER_ADDRESS) || spent(&keys[1], PER_TARGET) {
            return Err(Error::new(Code::ResourceExhausted, "too many attempts, wait 15 minutes"));
        }
        for key in &keys {
            table.entry(key.clone()).or_insert((0, moment)).0 += 1;
        }
        Ok(Attempt { limiter: self, keys })
    }
}

impl Attempt<'_> {
    /// It was right. Only this one is forgiven: otherwise somebody with an
    /// account could sign in now and then to keep guessing others.
    pub fn succeeded(self) {
        let mut table = self.limiter.0.lock();
        for key in &self.keys {
            if let Some((count, _)) = table.get_mut(key) {
                *count = count.saturating_sub(1);
            }
        }
    }
}

/// A home gets a whole /64 of IPv6: it counts as one visitor.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() >> 64 << 64).into()),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_guessing_without_punishing_success() {
        let limiter = Limiter::default();
        let home: IpAddr = "192.168.1.2".parse().unwrap();
        for _ in 0..PER_ADDRESS * 2 {
            limiter.attempt(home, "joel").unwrap().succeeded();
        }
        for _ in 0..PER_ADDRESS {
            limiter.attempt(home, "joel").unwrap();
        }
        assert!(limiter.attempt(home, "joel").is_err());
        assert!(limiter.attempt("192.168.1.3".parse().unwrap(), "Joel").is_ok());
        for last in 0..PER_ADDRESS {
            limiter.attempt(format!("2001:db8::{last}").parse().unwrap(), "x").unwrap();
        }
        assert!(limiter.attempt("2001:db8::ffff".parse().unwrap(), "x").is_err());
    }
}
