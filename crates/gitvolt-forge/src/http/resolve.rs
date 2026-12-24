//! A host's name, resolved once, serves its requests for a while. ureq resolves before it looks in
//! its connection pool, so each forge request (a kept-alive connection's too) asked the system
//! resolver again: a poll and an open MR/PR's reads are a dozen lookups of one name. One slow
//! answer (glibc asks again only after 5 s when a query is lost) failed its request, and, the API
//! seeming unreachable, every request of the account for `NETWORK_COOLDOWN_SECS`.
//! - an answer younger than `FRESH` is used as is;
//! - an older one is used at once while one lookup in the background reads the name again; a
//!   name that no longer resolves is forgotten, a lookup that fails otherwise keeps the answer;
//! - none, or none read for `STALE_MAX`: the request looks the name up itself.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

/// An answer this young is used without asking again.
pub(super) const FRESH: Duration = Duration::from_secs(60);
/// An answer not read again for this long is not used: the request looks the name up.
pub(super) const STALE_MAX: Duration = Duration::from_secs(10 * 60);

type Lookup = dyn Fn(&Uri, &Config, NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> + Send + Sync;

struct Entry {
    addrs: Vec<SocketAddr>,
    /// When the name was last read.
    read_at: Instant,
    /// When a background lookup last began: one at a time, and one per `FRESH` when they fail.
    asked_at: Instant,
}

pub(super) struct Cache {
    lookup: Box<Lookup>,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    entries: Mutex<HashMap<String, Entry>>,
}

/// The resolver of every forge agent: one cache for the process, so accounts on one host share it.
pub(super) fn shared() -> CachedResolver {
    static CACHE: LazyLock<Arc<Cache>> = LazyLock::new(|| {
        Arc::new(Cache::new(
            Box::new(|uri, config, timeout| DefaultResolver::default().resolve(uri, config, timeout)),
            Box::new(Instant::now),
        ))
    });
    CachedResolver(CACHE.clone())
}

impl Cache {
    pub(super) fn new(lookup: Box<Lookup>, clock: Box<dyn Fn() -> Instant + Send + Sync>) -> Self {
        Self { lookup, clock, entries: Mutex::new(HashMap::new()) }
    }

    fn key(uri: &Uri) -> Option<String> {
        DefaultResolver::host_and_port(uri.scheme()?, uri.authority()?)
    }

    fn store(&self, key: &str, addrs: &ResolvedSocketAddrs) {
        let now = (self.clock)();
        let entry = Entry { addrs: addrs.iter().copied().collect(), read_at: now, asked_at: now };
        self.entries.lock().expect("resolver cache poisoned").insert(key.to_string(), entry);
    }

    /// What's kept for `key`, and whether a background lookup should begin (marked begun).
    fn kept(&self, key: &str) -> Option<(Vec<SocketAddr>, bool)> {
        let now = (self.clock)();
        let mut entries = self.entries.lock().expect("resolver cache poisoned");
        let e = entries.get_mut(key)?;
        let age = now.saturating_duration_since(e.read_at);
        if age >= STALE_MAX {
            entries.remove(key);
            return None;
        }
        let refresh = age >= FRESH && now.saturating_duration_since(e.asked_at) >= FRESH;
        if refresh {
            e.asked_at = now;
        }
        Some((e.addrs.clone(), refresh))
    }

    fn refreshed(&self, key: &str, answer: Result<ResolvedSocketAddrs, ureq::Error>) {
        match answer {
            Ok(addrs) if !addrs.is_empty() => self.store(key, &addrs),
            Err(ureq::Error::HostNotFound) => {
                self.entries.lock().expect("resolver cache poisoned").remove(key);
            }
            // A slow or failing resolver: the answer kept stays until `STALE_MAX`.
            _ => {}
        }
    }

    pub(super) fn resolve(
        self: &Arc<Self>,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let Some(key) = Self::key(uri) else { return (self.lookup)(uri, config, timeout) };
        if let Some((addrs, refresh)) = self.kept(&key) {
            if refresh {
                let (me, uri, config) = (self.clone(), uri.clone(), config.clone());
                std::thread::spawn(move || {
                    let answer =
                        (me.lookup)(&uri, &config, NextTimeout { after: LOOKUP_LIMIT, reason: ureq::Timeout::Resolve });
                    me.refreshed(&key, answer);
                });
            }
            let mut out = DefaultResolver::default().empty();
            addrs.into_iter().for_each(|a| out.push(a));
            return Ok(out);
        }
        let addrs = (self.lookup)(uri, config, timeout)?;
        self.store(&key, &addrs);
        Ok(addrs)
    }
}

/// A background lookup gives up after this long (nothing waits for it).
const LOOKUP_LIMIT: ureq::unversioned::transport::time::Duration =
    ureq::unversioned::transport::time::Duration::from_secs(30);

pub(super) struct CachedResolver(pub(super) Arc<Cache>);

impl std::fmt::Debug for CachedResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CachedResolver")
    }
}

