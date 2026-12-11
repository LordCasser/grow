//! Cached HTTP client with atomic invalidation and connection-time SSRF DNS pinning
//! for `web_fetch`.
//!
//! The `reqwest::Client` is held behind an `ArcSwapOption` so it can be
//! atomically invalidated on transport errors, forcing the next call to rebuild
//! with a fresh connection pool. When no egress proxy is configured, a custom
//! `reqwest::dns::Resolve` implementation validates every resolved IP address against
//! `ssrf::is_blocked_for_host` at socket-connect time, closing the TOCTOU DNS-rebinding
//! window between preflight `check_ssrf` and pooled HTTP connections.

use std::net::SocketAddr;
use std::sync::Arc;

use arc_swap::ArcSwapOption;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use super::config::WebFetchParams;
use super::error::WebFetchError;
use super::ssrf;

/// Connection-layer DNS resolver enforcing Grow's SSRF policy on every resolved IP
/// immediately prior to TCP socket connection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SsrfSafeResolver {
    allow_local: bool,
}

impl SsrfSafeResolver {
    pub(crate) fn new(allow_local: bool) -> Self {
        Self { allow_local }
    }

    fn filter_resolved_addrs(
        host: &str,
        addrs: Vec<SocketAddr>,
        allow_local: bool,
    ) -> Result<Vec<SocketAddr>, std::io::Error> {
        if addrs.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                format!("DNS resolution returned no addresses for {host}"),
            ));
        }
        if let Some(blocked) = addrs
            .iter()
            .find(|addr| ssrf::is_blocked_for_host(addr.ip(), host, allow_local))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "SSRF blocked resolved non-public address {} for host {host}",
                    blocked.ip()
                ),
            ));
        }
        Ok(addrs)
    }
}

