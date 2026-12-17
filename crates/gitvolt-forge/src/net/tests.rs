//! Settings › Network against local servers: an HTTPS one whose certificate a CA made here signed,
//! and a CONNECT proxy. The platform verifier can't be tested against the real OS store
//! hermetically: these prove that the setting selects it (and the bundled roots off), and that
//! an extra CA is trusted with either.

use super::*;
use crate::http::{ClientConfig, HttpClient};
use crate::test_server::{Canned, TestServer};
use gitvolt_core::network::NetworkSettings;
use gitvolt_core::redact::Secret;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

const PROXY_PASSWORD: &str = "FAKE-proxy-pw-7f3a";

fn settings(system: bool, extra: Option<&std::path::Path>, proxy: ProxySetting) -> ActiveNetwork {
    ActiveNetwork {
        settings: NetworkSettings { system_certificates: system, extra_ca_file: extra.map(Into::into), proxy },
        proxy_password: None,
    }
}

fn net(active: &ActiveNetwork, env: &[(&str, &str)]) -> Arc<Net> {
    let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Arc::new(Net {
        generation: 1,
        built: Parts::build(active, &|k| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())),
    })
}

fn client(base: &str, n: Arc<Net>) -> HttpClient {
    HttpClient::new(ClientConfig {
        host: "git.example.com".into(),
        api_base: base.into(),
        token: None,
        headers: vec![],
        timeout: Duration::from_secs(10),
    })
    .with_network(n)
}

/// A CA made for the test, and a server certificate for `name` it signed.
struct TestCa {
    ca_pem: String,
    server: Arc<rustls::ServerConfig>,
}

fn test_ca(name: &str) -> TestCa {
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose};
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, "GitVolt Test CA");
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec![name.to_string()]).unwrap();
    leaf.distinguished_name.push(DnType::CommonName, "git.example.com");
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = leaf.signed_by(&key, &ca).unwrap();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone(), ca.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .unwrap();
    TestCa { ca_pem: ca.pem(), server: Arc::new(server) }
}

/// An HTTPS server answering every request `{"ok":true}`: its base URL.
fn https_server(config: Arc<rustls::ServerConfig>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("https://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let config = config.clone();
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, stream.unwrap());
                let mut reader = BufReader::new(&mut tls);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = r#"{"ok":true}"#;
                let _ = write!(
                    tls,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.flush();
            });
        }
    });
    base
}

fn write_pem(dir: &tempfile::TempDir, text: &str) -> std::path::PathBuf {
    let path = dir.path().join("internal-ca.pem");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn the_setting_picks_the_platform_verifier_or_the_bundled_roots() {
    let on = Parts::build(&settings(true, None, ProxySetting::None), &|_| None).unwrap();
    assert_eq!(on.trust, Trust::Platform);
    let off = Parts::build(&settings(false, None, ProxySetting::None), &|_| None).unwrap();
    assert_eq!(off.trust, Trust::Bundled);
    assert_eq!(Parts::build(&ActiveNetwork::default(), &|_| None).unwrap().trust, Trust::Platform, "on by default");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_signed_by_an_internal_ca_is_trusted_only_with_its_certificate() {
    let ca = test_ca("127.0.0.1");
    let base = https_server(ca.server.clone());
    let dir = tempfile::tempdir().unwrap();
    let pem = write_pem(&dir, &ca.ca_pem);

    let e = client(&base, net(&settings(false, None, ProxySetting::None), &[])).get("/version").await.unwrap_err();
    assert!(e.message.contains("invalid peer certificate"), "{}", e.message);
    assert!(e.message.ends_with("Settings › Network sets which certificates GitVolt trusts."), "{}", e.message);

    let r = client(&base, net(&settings(false, Some(&pem), ProxySetting::None), &[])).get("/version").await.unwrap();
    assert_eq!(r.status, 200, "the bundled roots and the extra CA");
    let r = client(&base, net(&settings(true, Some(&pem), ProxySetting::None), &[])).get("/version").await.unwrap();
    assert_eq!(r.status, 200, "the system's store and the extra CA");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_extra_ca_file_fails_every_request_with_what_is_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let pem = write_pem(&dir, "-----BEGIN CERTIFICATE-----\nnot base64 at all!\n-----END CERTIFICATE-----\n");
    let server = TestServer::start(|_, _| Canned::json(200, "{}"));
    let e = client(&server.base, net(&settings(true, Some(&pem), ProxySetting::None), &[]))
        .get("/version")
        .await
        .unwrap_err();
    assert!(e.message.ends_with("isn't a valid PEM file: a certificate isn't base64"), "{}", e.message);
    assert_eq!(server.hits(), 0, "nothing was sent");
    let missing = dir.path().join("gone.pem");
    let e = client(&server.base, net(&settings(false, Some(&missing), ProxySetting::None), &[]))
        .get("/version")
        .await
        .unwrap_err();
    assert!(e.message.starts_with("Couldn't read the extra CA certificates in "), "{}", e.message);
}

/// A CONNECT proxy: each tunnel's request head, in order; `refuse` answers 407 instead.
struct Proxy {
    url: String,
    heads: Arc<std::sync::Mutex<Vec<String>>>,
}

fn connect_proxy(refuse: bool) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = heads.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut client = stream.unwrap();
                let mut reader = BufReader::new(client.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                seen.lock().unwrap().push(head.clone());
                if refuse {
                    let _ =
                        client.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n");
                    return;
                }
                let target = head.split_whitespace().nth(1).unwrap_or_default().to_string();
                let Ok(upstream) = TcpStream::connect(&target) else { return };
                let _ = client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
                let (mut up_read, mut up_write) = (upstream.try_clone().unwrap(), upstream);
                let mut down_write = client;
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut reader, &mut up_write);
                });
                let _ = std::io::copy(&mut up_read, &mut down_write);
            });
        }
    });
    Proxy { url, heads }
}

