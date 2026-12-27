//! Slows down whoever guesses the password.
//!
//! No address can use up the attempts of another one, so a stranger cannot lock the admin out. Many
//! failures from everywhere only make each address wait longer after its own.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::http::HeaderMap;
use ipnet::IpNet;
use tokio::time::Instant;

/// Mistyping happens. Every further failure doubles the wait.
const FREE_ATTEMPTS: u32 = 5;
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);
/// This many failures within an hour from all addresses together take away the free attempts.
const BUSY: u32 = 100;
const MAX_CLIENTS: usize = 10_000;

/// Proxies that may say who is calling.
#[derive(Debug, Clone, Default)]
pub struct TrustedProxies(Arc<[IpNet]>);

impl TrustedProxies {
    /// Reads addresses and networks with commas in between.
    pub fn parse(list: &str) -> Result<Self> {
        let entries = list.split(',').map(str::trim);
        let networks: Vec<IpNet> = entries
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let address = || entry.parse::<IpAddr>().map(IpNet::from);
                entry.parse().or_else(|_| address()).with_context(|| {
                    format!("TRUSTED_PROXIES: {entry:?} is not an address or a network like 172.16.0.0/12")
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self(networks.into()))
    }

    /// Every proxy adds the address it was called from at the end. What stands before the last
    /// address that is no proxy could have been made up by the caller.
    pub(super) fn client(&self, socket: SocketAddr, headers: &HeaderMap) -> IpAddr {
        let is_proxy = |address: &IpAddr| self.0.iter().any(|network| network.contains(address));
        let socket = socket.ip().to_canonical();
        let named = headers.get_all("x-forwarded-for");
        if !is_proxy(&socket) {
            if named.iter().next().is_some() {
                tracing::warn!(
                    address = %socket,
                    "ignoring X-Forwarded-For, because this address is not in TRUSTED_PROXIES"
                );
            }
            return socket;
        }
        let named: Vec<&str> = named
            .iter()
            .flat_map(|value| value.to_str().unwrap_or_default().split(','))
            .collect();
        let mut last = socket;
        for address in named.into_iter().rev() {
            let Ok(address) = address.trim().parse::<IpAddr>() else {
                break;
            };
            last = address.to_canonical();
            if !is_proxy(&last) {
                break;
            }
        }
        last
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Guard(Arc<Mutex<Attempts>>);

#[derive(Debug, Default)]
struct Attempts {
    clients: HashMap<IpAddr, Client>,
    /// Failures from all addresses within the hour that began at this time.
    overall: Option<(Instant, u32)>,
}

#[derive(Debug, Clone, Copy)]
struct Client {
    failures: u32,
    last: Instant,
    blocked_until: Instant,
}

impl Guard {
    /// Counts an attempt as failed before it is checked, so that many at once count too. Returns how
    /// long to wait when it is too early for another one.
    pub fn begin(&self, client: IpAddr) -> Result<(), Duration> {
        let now = Instant::now();
        let mut attempts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        attempts.begin(network(client), now)
    }

    pub fn succeeded(&self, client: IpAddr) {
        let mut attempts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        attempts.clients.remove(&network(client));
        if let Some((_, failures)) = &mut attempts.overall {
            *failures = failures.saturating_sub(1);
        }
    }
}

impl Attempts {
    fn begin(&mut self, client: IpAddr, now: Instant) -> Result<(), Duration> {
        let known = self.clients.get(&client);
        let known = known
            .filter(|known| now - known.last < FORGET_AFTER)
            .copied();
        if let Some(known) = known
            && known.blocked_until > now
        {
            return Err(known.blocked_until - now);
        }
        let (since, overall) = match self.overall {
            Some((since, failures)) if now - since < FORGET_AFTER => (since, failures + 1),
            _ => (now, 1),
        };
        self.overall = Some((since, overall));
        let free = if overall > BUSY { 0 } else { FREE_ATTEMPTS - 1 };
        let failures = known.map_or(0, |known| known.failures) + 1;
        let wait = match failures.checked_sub(free + 1) {
            None => Duration::ZERO,
            Some(extra) => Duration::from_secs(30 << extra.min(8)).min(LONGEST_WAIT),
        };
        self.make_room(now);
        self.clients.insert(
            client,
            Client {
                failures,
                last: now,
                blocked_until: now + wait,
            },
        );
        Ok(())
    }

    fn make_room(&mut self, now: Instant) {
        if self.clients.len() < MAX_CLIENTS {
            return;
        }
        self.clients
            .retain(|_, client| now - client.last < FORGET_AFTER);
        if self.clients.len() >= MAX_CLIENTS {
            let oldest = self.clients.iter().min_by_key(|(_, client)| client.last);
            if let Some(address) = oldest.map(|(address, _)| *address) {
                self.clients.remove(&address);
            }
        }
    }
}

/// One customer usually has a whole /64 of IPv6 addresses.
fn network(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(address) => Ipv6Addr::from_bits(address.to_bits() & (u128::MAX << 64)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// Tries again and again as early as possible and returns the waits.
    fn waits(attempts: &mut Attempts, client: IpAddr, now: &mut Instant, count: usize) -> Vec<u64> {
        let mut waits = Vec::new();
        for _ in 0..count {
            assert_eq!(attempts.begin(client, *now), Ok(()));
            let wait = attempts.clients[&client].blocked_until - *now;
            if !wait.is_zero() {
                assert_eq!(attempts.begin(client, *now), Err(wait));
            }
            waits.push(wait.as_secs());
            *now += wait;
        }
        waits
    }

    #[test]
    fn waits_grow_and_end_and_nobody_waits_for_someone_else() {
        let mut attempts = Attempts::default();
        let mut now = Instant::now();
        let guesser = address("203.0.113.1");
        let grown = waits(&mut attempts, guesser, &mut now, 12);
        assert_eq!(grown[4..], [30, 60, 120, 240, 480, 900, 900, 900]);
        assert_eq!(attempts.begin(address("203.0.113.2"), now), Ok(()));
        now += FORGET_AFTER;
        assert_eq!(waits(&mut attempts, guesser, &mut now, 1), [0]);
    }

    #[test]
    fn many_guessers_get_one_attempt_each_and_still_leave_one_for_the_admin() {
        let mut attempts = Attempts::default();
        let now = Instant::now();
        for number in 0..11_000_u32 {
            let client = IpAddr::V4(number.into());
            assert_eq!(attempts.begin(client, now), Ok(()), "{number}");
        }
        assert!(attempts.clients.len() <= MAX_CLIENTS);
        let admin = address("203.0.113.9");
        assert_eq!(attempts.begin(admin, now), Ok(()));
        assert!(attempts.begin(admin, now).is_err());
    }

    #[test]
    fn neighbors_in_one_ipv6_network_count_as_one() {
        assert_eq!(
            network(address("2001:db8::1")),
            network(address("2001:db8::2"))
        );
        assert_ne!(
            network(address("2001:db8::1")),
            network(address("2001:db8:0:1::1"))
        );
    }

    #[test]
    fn only_a_trusted_proxy_may_name_the_client() {
        let proxies = TrustedProxies::parse("192.0.2.1, 10.0.0.0/8,").unwrap();
        assert!(TrustedProxies::parse("my-proxy").is_err());
        let client = |proxies: &TrustedProxies, socket: &str, named: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in named {
                headers.append("x-forwarded-for", value.parse().unwrap());
            }
            proxies.client(format!("{socket}:9").parse().unwrap(), &headers)
        };
        for (socket, named, expected) in [
            ("10.0.0.1", &["198.51.100.7"][..], "198.51.100.7"),
            // The caller wrote the first address, the proxy added the last one.
            ("10.0.0.1", &["1.1.1.1, 198.51.100.7"], "198.51.100.7"),
            ("10.0.0.1", &["1.1.1.1", "198.51.100.7"], "198.51.100.7"),
            ("10.0.0.1", &["198.51.100.7, 10.0.0.2"], "198.51.100.7"),
            ("10.0.0.1", &["198.51.100.7, junk"], "10.0.0.1"),
            ("10.0.0.1", &[], "10.0.0.1"),
            ("[::ffff:10.0.0.1]", &["198.51.100.7"], "198.51.100.7"),
            ("198.51.100.8", &["1.1.1.1"], "198.51.100.8"),
        ] {
            assert_eq!(
                client(&proxies, socket, named),
                address(expected),
                "{socket} {named:?}"
            );
        }
        let nobody = TrustedProxies::default();
        assert_eq!(
            client(&nobody, "10.0.0.1", &["1.1.1.1"]),
            address("10.0.0.1")
        );
    }
}
