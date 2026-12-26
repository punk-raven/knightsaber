//! The address at which GitHub reaches this server, and whether it leads here.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aws_lc_rs::rand;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use tokio::sync::oneshot;

use crate::look::PublicUrl;

/// How long a check takes at most, and exactly how long one takes that fails.
const CHECK_TIME: Duration = Duration::from_secs(4);
/// Names that only mean something inside one network.
const LOCAL_ENDINGS: [&str; 8] = [
    "localhost",
    "local",
    "internal",
    "lan",
    "home",
    "corp",
    "test",
    "arpa",
];

/// Why GitHub cannot reach an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressProblem {
    Missing,
    /// Not https, or only known inside a network.
    NotPublic,
    /// It has a user, a path or something else that does not belong there.
    NotPlain,
}

impl fmt::Display for AddressProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Missing => "Enter the address of this server.",
            Self::NotPublic => {
                "GitHub cannot reach this. It needs a public address that starts with https."
            }
            Self::NotPlain => {
                "Enter only the address, without a path, like https://reviews.example.com."
            }
        })
    }
}

/// Reads an address that everyone on the internet could reach.
pub(crate) fn public_address(text: &str) -> Result<PublicUrl, AddressProblem> {
    let text = text.trim();
    if text.is_empty() {
        return Err(AddressProblem::Missing);
    }
    if !text.to_lowercase().starts_with("https://") {
        return Err(AddressProblem::NotPublic);
    }
    let address = PublicUrl::parse(text).ok().flatten();
    let address = address.ok_or(AddressProblem::NotPlain)?;
    if is_public_host(address.host()) {
        Ok(address)
    } else {
        Err(AddressProblem::NotPublic)
    }
}

fn is_public_host(host: &str) -> bool {
    let host = host.to_lowercase();
    let Some((_, ending)) = host.rsplit_once('.') else {
        return false;
    };
    // Browsers and libraries also read "127.1" and "0x7f.1" as numbers.
    if ending.starts_with(|c: char| c.is_ascii_digit()) {
        return host.parse().is_ok_and(|ip: Ipv4Addr| is_public_v4(ip));
    }
    !LOCAL_ENDINGS.contains(&ending)
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(ip) = ip.to_ipv4_mapped() {
        return is_public_v4(ip);
    }
    let parts = ip.segments();
    // Only this part is handed out for the internet. Some of it is for examples or wraps an IPv4
    // address.
    let is_global = parts[0] & 0xe000 == 0x2000;
    let is_example = parts[0] == 0x2001 && parts[1] == 0x0db8;
    let is_tunnel = parts[0] == 0x2002 || (parts[0] == 0x2001 && parts[1] == 0);
    is_global && !is_example && !is_tunnel
}

/// Looks up names, but hands out no address inside a private network.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|found| is_public(found.ip())).collect();
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// Finds out whether an address leads to this server: it calls its own health address with a value
/// that only it knows, and waits until that value arrives.
///
/// The answer to the call is never read, and a check that fails always takes the same time. So
/// nobody learns anything about other servers from it.
#[derive(Clone)]
pub(crate) struct AddressCheck {
    http: reqwest::Client,
    waiting: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
}

impl AddressCheck {
    pub fn new() -> Result<Self, reqwest::Error> {
        Self::with(reqwest::Client::builder().dns_resolver(Arc::new(PublicOnly)))
    }

    fn with(client: reqwest::ClientBuilder) -> Result<Self, reqwest::Error> {
        let http = client
            .no_proxy()
            .redirect(Policy::none())
            .timeout(CHECK_TIME)
            .build()?;
        Ok(Self {
            http,
            waiting: Arc::default(),
        })
    }

    pub async fn leads_here(&self, address: &PublicUrl) -> bool {
        self.arrives(address.as_str()).await
    }

    async fn arrives(&self, origin: &str) -> bool {
        let mut value = [0_u8; 32];
        if rand::fill(&mut value).is_err() {
            return false;
        }
        let value = hex::encode(value);
        let (sender, arrived) = oneshot::channel();
        self.waiting().insert(value.clone(), sender);
        let call = self.http.get(format!("{origin}/health?check={value}"));
        let ask = async {
            // Whether it failed must not be seen, not even by how long it took.
            drop(call.send().await);
            std::future::pending::<()>().await;
        };
        let has_arrived = tokio::select! {
            result = arrived => result.is_ok(),
            () = ask => false,
            () = tokio::time::sleep(CHECK_TIME) => false,
        };
        self.waiting().remove(&value);
        has_arrived
    }