fn manual(url: &str, bypass: &[&str]) -> ProxySetting {
    ProxySetting::Manual { url: url.into(), bypass: bypass.iter().map(|h| h.to_string()).collect() }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_proxy_carries_the_requests_with_its_password_and_none_doesnt() {
    let server = TestServer::start(|_, _| Canned::json(200, "{}"));
    let proxy = connect_proxy(false);
    let mut active = settings(true, None, manual(&format!("http://ada@{}", &proxy.url[7..]), &[]));
    active.proxy_password = Some(Secret::new(PROXY_PASSWORD));
    let r = client(&server.base, net(&active, &[])).get("/version").await.unwrap();
    assert_eq!(r.status, 200);
    let heads = proxy.heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].starts_with(&format!("CONNECT {} HTTP/1.1", &server.base[7..])), "{heads:?}");
    use base64::Engine;
    let creds = base64::engine::general_purpose::STANDARD.encode(format!("ada:{PROXY_PASSWORD}"));
    assert!(heads[0].contains(&format!("Proxy-Authorization: Basic {creds}")), "{heads:?}");

    // A bypassed host goes direct; so does everything with no proxy, whatever the environment says.
    let bypassed = settings(true, None, manual(&proxy.url, &["127.0.0.1"]));
    client(&server.base, net(&bypassed, &[])).get("/version").await.unwrap();
    let none = settings(true, None, ProxySetting::None);
    client(&server.base, net(&none, &[("HTTPS_PROXY", &proxy.url)])).get("/version").await.unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 1);
    assert_eq!(server.hits(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_environments_proxy_is_used_unless_no_proxy_names_the_host() {
    let server = TestServer::start(|_, _| Canned::json(200, "{}"));
    let proxy = connect_proxy(false);
    let env = settings(true, None, ProxySetting::Environment);
    client(&server.base, net(&env, &[("https_proxy", &proxy.url)])).get("/version").await.unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 1, "through the proxy");
    client(&server.base, net(&env, &[("HTTP_PROXY", &proxy.url), ("NO_PROXY", "localhost,127.0.0.1")]))
        .get("/version")
        .await
        .unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 1, "NO_PROXY: direct");
    assert_eq!(server.hits(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusing_proxy_fails_the_request_without_showing_the_password() {
    let proxy = connect_proxy(true);
    let mut active = settings(true, None, manual(&format!("http://ada@{}", &proxy.url[7..]), &[]));
    active.proxy_password = Some(Secret::new(PROXY_PASSWORD));
    let e = client("http://git.example.com", net(&active, &[])).get("/version").await.unwrap_err();
    assert!(e.message.contains("407"), "{}", e.message);
    assert!(!format!("{e:?}").contains(PROXY_PASSWORD), "{e:?}");
    let parts = Parts::build(&active, &|_| None).unwrap();
    assert!(!format!("{:?}", parts.proxy).contains(PROXY_PASSWORD), "the proxy's Debug");
}

#[test]
fn a_manual_proxy_without_a_url_is_an_error_not_a_direct_connection() {
    let e = Parts::build(&settings(true, None, manual("", &[])), &|_| None).err().unwrap();
    assert!(e.message.starts_with("The proxy in Settings › Network: Enter the proxy's URL"), "{}", e.message);
}

#[test]
fn a_new_generation_builds_new_parts() {
    gitvolt_core::network::set_active(settings(false, None, ProxySetting::None));
    let first = current();
    assert_eq!(first.parts().unwrap().trust, Trust::Bundled);
    assert!(Arc::ptr_eq(&first, &current()), "the same generation keeps its parts");
    gitvolt_core::network::set_active(settings(true, None, ProxySetting::None));
    let second = current();
    assert!(second.generation > first.generation);
    assert_eq!(second.parts().unwrap().trust, Trust::Platform);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_follows_a_change_of_settings_or_profile_at_its_next_request() {
    let server = TestServer::start(|_, _| Canned::json(200, "{}"));
    let proxy = connect_proxy(false);
    gitvolt_core::network::set_active(settings(true, None, ProxySetting::None));
    let c = HttpClient::new(ClientConfig {
        host: "git.example.com".into(),
        api_base: server.base.clone(),
        token: None,
        headers: vec![],
        timeout: Duration::from_secs(10),
    });
    c.get("/a").await.unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 0);
    gitvolt_core::network::set_active(settings(true, None, manual(&proxy.url, &[])));
    c.get("/b").await.unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 1, "the same client, through the new proxy");
    gitvolt_core::network::set_active(settings(true, None, ProxySetting::None));
    c.get("/c").await.unwrap();
    assert_eq!(proxy.heads.lock().unwrap().len(), 1);
    assert_eq!(server.hits(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_from_the_trusted_ca_for_another_host_is_refused() {
    let ca = test_ca("git.example.com");
    let base = https_server(ca.server.clone());
    let dir = tempfile::tempdir().unwrap();
    let pem = write_pem(&dir, &ca.ca_pem);
    for system in [false, true] {
        let e = client(&base, net(&settings(system, Some(&pem), ProxySetting::None), &[]))
            .get("/version")
            .await
            .unwrap_err();
        assert!(e.message.contains("invalid peer certificate"), "{system}: {}", e.message);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_proxy_password_reaches_the_proxy_at_the_next_request() {
    use base64::Engine;
    let server = TestServer::start(|_, _| Canned::json(200, "{}"));
    let proxy = connect_proxy(false);
    let with = |pw: &str| {
        let mut a = settings(true, None, manual(&format!("http://ada@{}", &proxy.url[7..]), &[]));
        a.proxy_password = Some(Secret::new(pw));
        a
    };
    gitvolt_core::network::set_active(with("FAKE-first-pw"));
    let c = HttpClient::new(ClientConfig {
        host: "git.example.com".into(),
        api_base: server.base.clone(),
        token: None,
        headers: vec![],
        timeout: Duration::from_secs(10),
    });
    c.get("/a").await.unwrap();
    gitvolt_core::network::set_active(with("FAKE-second-pw"));
    c.get("/b").await.unwrap();
    let heads = proxy.heads.lock().unwrap().clone();
    let basic = |pw: &str| {
        format!("Proxy-Authorization: Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("ada:{pw}")))
    };
    assert!(heads[0].contains(&basic("FAKE-first-pw")), "{heads:?}");
    assert!(heads[1].contains(&basic("FAKE-second-pw")), "{heads:?}");
}

#[test]
fn only_a_newer_generation_replaces_what_is_kept() {
    assert!(replaces(None, 3));
    assert!(replaces(Some(3), 4));
    assert!(!replaces(Some(4), 3), "a request that read the settings before a change keeps nothing");
    assert!(!replaces(Some(4), 4));
}

#[test]
fn a_bypass_entry_ureq_would_match_too_widely_is_refused_or_left_out() {
    let e = Parts::build(&settings(true, None, manual("http://proxy.example.com:3128", &["10."])), &|_| None)
        .err()
        .unwrap();
    assert!(
        e.message.starts_with("The proxy in Settings › Network: GitVolt can't use \"10.\" in No proxy for"),
        "{}",
        e.message
    );
    // From the environment, such an entry is left out: its hosts go through the proxy, not direct.
    let env = settings(true, None, ProxySetting::Environment);
    let parts = Parts::build(&env, &|k| match k {
        "HTTPS_PROXY" => Some("http://proxy.example.com:3128".into()),
        "NO_PROXY" => Some("*example.com, 10., git.example.org".into()),
        _ => None,
    })
    .unwrap();
    let p = parts.proxy.unwrap();
    let uri = |h: &str| format!("https://{h}/").parse::<ureq::http::Uri>().unwrap();
    assert!(!p.is_no_proxy(&uri("evil-example.com")));
    assert!(!p.is_no_proxy(&uri("10.evil.example")));
    assert!(p.is_no_proxy(&uri("git.example.org")));
}

#[test]
fn the_bundled_roots_version_is_the_one_in_cargo_lock() {
    let lock = include_str!("../../../../Cargo.lock");
    let entry = lock
        .split("[[package]]")
        .find(|p| p.trim_start().starts_with("name = \"webpki-roots\"\nversion = \"1."))
        .unwrap();
    assert!(
        entry.contains(&format!("version = \"{BUNDLED_ROOTS_VERSION}\"")),
        "bump BUNDLED_ROOTS_VERSION, BUNDLED_ROOTS_RELEASED (its crates.io date) and the web text"
    );
    assert_eq!(bundled_roots_count(), 121, "update the count in both Settings texts");
}