impl Resolver for CachedResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        self.0.resolve(uri, config, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        cache: Arc<Cache>,
        calls: Arc<AtomicUsize>,
        /// What the next lookups answer: an address's last byte, or `None` (a timeout) / `Some(0)` (not found).
        answer: Arc<Mutex<Option<u8>>>,
        now: Arc<Mutex<Instant>>,
    }

    fn fake() -> Fake {
        let calls = Arc::new(AtomicUsize::new(0));
        let answer = Arc::new(Mutex::new(Some(1)));
        let now = Arc::new(Mutex::new(Instant::now()));
        let (c, a, n) = (calls.clone(), answer.clone(), now.clone());
        let cache = Arc::new(Cache::new(
            Box::new(move |_, _, _| {
                c.fetch_add(1, Ordering::SeqCst);
                match *a.lock().unwrap() {
                    None => Err(ureq::Error::Timeout(ureq::Timeout::Resolve)),
                    Some(0) => Err(ureq::Error::HostNotFound),
                    Some(b) => {
                        let mut out = DefaultResolver::default().empty();
                        out.push(SocketAddr::from(([192, 0, 2, b], 443)));
                        Ok(out)
                    }
                }
            }),
            Box::new(move || *n.lock().unwrap()),
        ));
        Fake { cache, calls, answer, now }
    }

    impl Fake {
        fn ask(&self, url: &str) -> Result<Vec<SocketAddr>, ureq::Error> {
            let uri: Uri = url.parse().unwrap();
            let config = ureq::Agent::config_builder().build();
            let timeout = NextTimeout {
                after: ureq::unversioned::transport::time::Duration::from_secs(5),
                reason: ureq::Timeout::Resolve,
            };
            self.cache.resolve(&uri, &config, timeout).map(|a| a.iter().copied().collect())
        }
        fn pass(&self, d: Duration) {
            let mut n = self.now.lock().unwrap();
            *n += d;
        }
        /// The background lookups begun so far, once they're done.
        fn calls_settle(&self, want: usize) -> usize {
            let until = Instant::now() + Duration::from_secs(5);
            while self.calls.load(Ordering::SeqCst) < want && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(20));
            self.calls.load(Ordering::SeqCst)
        }
    }

    const ONE: [u8; 4] = [192, 0, 2, 1];

    #[test]
    fn a_hosts_requests_share_one_lookup_and_another_host_has_its_own() {
        let f = fake();
        for _ in 0..12 {
            assert_eq!(f.ask("https://git.example.com/api/v4/projects").unwrap(), [SocketAddr::from((ONE, 443))]);
        }
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);
        f.ask("https://git.example.com:8443/api").unwrap();
        f.ask("https://code.example.org/api").unwrap();
        assert_eq!(f.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn an_old_answer_serves_at_once_while_the_name_is_read_again_and_a_slow_resolver_keeps_it() {
        let f = fake();
        f.ask("https://git.example.com/api").unwrap();
        f.pass(FRESH);
        *f.answer.lock().unwrap() = None;
        // A resolver that times out: the request still goes, to the address kept.
        assert_eq!(f.ask("https://git.example.com/api").unwrap(), [SocketAddr::from((ONE, 443))]);
        assert_eq!(f.calls_settle(2), 2, "one lookup in the background");
        f.ask("https://git.example.com/api").unwrap();
        assert_eq!(f.calls_settle(2), 2, "a failed one isn't asked again before FRESH"); // nor late: 3 below
        *f.answer.lock().unwrap() = Some(7);
        f.pass(FRESH);
        assert_eq!(f.ask("https://git.example.com/api").unwrap(), [SocketAddr::from((ONE, 443))]);
        assert_eq!(f.calls_settle(3), 3);
        assert_eq!(f.ask("https://git.example.com/api").unwrap(), [SocketAddr::from(([192, 0, 2, 7], 443))]);
    }

    #[test]
    fn a_name_gone_or_unread_too_long_is_looked_up_by_the_request() {
        let f = fake();
        f.ask("https://git.example.com/api").unwrap();
        f.pass(FRESH);
        *f.answer.lock().unwrap() = Some(0);
        f.ask("https://git.example.com/api").unwrap();
        f.calls_settle(2);
        assert!(matches!(f.ask("https://git.example.com/api"), Err(ureq::Error::HostNotFound)));
        assert_eq!(f.calls.load(Ordering::SeqCst), 3);

        *f.answer.lock().unwrap() = Some(1);
        f.ask("https://code.example.org/api").unwrap();
        f.pass(STALE_MAX);
        *f.answer.lock().unwrap() = None;
        assert!(matches!(f.ask("https://code.example.org/api"), Err(ureq::Error::Timeout(ureq::Timeout::Resolve))));
    }
}
