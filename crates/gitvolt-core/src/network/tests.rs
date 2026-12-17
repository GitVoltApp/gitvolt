use super::*;
use base64::Engine;

fn pem(der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}

/// Shaped like a certificate (a DER SEQUENCE), which is all `read_extra_ca` checks.
fn fake_der(n: u8) -> Vec<u8> {
    let mut d = vec![0x30, 0x81, 0x80];
    d.extend(std::iter::repeat_n(n, 128));
    d
}

#[test]
fn a_urls_password_comes_out_and_the_rest_stays() {
    assert_eq!(
        split_password("http://ada:s3cret@proxy.example.com:3128/"),
        ("http://ada@proxy.example.com:3128/".to_string(), Some("s3cret".to_string()))
    );
    assert_eq!(
        split_password("socks5://:pw@proxy.example.com"),
        ("socks5://proxy.example.com".to_string(), Some("pw".to_string()))
    );
    assert_eq!(split_password("http://ada@proxy.example.com").1, None, "a user name alone");
    assert_eq!(split_password("proxy.example.com:3128").1, None);
}

#[test]
fn a_manual_proxys_url_needs_a_known_scheme_and_a_host() {
    assert_eq!(proxy_url_problem("http://proxy.example.com:3128"), None);
    assert_eq!(proxy_url_problem("socks5h://proxy.example.com"), None);
    assert_eq!(proxy_url_problem("proxy.example.com:8080"), None, "http by default, as ureq");
    assert_eq!(proxy_url_problem("http://[::1]:3128"), None);
    assert!(proxy_url_problem("").unwrap().starts_with("Enter the proxy's URL"));
    assert_eq!(
        proxy_url_problem("ftp://proxy.example.com").unwrap(),
        "GitVolt can't use a ftp proxy: use http, https, socks4, socks5 or socks5h"
    );
    assert!(proxy_url_problem("http://:3128").unwrap().contains("needs a host"));
    assert!(proxy_url_problem("http://proxy.example.com:99999").unwrap().contains("needs a host"));
    let shown = proxy_url_problem("http://ada:s3cret@:1").unwrap();
    assert!(!shown.contains("s3cret"), "{shown}");
}

#[test]
fn a_password_that_would_end_the_url_is_refused() {
    assert_eq!(proxy_password_problem("correct-horse:battery"), None);
    assert!(proxy_password_problem("a@b").is_some());
    assert!(proxy_password_problem("a b").is_some());
}

#[test]
fn the_environments_proxy_is_read_in_ureqs_order_its_userinfo_hidden() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert_eq!(environment_proxy(env(&[])), None);
    assert_eq!(
        environment_proxy(env(&[("HTTP_PROXY", "http://a.example.com:1"), ("https_proxy", "http://b.example.com:2")])),
        Some("https_proxy: http://b.example.com:2".into())
    );
    assert_eq!(
        environment_proxy(env(&[("ALL_PROXY", "socks5://ada:s3cret@c.example.com"), ("HTTPS_PROXY", "x")])),
        Some("ALL_PROXY: socks5://***@c.example.com".into())
    );
}

#[test]
fn an_extra_ca_file_gives_its_certificates_or_says_whats_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("ca.pem");
    std::fs::write(&good, format!("# internal CA\n{}{}", pem(&fake_der(1)), pem(&fake_der(2)))).unwrap();
    assert_eq!(read_extra_ca(&good).unwrap(), vec![fake_der(1), fake_der(2)]);

    let missing = dir.path().join("nope.pem");
    assert!(read_extra_ca(&missing).unwrap_err().starts_with("Couldn't read the extra CA certificates in "));
    let empty = dir.path().join("empty.pem");
    std::fs::write(&empty, "nothing here\n").unwrap();
    assert!(
        read_extra_ca(&empty)
            .unwrap_err()
            .ends_with("has no certificate (a PEM file's -----BEGIN CERTIFICATE----- blocks)")
    );
    let garbled = dir.path().join("garbled.pem");
    std::fs::write(&garbled, "-----BEGIN CERTIFICATE-----\n!!!not base64!!!\n-----END CERTIFICATE-----\n").unwrap();
    assert!(read_extra_ca(&garbled).unwrap_err().ends_with("isn't a valid PEM file: a certificate isn't base64"));
    let cut = dir.path().join("cut.pem");
    std::fs::write(&cut, "-----BEGIN CERTIFICATE-----\nMIIB\n").unwrap();
    assert!(read_extra_ca(&cut).unwrap_err().ends_with("a certificate has no END line"));
}

