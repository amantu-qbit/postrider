//! The way to the network, as the settings want it.

use crate::EngineOptions;
use pr_net::{CertificateException, NetContext, NetOptions, Proxy};
use pr_types::api::{ProxySettings, Settings};
use pr_types::{Error, Result};

/// If the settings of the proxy make no sense, the error says so, and the way leads nowhere: somebody who
/// wants a proxy does not want to be connected without one.
pub(super) fn open(
    options: &EngineOptions,
    settings: &Settings,
    exceptions: Vec<CertificateException>,
) -> Result<(NetContext, Option<Error>)> {
    let (way, problem) = match settings.proxy.as_ref().map(|p| (p, proxy(p))) {
        None => (None, None),
        Some((_, Ok(proxy))) => (Some(proxy), None),
        // No name ends like this, now or ever (RFC 6761).
        Some((p, Err(e))) => (Some(Proxy::new(p.kind, "proxy.invalid", 1)?), Some(e)),
    };
    Ok((through(options, way, exceptions)?, problem))
}

/// `Invalid` if the settings make no sense.
pub(crate) fn proxy(p: &ProxySettings) -> Result<Proxy> {
    let proxy = Proxy::new(p.kind, &p.host, p.port)?;
    match (&p.username, &p.password) {
        (Some(name), Some(password)) => proxy.with_login(name, password.clone().into_inner()),
        _ => Ok(proxy),
    }
}

/// Straight ahead if there is no proxy.
pub(crate) fn through(
    options: &EngineOptions,
    proxy: Option<Proxy>,
    exceptions: Vec<CertificateException>,
) -> Result<NetContext> {
    let extra_roots = if options.extra_roots.is_empty() {
        Vec::new()
    } else {
        pr_net::roots_from_pem(&options.extra_roots)?
    };
    NetContext::new(NetOptions {
        proxy,
        exceptions,
        extra_roots,
        ..NetOptions::default()
    })
}