    /// Takes in a value that the health address was called with.
    pub fn arrived(&self, value: &str) {
        if let Some(waiting) = self.waiting().remove(value) {
            // The check has given up when nobody listens any more.
            let _ = waiting.send(());
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<()>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::RawQuery;
    use axum::response::Redirect;
    use axum::routing::get;

    use super::*;

    #[test]
    fn only_public_https_addresses_are_taken() {
        for (text, origin) in [
            ("https://reviews.example.com", "https://reviews.example.com"),
            (
                " https://Reviews.example.com/ ",
                "https://Reviews.example.com",
            ),
            ("https://a.example.com:8443", "https://a.example.com:8443"),
            ("https://93.184.215.14", "https://93.184.215.14"),
        ] {
            assert_eq!(public_address(text).unwrap().as_str(), origin);
        }
        assert_eq!(public_address("  "), Err(AddressProblem::Missing));
        for text in [
            "http://reviews.example.com",
            "ftp://reviews.example.com",
            "reviews.example.com",
            "https://localhost",
            "https://localhost:8080",
            "https://app.localhost",
            "https://server",
            "https://nas.local",
            "https://metadata.google.internal",
            "https://127.0.0.1",
            "https://127.1",
            "https://0x7f.1",
            "https://2130706433",
            "https://10.0.0.8",
            "https://172.20.0.1",
            "https://192.168.1.1",
            "https://169.254.169.254",
            "https://100.64.0.1",
            "https://0.0.0.0",
        ] {
            assert_eq!(
                public_address(text),
                Err(AddressProblem::NotPublic),
                "{text}"
            );
        }
        for text in [
            "https://user:pass@reviews.example.com",
            "https://reviews.example.com/panel",
            "https://reviews.example.com?a=b",
            "https://reviews.example.com#a",
            "https://[::1]",
            "https://a b.example.com",
            "https://",
        ] {
            assert_eq!(
                public_address(text),
                Err(AddressProblem::NotPlain),
                "{text}"
            );
        }
    }

    #[test]
    fn a_name_that_leads_into_a_private_network_is_not_called() {
        for ip in [
            "::1",
            "::",
            "::ffff:10.0.0.1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "64:ff9b::a00:1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["2606:4700::1111", "1.1.1.1", "::ffff:1.1.1.1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        origin
    }

    fn check() -> AddressCheck {
        AddressCheck::with(reqwest::Client::builder()).unwrap()
    }

    #[tokio::test]
    async fn an_address_works_only_when_the_value_comes_back_here() {
        let check = check();
        let own = check.clone();
        let health = get(move |RawQuery(query): RawQuery| async move {
            let query = query.unwrap_or_default();
            own.arrived(query.strip_prefix("check=").unwrap_or_default());
        });
        let here = serve(Router::new().route("/health", health)).await;
        assert!(check.arrives(&here).await);
        assert!(check.waiting().is_empty(), "the value counts only once");

        // Another server that is just as healthy is not this one.
        let other = serve(Router::new().route("/health", get(|| async { "ok" }))).await;
        let began = tokio::time::Instant::now();
        assert!(!check.arrives(&other).await);
        assert!(began.elapsed() >= CHECK_TIME, "the time tells something");
        assert!(check.waiting().is_empty());
    }

    #[tokio::test]
    async fn a_check_follows_no_redirect() {
        let hits = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&hits);
        let inside = serve(Router::new().route(
            "/health",
            get(move || async move {
                count.fetch_add(1, Ordering::Relaxed);
            }),
        ))
        .await;
        let target = format!("{inside}/health");
        let outside = serve(Router::new().route(
            "/health",
            get(move || async move { Redirect::temporary(&target) }),
        ))
        .await;
        assert!(!check().arrives(&outside).await);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn the_real_check_does_not_resolve_a_local_name() {
        let found = PublicOnly.resolve("localhost".parse().unwrap()).await;
        assert_eq!(found.map_or(0, Iterator::count), 0);
    }
}