#[test]
fn the_status_names_the_settings_problems() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profile {
        extra_ca_file: Some(dir.path().join("nope.pem").display().to_string()),
        proxy_mode: ProxyMode::Manual,
        proxy_url: Some(String::new()),
        ..Profile::default()
    };
    let s = check(&p, |_| None);
    assert!(s.extra_ca_error.is_some());
    assert_eq!(s.extra_ca_count, None);
    assert!(s.proxy_error.unwrap().starts_with("Enter the proxy's URL"));
    let ok = check(&Profile::default(), |_| None);
    assert_eq!((ok.extra_ca_error, ok.proxy_error, ok.environment_proxy), (None, None, None));
}

#[test]
fn a_profiles_settings_become_the_clients_and_the_same_again_changes_nothing() {
    let p = Profile {
        system_certificates: false,
        proxy_mode: ProxyMode::Manual,
        proxy_url: Some(" http://proxy.example.com:3128 ".into()),
        proxy_bypass: Some("localhost, .internal.example.com  git.example.com".into()),
        ..Profile::default()
    };
    let s = NetworkSettings::of(&p);
    assert!(!s.system_certificates);
    assert_eq!(
        s.proxy,
        ProxySetting::Manual {
            url: "http://proxy.example.com:3128".into(),
            bypass: vec!["localhost".into(), ".internal.example.com".into(), "git.example.com".into()],
        }
    );
    let n = ActiveNetwork { settings: s, proxy_password: Some(Secret::new("pw")) };
    set_active(n.clone());
    let (generation, active) = active();
    assert_eq!(*active, n);
    set_active(n);
    assert_eq!(self::active().0, generation, "unchanged");
    set_active(ActiveNetwork::default());
    assert!(self::active().0 > generation);
}

#[tokio::test]
async fn gits_own_network_config_is_read_with_a_proxys_userinfo_hidden() {
    let r = crate::testing::TestRepo::new();
    r.git(&["config", "http.proxy", "http://ada:s3cret@proxy.example.com:3128"]);
    r.git(&["config", "http.sslCAInfo", "/etc/ssl/internal-ca.pem"]);
    let cli = GitCli::new(Arc::new(crate::log::CommandLog::new(100)));
    let got = git_network(&cli, Some(r.path())).await.unwrap();
    assert_eq!(
        got[0],
        GitConfigValue { key: "http.proxy".into(), value: Some("http://***@proxy.example.com:3128".into()) }
    );
    assert_eq!(got[1], GitConfigValue { key: "http.sslCAInfo".into(), value: Some("/etc/ssl/internal-ca.pem".into()) });
    assert_eq!(got.len(), if cfg!(windows) { 3 } else { 2 });
}

#[test]
fn a_password_with_a_slash_question_mark_or_hash_still_comes_out_whole() {
    for pw in ["pa/ss", "pa?ss", "pa#ss", "p@ss/w?rd#"] {
        let url = format!("http://ada:{pw}@proxy.example.com:3128");
        assert_eq!(
            split_password(&url),
            ("http://ada@proxy.example.com:3128".to_string(), Some(pw.to_string())),
            "{pw}"
        );
        assert_eq!(hide_userinfo(&url), "http://***@proxy.example.com:3128");
        let shown = proxy_url_problem(&format!("http://ada:{pw}@:1")).unwrap();
        assert!(!shown.contains("ss"), "{shown}");
    }
    assert_eq!(proxy_url_problem("http://ada:pa/ss@proxy.example.com:3128"), None, "the host is after the last @");
}

#[test]
fn a_bypass_list_takes_hosts_ips_subdomains_and_all_but_not_what_ureq_would_match_too_widely() {
    let list = |s: &str| bypass_list(s);
    for ok in ["git.example.com", "10.0.0.5", ".example.com", "*.example.com", "*", "localhost", "::1"] {
        assert_eq!(bypass_problem(&list(ok)), None, "{ok}");
    }
    for bad in ["10.", "*example.com", "git*", "git.*.example.com", "10.0.0.0/8", ".", "..example.com"] {
        assert_eq!(
            bypass_problem(&list(&format!("localhost, {bad}"))).unwrap(),
            format!(
                "GitVolt can't use \"{bad}\" in No proxy for: use a host or IP address (git.example.com, 10.0.0.5), .example.com for its subdomains, or * for all"
            ),
        );
    }
    let p = Profile {
        proxy_mode: ProxyMode::Manual,
        proxy_url: Some("http://proxy.example.com:3128".into()),
        proxy_bypass: Some("10.".into()),
        ..Profile::default()
    };
    assert!(check(&p, |_| None).bypass_error.unwrap().contains("\"10.\""));
}
