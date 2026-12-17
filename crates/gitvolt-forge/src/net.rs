//! Every agent's TLS and proxy, from the active profile's Settings › Network
//! (`gitvolt_core::network::active`): built once per generation of those settings, so a change or
//! another profile reaches the clients at their next request, without a restart.
//!
//! - TLS is rustls either way. With "Use the system's trusted certificates" (the default) the
//!   platform verifier checks the chain (`rustls-platform-verifier`: the Windows certificate
//!   store, the macOS Keychain, the Linux system CA bundle); off, Mozilla's roots bundled with
//!   GitVolt (`webpki-roots`) do. An extra CA file's certificates are trusted besides, either
//!   way. Nothing turns verification off.
//! - The proxy: the environment's (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`, either case, the
//!   first set, with `NO_PROXY`: what ureq reads by default, made explicit), none, or the manual
//!   one with its bypass list and its password from the token store. http and https proxies
//!   tunnel with CONNECT; socks4 and socks5 too.
//!
//! ureq's own TLS connector takes either the platform verifier or specific roots, never both:
//! `TlsConnector` below is its rustls connector with a `ClientConfig` of GitVolt's.

use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::network::{ActiveNetwork, ProxySetting, read_extra_ca};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, TcpConnector,
    Transport, TransportAdapter,
};

/// Which roots verify a server's chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// The OS trust store, through the platform verifier.
    Platform,
    /// Mozilla's roots, bundled with GitVolt.
    Bundled,
}

/// One generation's TLS config and proxy, or why they couldn't be built (a bad extra CA file, a
/// manual proxy without a URL): every request then fails with that.
pub struct Net {
    pub generation: u64,
    built: Result<Parts, GbError>,
}

#[derive(Clone)]
pub struct Parts {
    tls: Arc<rustls::ClientConfig>,
    proxy: Option<ureq::Proxy>,
    pub trust: Trust,
}

static CURRENT: Mutex<Option<Arc<Net>>> = Mutex::new(None);

/// The active settings' parts, built again once their generation moved.
pub fn current() -> Arc<Net> {
    let (generation, active) = gitvolt_core::network::active();
    let mut current = CURRENT.lock().expect("network parts poisoned");
    if let Some(n) = current.as_ref().filter(|n| n.generation == generation) {
        return n.clone();
    }
    let n = Arc::new(Net { generation, built: Parts::build(&active, &|v| std::env::var(v).ok()) });
    if replaces(current.as_ref().map(|c| c.generation), generation) {
        *current = Some(n.clone());
    }
    n
}

/// Whether what was built for `candidate` may replace what's kept for `kept`: only a newer generation does. A
/// request that read the settings just before a change finishes building after the change's own: its older parts
/// serve it, but aren't kept over the newer ones.
pub fn replaces(kept: Option<u64>, candidate: u64) -> bool {
    kept.is_none_or(|k| candidate > k)
}

impl Net {
    pub fn parts(&self) -> Result<&Parts, GbError> {
        self.built.as_ref().map_err(Clone::clone)
    }
}

fn problem(message: String) -> GbError {
    GbError::new(GbErrorKind::Network, message)
}

impl Parts {
    /// `env` reads an environment variable (tests give their own).
    pub fn build(active: &ActiveNetwork, env: &dyn Fn(&str) -> Option<String>) -> Result<Self, GbError> {
        let s = &active.settings;
        let extra = match &s.extra_ca_file {
            Some(path) => read_extra_ca(path).map_err(problem)?,
            None => Vec::new(),
        };
        let extra_ders = || extra.iter().map(|d| rustls::pki_types::CertificateDer::from(d.clone()));
        let unusable = |e: rustls::Error| match &s.extra_ca_file {
            Some(path) => problem(format!("The extra CA certificates in {} couldn't be used: {e}", path.display())),
            None => problem(format!("The system's trusted certificates couldn't be read: {e}")),
        };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| problem(format!("TLS couldn't be set up: {e}")))?;
        let (trust, tls) = if s.system_certificates {
            let verifier =
                rustls_platform_verifier::Verifier::new_with_extra_roots(extra_ders(), provider).map_err(unusable)?;
            // Not dangerous: the platform verifier verifies, with the OS's rules.
            (Trust::Platform, builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier)))
        } else {
            let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            for der in extra_ders() {
                roots.add(der).map_err(unusable)?;
            }
            (Trust::Bundled, builder.with_root_certificates(roots))
        };
        let proxy = match &s.proxy {
            ProxySetting::None => None,
            ProxySetting::Environment => environment_proxy(env),
            ProxySetting::Manual { url, bypass } => {
                if let Some(p) = gitvolt_core::network::proxy_url_problem(url)
                    .or_else(|| gitvolt_core::network::bypass_problem(bypass))
                {
                    return Err(problem(format!("The proxy in Settings › Network: {p}")));
                }
                let bad = |_| problem("The proxy in Settings › Network isn't a URL GitVolt can use".into());
                let p = ureq::Proxy::new(&gitvolt_core::network::split_password(url).0).map_err(bad)?;
                Some(rebuilt(&p, active.proxy_password.as_ref().map(|p| p.expose()), bypass).map_err(bad)?)
            }
        };
        Ok(Self { tls: Arc::new(tls.with_no_client_auth()), proxy, trust })
    }

    /// `builder`'s config with this proxy, and these TLS rules for every https connection.
    pub fn agent(
        &self,
        builder: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
        resolver: impl ureq::unversioned::resolver::Resolver,
    ) -> ureq::Agent {
        let config = builder.proxy(self.proxy.clone()).build();
        ureq::Agent::with_parts(config, connector(self.tls.clone()), resolver)
    }
}

