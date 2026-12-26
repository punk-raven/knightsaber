//! Which addresses may be called. The operator can name a server in the local network, but nobody can
//! make this server talk to the metadata service of a cloud, which hands out credentials.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AddressError {
    #[error("Enter an address that starts with http:// or https://.")]
    NotAnAddress,
    #[error("Enter the address without a name, a password, a question mark or a hash sign.")]
    TooMuch,
    #[error("This address belongs to the network of a cloud provider and is not allowed.")]
    Forbidden,
}

/// Checks the address of an own server and returns it without a slash at the end.
///
/// # Errors
///
/// Fails when it is not a web address, or one that must never be called. A name can still lead to such
/// an address, which is checked again for every connection.
pub fn own_address(text: &str) -> Result<String, AddressError> {
    let url = Url::parse(text.trim()).map_err(|_| AddressError::NotAnAddress)?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(AddressError::NotAnAddress);
    }
    let has_more = !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some();
    if has_more {
        return Err(AddressError::TooMuch);
    }
    if is_forbidden_url(&url) {
        return Err(AddressError::Forbidden);
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Whether the address names a forbidden machine directly. Names are checked when they are resolved.
pub(crate) fn is_forbidden_url(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.parse().is_ok_and(is_forbidden)
}

fn is_forbidden(address: IpAddr) -> bool {
    /// The metadata services outside the link-local range: Alibaba, Oracle and AWS.
    const METADATA: [IpAddr; 3] = [
        IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 0, 192)),
        IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)),
    ];
    let address = match address {
        IpAddr::V6(v6) => embedded_v4(v6).map_or(address, IpAddr::V4),
        IpAddr::V4(_) => address,
    };
    let is_link_local = match address {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    };
    is_link_local || METADATA.contains(&address)
}

/// IPv6 can carry an IPv4 address, which then leads to the same machine.
fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let [first, second, .., high, low] = address.segments();
    let is_translated = (first, second) == (0x64, 0xff9b);
    address.to_ipv4().or_else(|| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        is_translated.then_some(Ipv4Addr::new(a, b, c, d))
    })
}

#[derive(Debug, Error)]
#[error("the address is not allowed")]
struct ForbiddenAddress;

/// Looks names up like any program would, but leaves out forbidden addresses. The connection uses the
/// address that was checked, so a name cannot change in between.
#[derive(Debug)]
pub(crate) struct GuardedDns;

impl Resolve for GuardedDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = found
                .filter(|address| !is_forbidden(address.ip()))
                .collect();
            if allowed.is_empty() {
                return Err(ForbiddenAddress.into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_servers_are_allowed_and_cloud_metadata_is_not() {
        for (text, expected) in [
            ("http://localhost:11434/v1/", "http://localhost:11434/v1"),
            (" http://192.168.1.5:8000/v1 ", "http://192.168.1.5:8000/v1"),
            ("http://[::1]:8000", "http://[::1]:8000"),
            (
                "https://models.example.com/v1",
                "https://models.example.com/v1",
            ),
        ] {
            assert_eq!(own_address(text).as_deref(), Ok(expected));
        }
        for text in [
            "http://169.254.169.254/v1",
            "http://2852039166/",
            "http://0xa9fea9fe/",
            "http://100.100.100.200/",
            "http://[fe80::1]/",
            "http://[fd00:ec2::254]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[64:ff9b::a9fe:a9fe]/",
        ] {
            assert_eq!(own_address(text), Err(AddressError::Forbidden), "{text}");
        }
        for text in ["", "my-server:8000", "ftp://a.test", "file:///etc/passwd"] {
            assert_eq!(own_address(text), Err(AddressError::NotAnAddress), "{text}");
        }
        for text in [
            "http://me:secret@a.test",
            "http://a.test/?key=1",
            "http://a.test/#x",
        ] {
            assert_eq!(own_address(text), Err(AddressError::TooMuch), "{text}");
        }
    }
}