impl Resolve for SsrfSafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let allow_local = self.allow_local;
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
                .collect();
            let safe_addrs = Self::filter_resolved_addrs(&host, addrs, allow_local)
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?;
            let iter: Addrs = Box::new(safe_addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Cached, invalidatable HTTP client for web fetching.
///
/// - **Normal path:** `get_or_rebuild()` returns the cached client via a
///   lock-free atomic load.
/// - **On transport error:** call `invalidate()` to atomically set the
///   client to `None`. The next `get_or_rebuild()` falls through and
///   builds a fresh client with a clean connection pool.
#[derive(Clone, Debug)]
pub(crate) struct HttpClient {
    inner: Arc<ArcSwapOption<reqwest::Client>>,
    params: WebFetchParams,
}

impl HttpClient {
    pub(crate) fn new(params: &WebFetchParams) -> Result<Self, WebFetchError> {
        let client = Self::build(params)?;
        Ok(Self {
            inner: Arc::new(ArcSwapOption::from(Some(Arc::new(client)))),
            params: params.clone(),
        })
    }

    /// Get the current client, rebuilding if it was invalidated.
    pub(crate) fn get_or_rebuild(&self) -> Result<Arc<reqwest::Client>, WebFetchError> {
        // Fast path: lock-free atomic load.
        if let Some(client) = self.inner.load_full() {
            return Ok(client);
        }
        // Client was invalidated — rebuild with a fresh connection pool.
        let fresh = Arc::new(Self::build(&self.params)?);
        self.inner.store(Some(Arc::clone(&fresh)));
        Ok(fresh)
    }

    /// Atomically invalidate the cached client. The next `get_or_rebuild()`
    /// will construct a fresh one with a clean connection pool.
    pub(crate) fn invalidate(&self) {
        self.inner.store(None);
    }

    fn build(params: &WebFetchParams) -> Result<reqwest::Client, WebFetchError> {
        let mut builder = reqwest::Client::builder()
            .timeout(params.timeout_secs())
            .connect_timeout(std::time::Duration::from_secs(10))
            // We manage redirects for SSRF.
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .tcp_nodelay(true)
            // Reduce size of incoming payloads.
            .gzip(true)
            .brotli(true)
            .deflate(true);

        // Route all traffic through the egress proxy when configured; otherwise pin
        // connection-time DNS resolution through SsrfSafeResolver to close TOCTOU rebinding.
        if let Some(ref endpoint) = params.proxy_endpoint {
            let proxy = reqwest::Proxy::all(endpoint)
                .map_err(|e| WebFetchError::ProxyConfigError(e.to_string()))?;
            builder = builder.proxy(proxy);
        } else {
            builder = builder.dns_resolver(Arc::new(SsrfSafeResolver::new(params.allow_local())));
        }

        builder.build().map_err(WebFetchError::ClientBuildError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// reqwest is built with `rustls-no-provider` (see the vendoring notes on
    /// the workspace's rustls setup): production installs the ring provider at
    /// CLI startup, but tests bypass startup, so install it once here.
    #[ctor::ctor]
    fn install_rustls_provider() {
        diagnostics::tls::install_ring_provider_once();
    }

    #[test]
    fn get_or_rebuild_returns_client() {
        let client = HttpClient::new(&WebFetchParams::default()).unwrap();
        let http = client.get_or_rebuild().unwrap();
        assert!(Arc::strong_count(&http) >= 1);
    }

    #[test]
    fn invalidate_forces_rebuild() {
        let client = HttpClient::new(&WebFetchParams::default()).unwrap();
        let first = client.get_or_rebuild().unwrap();
        let first_ptr = Arc::as_ptr(&first);

        client.invalidate();

        let second = client.get_or_rebuild().unwrap();
        let second_ptr = Arc::as_ptr(&second);

        // After invalidation, we should get a different client instance.
        assert_ne!(first_ptr, second_ptr);
    }

    #[test]
    fn build_with_proxy_endpoint() {
        let params = WebFetchParams {
            proxy_endpoint: Some("https://proxy.corp.example.com".into()),
            ..Default::default()
        };
        // Should succeed — reqwest accepts the proxy URL.
        let client = HttpClient::new(&params);
        assert!(client.is_ok());
    }

    #[test]
    fn build_without_proxy_is_default() {
        let params = WebFetchParams::default();
        assert!(params.proxy_endpoint.is_none());
        let client = HttpClient::new(&params);
        assert!(client.is_ok());
    }

    #[test]
    fn build_with_invalid_proxy_endpoint() {
        let params = WebFetchParams {
            proxy_endpoint: Some("not a valid url".into()),
            ..Default::default()
        };
        let result = HttpClient::new(&params);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("proxy"),
            "Expected proxy-related error, got: {err}"
        );
    }

    #[test]
    fn ssrf_safe_resolver_rejects_rebinding_to_loopback_and_private_ips() {
        // Public hostname resolving to 127.0.0.1 is rejected even when allow_local=true.
        let rebind_err = SsrfSafeResolver::filter_resolved_addrs(
            "rebind.attacker.example",
            vec!["127.0.0.1:443".parse().unwrap()],
            true,
        )
        .unwrap_err();
        assert_eq!(rebind_err.kind(), std::io::ErrorKind::PermissionDenied);

        // Mixed public + private DNS A records fail closed if ANY resolved IP is non-public.
        let mixed_err = SsrfSafeResolver::filter_resolved_addrs(
            "dual.attacker.example",
            vec![
                "93.184.216.34:443".parse().unwrap(),
                "169.254.169.254:443".parse().unwrap(),
            ],
            false,
        )
        .unwrap_err();
        assert_eq!(mixed_err.kind(), std::io::ErrorKind::PermissionDenied);

        // Explicit localhost is permitted only when allow_local=true.
        assert!(
            SsrfSafeResolver::filter_resolved_addrs(
                "localhost",
                vec!["127.0.0.1:8080".parse().unwrap()],
                false,
            )
            .is_err()
        );
        assert!(
            SsrfSafeResolver::filter_resolved_addrs(
                "localhost",
                vec!["127.0.0.1:8080".parse().unwrap()],
                true,
            )
            .is_ok()
        );

        // Public IP passes cleanly.
        let ok = SsrfSafeResolver::filter_resolved_addrs(
            "docs.rs",
            vec!["1.1.1.1:443".parse().unwrap()],
            false,
        )
        .unwrap();
        assert_eq!(ok.len(), 1);
    }
}