/// The proxy `PROXY_VARS` names, `NO_PROXY`'s hosts left out of it; an unusable value is skipped, as ureq does. So is a
/// `NO_PROXY` entry ureq would match too widely (`bypass_entry_ok`): its host goes through the proxy.
fn environment_proxy(env: &dyn Fn(&str) -> Option<String>) -> Option<ureq::Proxy> {
    let mut bypass =
        gitvolt_core::network::bypass_list(&env("NO_PROXY").or_else(|| env("no_proxy")).unwrap_or_default());
    bypass.retain(|e| gitvolt_core::network::bypass_entry_ok(e));
    gitvolt_core::network::PROXY_VARS.iter().find_map(|v| {
        let url = env(v).filter(|u| !u.trim().is_empty())?;
        rebuilt(&ureq::Proxy::new(url.trim()).ok()?, None, &bypass).ok()
    })
}

/// `p` with `password` (else its own) and `bypass` as its `NO_PROXY` list.
fn rebuilt(p: &ureq::Proxy, password: Option<&str>, bypass: &[String]) -> Result<ureq::Proxy, ureq::Error> {
    let mut b = ureq::Proxy::builder(p.protocol()).host(p.host()).port(p.port()).resolve_target(p.resolve_target());
    let password = password.or(p.password());
    // The builder keeps a password only with a user name; an empty one sends `:<password>`.
    if let Some(user) = p.username().or(password.map(|_| "")) {
        b = b.username(user);
    }
    if let Some(pw) = password {
        b = b.password(pw);
    }
    for host in bypass {
        b = b.no_proxy(host);
    }
    b.build()
}

/// ureq's default chain (SOCKS, CONNECT, TCP, TLS), with GitVolt's TLS.
fn connector(tls: Arc<rustls::ClientConfig>) -> impl Connector {
    ().chain(ureq::unversioned::transport::SocksConnector::default())
        .chain(ConnectProxyConnector::default())
        .chain(TcpConnector::default())
        .chain(TlsConnector(tls))
}

/// ureq's `RustlsConnector`, with a given `ClientConfig`.
struct TlsConnector(Arc<rustls::ClientConfig>);

impl std::fmt::Debug for TlsConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TlsConnector")
    }
}

impl<In: Transport> Connector<In> for TlsConnector {
    type Out = Either<In, TlsTransport>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else { return Ok(None) };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let host = details.uri.host().unwrap_or_default();
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| ureq::Error::Tls("not a host name TLS can check"))?;
        let mut conn = rustls::ClientConnection::new(self.0.clone(), name).map_err(ureq::Error::Rustls)?;
        let mut sock = TransportAdapter::new(transport.boxed());
        sock.set_timeout(details.timeout);
        conn.complete_io(&mut sock)?;
        let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
        Ok(Some(Either::B(TlsTransport { buffers, stream: rustls::StreamOwned { conn, sock } })))
    }
}

struct TlsTransport {
    buffers: LazyBuffers,
    stream: rustls::StreamOwned<rustls::ClientConnection, TransportAdapter>,
}

impl std::fmt::Debug for TlsTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TlsTransport")
    }
}

impl Transport for TlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output)?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// The version of the `webpki-roots` crate GitVolt bundles Mozilla's root store from; a test keeps it equal to
/// Cargo.lock's, and the web UI's Settings text (it can't link the crate) equal to both.
pub const BUNDLED_ROOTS_VERSION: &str = "1.0.9";

/// When that version was published on crates.io, as `Month YYYY`: webpki-roots records no date for its Mozilla data,
/// so its release is the nearest. Bump it with `BUNDLED_ROOTS_VERSION` (the test that catches a version bump says so).
pub const BUNDLED_ROOTS_RELEASED: &str = "July 2026";

/// How many root certificates the bundled store has.
pub fn bundled_roots_count() -> usize {
    webpki_roots::TLS_SERVER_ROOTS.len()
}

#[cfg(test)]
mod tests;
