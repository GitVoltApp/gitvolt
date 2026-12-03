use super::media::image_redirect_followed;
use super::*;
use crate::test_server::{Canned, TestServer, closed_base};
use gitvolt_core::error::ErrorDetail;

const TOKEN: &str = "glpat-FAKE-test-token";
const NOW: i64 = 1_791_115_200;

fn client(base: &str) -> HttpClient {
    HttpClient::with_clock(
        ClientConfig {
            host: "gitlab.example.com".into(),
            api_base: format!("{base}/api/v4"),
            token: Some(Secret::new(TOKEN)),
            headers: vec![("Accept", "application/json")],
            timeout: Duration::from_secs(5),
        },
        Arc::new(|| NOW),
    )
    .with_fresh_window(Duration::ZERO)
}

#[tokio::test]
async fn sends_bearer_auth_and_the_user_agent_and_never_puts_the_token_in_errors() {
    let s = TestServer::start(|_, _| Canned::json(401, r#"{"message":"401 Unauthorized"}"#));
    let e = client(&s.base).get("/user").await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::AuthFailed);
    assert_eq!(e.message, "gitlab.example.com rejected the token: replace it in Settings › Accounts.");
    let head = s.heads.lock().unwrap()[0].clone();
    assert!(head.starts_with("get /api/v4/user http/1.1"), "{head}");
    assert!(head.contains(&format!("authorization: bearer {}", TOKEN.to_ascii_lowercase())), "{head}");
    assert!(head.contains(&format!("user-agent: {}", crate::gravatar::USER_AGENT.to_ascii_lowercase())), "{head}");
    assert!(!format!("{e:?}").contains(TOKEN));
}

#[tokio::test]
async fn a_write_sends_its_json_body_and_a_read_none() {
    let s = TestServer::start(|_, _| Canned::json(200, "{}"));
    let c = client(&s.base);
    c.send_json(Method::Post, "/projects/1/merge_requests/12/draft_notes", &serde_json::json!({"note": "Why?"}))
        .await
        .unwrap();
    c.get("/user").await.unwrap();
    assert_eq!(*s.bodies.lock().unwrap(), [r#"{"note":"Why?"}"#, ""]);
}

/// GitHub answers a conditional GET's 304 with `Content-Encoding: gzip` and no body: the 304
/// answers from the cache, and nothing tries to unzip a body that doesn't exist.
#[tokio::test]
async fn a_304_labelled_gzip_with_no_body_answers_from_the_cache() {
    let s = TestServer::start(|n, _| match n {
        0 => Canned::json(200, r#"{"a":1}"#).header("ETag", "W/\"v1\""),
        _ => Canned {
            status: 304,
            headers: vec![("Content-Encoding".into(), "gzip".into()), ("ETag".into(), "W/\"v1\"".into())],
            body: Vec::new(),
        },
    });
    let c = client(&s.base);
    assert!(!c.get("/repos/o/r/releases").await.unwrap().not_modified);
    let again = c.get("/repos/o/r/releases").await.unwrap();
    assert!(again.not_modified);
    assert_eq!(&*again.body, br#"{"a":1}"#);
    assert_eq!(s.hits(), 2);
}

/// A list's `Link` pages outlive a restart: kept in the stored answer, they come back with
/// its 304 (which carries no `Link`), and a 304 that does carry one wins.
#[tokio::test]
async fn link_pages_are_kept_across_a_restart() {
    let base = Arc::new(std::sync::Mutex::new(String::new()));
    let b = base.clone();
    let s = TestServer::start(move |n, _| {
        let api = format!("{}/api/v4", b.lock().unwrap());
        match n {
            0 => Canned::json(200, "[1]")
                .header("ETag", "\"v1\"")
                .header("Link", &format!("<{api}/t?page=2>; rel=\"next\", <{api}/t?page=3>; rel=\"last\"")),
            1 => Canned { status: 304, headers: vec![("ETag".into(), "\"v1\"".into())], body: Vec::new() },
            _ => Canned {
                status: 304,
                headers: vec![
                    ("ETag".into(), "\"v1\"".into()),
                    ("Link".into(), format!("<{api}/t?page=4>; rel=\"last\"")),
                ],
                body: Vec::new(),
            },
        }
    });
    *base.lock().unwrap() = s.base.clone();
    let api = format!("{}/api/v4", s.base);
    let first = client(&s.base);
    assert_eq!(first.get("/t").await.unwrap().last_page, Some(format!("{api}/t?page=3")));
    let kept = first.export(|_| true);
    assert_eq!(kept[0].last_page, Some(format!("{api}/t?page=3")));

    let after = client(&s.base);
    after.import(kept);
    let again = after.get("/t").await.unwrap();
    assert!(again.not_modified);
    assert_eq!((again.next_page, again.last_page), (Some(format!("{api}/t?page=2")), Some(format!("{api}/t?page=3"))));
    assert_eq!(after.get("/t").await.unwrap().last_page, Some(format!("{api}/t?page=4")), "the 304's own Link");
}

#[tokio::test]
async fn a_get_answered_moments_ago_answers_again_without_a_request_until_a_write() {
    let s = TestServer::start(|_, _| Canned::json(200, r#"{"a":1}"#).header("ETag", "\"v1\""));
    let c = client(&s.base).with_fresh_window(Duration::from_secs(60));
    assert!(!c.get("/projects/1/merge_requests").await.unwrap().not_modified);
    let again = c.get("/projects/1/merge_requests").await.unwrap();
    assert!(again.not_modified && again.etag);
    assert_eq!(s.hits(), 1, "the poll's second read of the list costs nothing");
    c.send_json(Method::Post, "/projects/1/merge_requests/1/notes", &serde_json::json!({"body": "x"})).await.unwrap();
    c.get("/projects/1/merge_requests").await.unwrap();
    assert_eq!(s.hits(), 3, "a write ends it: the read after asks");
    c.expire_fresh();
    c.get("/projects/1/merge_requests").await.unwrap();
    assert_eq!(s.hits(), 4);
    let st = c.take_stats();
    assert_eq!((st.sent, st.not_modified, st.fresh), (4, 0, 1), "the poll's debug line counts");
    assert_eq!(c.take_stats(), Default::default(), "and starts again");
}

#[tokio::test]
async fn a_graphql_query_keeps_what_is_fresh_and_a_mutation_ends_it() {
    let s = TestServer::start(|_, _| Canned::json(200, r#"{"a":1}"#).header("ETag", "\"v1\""));
    let c = client(&s.base).with_fresh_window(Duration::from_secs(60));
    c.get("/projects/1/merge_requests").await.unwrap();
    c.send_json(
        Method::Post,
        "/graphql",
        &serde_json::json!({"query": "query($n: Int!) { a }", "variables": {"n": 1}}),
    )
    .await
    .unwrap();
    c.send_json(Method::Post, "/graphql", &serde_json::json!({"query": "{ viewer { login } }"})).await.unwrap();
    c.get("/projects/1/merge_requests").await.unwrap();
    assert_eq!(s.hits(), 3, "the queries read: the list is still fresh");
    c.send_json(
        Method::Post,
        "/graphql",
        &serde_json::json!({"query": "mutation($id: ID!) { resolve(id: $id) { ok } }"}),
    )
    .await
    .unwrap();
    c.get("/projects/1/merge_requests").await.unwrap();
    assert_eq!(s.hits(), 5, "a mutation writes: the read after asks");
    assert!(!is_graphql_query("http://h/api/v4/notes", br#"{"query": "query { a }"}"#), "only a GraphQL endpoint");
    assert!(!is_graphql_query("http://h/graphql", br#"{"query": "queryX { a }"}"#));
}

/// A burst of lookups with their own cache (avatars by email) doesn't push the poll's
/// validators out: the list's next GET is still conditional.
#[tokio::test]
async fn an_uncached_get_neither_answers_from_nor_fills_the_cache() {
    let s = TestServer::start(|_, head| {
        if head.contains("if-none-match: \"v1\"") {
            Canned::json(304, "")
        } else {
            Canned::json(200, r#"{"a":1}"#).header("ETag", "\"v1\"")
        }
    });
    let c = client(&s.base);
    c.get("/projects/1/merge_requests").await.unwrap();
    let before = c.stored_version();
    for i in 0..ETAG_ENTRIES + 10 {
        assert!(!c.get_uncached(&format!("/avatar?email=a{i}%40example.com")).await.unwrap().not_modified);
    }
    assert_eq!(c.stored_version(), before, "nothing new kept");
    assert!(c.get("/projects/1/merge_requests").await.unwrap().not_modified, "the list's validator stayed");
    c.get_uncached("/avatar?email=a0%40example.com").await.unwrap();
    assert!(!s.heads.lock().unwrap().last().unwrap().contains("if-none-match"), "never conditional");
}

/// A list over a megabyte (long descriptions) is kept like any other: its next poll is a 304.
#[tokio::test]
async fn a_list_of_several_megabytes_is_kept_for_its_etag() {
    let big = format!("[\"{}\"]", "x".repeat(3 * 1024 * 1024));
    let s = TestServer::start(move |_, head| {
        if head.contains("if-none-match") {
            Canned::json(304, "")
        } else {
            Canned::json(200, &big).header("ETag", "\"v1\"")
        }
    });
    let c = client(&s.base);
    assert!(!c.get("/projects/1/merge_requests").await.unwrap().not_modified);
    let again = c.get("/projects/1/merge_requests").await.unwrap();
    assert!(again.not_modified);
    assert_eq!(again.body.len(), 3 * 1024 * 1024 + 4);
    assert_eq!(c.export(|_| true).len(), 1, "and kept across a restart");
}

#[tokio::test]
async fn the_core_budget_is_kept_and_a_spent_one_waits_for_its_reset() {
    let s = TestServer::start(|n, _| match n {
        0 => Canned::json(200, "[]")
            .header("x-ratelimit-limit", "5000")
            .header("x-ratelimit-remaining", "100")
            .header("x-ratelimit-reset", &(NOW + 900).to_string())
            .header("x-ratelimit-resource", "core"),
        1 => Canned::json(200, "{}")
            .header("x-ratelimit-limit", "5000")
            .header("x-ratelimit-remaining", "3")
            .header("x-ratelimit-resource", "graphql"),
        _ => Canned::json(200, "[]")
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", &(NOW + 600).to_string()),
    });
    let c = client(&s.base);
    c.get("/a").await.unwrap();
    c.send_json(Method::Post, "/graphql", &serde_json::json!({})).await.unwrap();
    let r = c.rate_limit();
    assert_eq!(
        (r.remaining, r.limit, r.reset_at, r.limited_until),
        (Some(100), Some(5000), Some(NOW + 900), None),
        "GraphQL's budget is its own"
    );
    assert!(c.get("/b").await.is_ok(), "the answer that spent the last request is good");
    assert_eq!(c.rate_limit().limited_until, Some(NOW + 600));
    let e = c.get("/c").await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::RateLimited);
    assert_eq!(s.hits(), 3, "no request until the reset");
}

#[tokio::test]
async fn an_etag_hit_returns_the_cached_body_as_not_modified() {
    let s = TestServer::start(|n, head| {
        if n == 0 {
            Canned::json(200, r#"{"a":1}"#).header("ETag", "\"v1\"").header("Poll-Interval", "30")
        } else {
            assert!(head.contains("if-none-match: \"v1\""), "{head}");
            Canned::json(304, "")
        }
    });
    let c = client(&s.base);
    let first = c.get("/projects/1").await.unwrap();
    assert!(!first.not_modified);
    assert_eq!(first.poll_interval_secs, Some(30));
    let second = c.get("/projects/1").await.unwrap();
    assert!(second.not_modified);
    assert_eq!(second.body.as_slice(), br#"{"a":1}"#);
    assert_eq!(second.json::<serde_json::Value>("h").unwrap()["a"], 1);
    assert_eq!(s.hits(), 2);
}

#[tokio::test]
async fn a_429_limits_until_retry_after_and_fails_fast_without_a_request() {
    let s =
        TestServer::start(|_, _| Canned::json(429, r#"{"message":"Too Many Requests"}"#).header("Retry-After", "120"));
    let c = client(&s.base);
    let e = c.get("/user").await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::RateLimited);
    assert_eq!(e.message, "gitlab.example.com rate limit reached: try again in 2 min");
    assert_eq!(e.detail, Some(ErrorDetail::RateLimited { until: NOW + 120 }));
    let again = c.get("/projects/1").await.unwrap_err();
    assert_eq!(again.kind, GbErrorKind::RateLimited);
    assert_eq!(s.hits(), 1, "no request while limited");
    assert_eq!(c.rate_limit().limited_until, Some(NOW + 120));
}

#[tokio::test]
async fn a_success_that_started_before_a_429_keeps_the_limit() {
    let s = TestServer::start(|_, _| Canned::json(200, "{}"));
    let c = client(&s.base);
    c.inner.rate.lock().unwrap().limited_until = Some(NOW + 120);
    let raw = Raw { status: 200, body: vec![], headers: HashMap::new() };
    c.observe(&raw).unwrap();
    assert_eq!(c.rate_limit().limited_until, Some(NOW + 120), "not over yet");
    c.inner.rate.lock().unwrap().limited_until = Some(NOW - 1);
    c.observe(&raw).unwrap();
    assert_eq!(c.rate_limit().limited_until, None, "an expired limit is cleared");
}

#[test]
fn github_primary_and_secondary_limits_are_403s_that_say_so() {
    let spent = RateHeaders { remaining: Some(0), reset_at: Some(NOW + 600), ..Default::default() };
    assert_eq!(limited_until(403, &spent, NOW), Some(NOW + 600));
    let secondary = RateHeaders { remaining: Some(4000), retry_after_secs: Some(60), ..Default::default() };
    assert_eq!(limited_until(403, &secondary, NOW), Some(NOW + 60));
    assert_eq!(
        limited_until(403, &RateHeaders { remaining: Some(10), ..Default::default() }, NOW),
        None,
        "a plain 403 is a permission problem"
    );
    assert_eq!(limited_until(429, &RateHeaders::default(), NOW), Some(NOW + DEFAULT_LIMIT_WAIT_SECS));
    let h = rate_headers(
        |n| match n {
            "ratelimit-remaining" => Some("7".into()),
            "ratelimit-reset" => Some((NOW + 30).to_string()),
            _ => None,
        },
        NOW,
    );
    assert_eq!(h, RateHeaders { remaining: Some(7), reset_at: Some(NOW + 30), ..Default::default() });
    assert_eq!(spent_until(&h, NOW), None);
    let gone = RateHeaders { remaining: Some(0), reset_at: Some(NOW + 30), ..Default::default() };
    assert_eq!(spent_until(&gone, NOW), Some(NOW + 30));
    assert_eq!(spent_until(&RateHeaders { reset_at: Some(NOW - 1), ..gone }, NOW), None);
}

#[tokio::test]
async fn get_pages_follows_same_origin_next_links_up_to_the_cap() {
    let s = TestServer::start(move |n, _| match n {
        0 => Canned::json(200, "[1,2]").header("Link", "<BASE/api/v4/forks?page=2>; rel=\"next\""),
        1 => Canned::json(200, "[3]").header("Link", "<https://evil.example/api/v4/forks?page=3>; rel=\"next\""),
        _ => Canned::json(200, "[99]"),
    });
    // The canned Link header names the server by placeholder; the client resolves it below.
    let base = s.base.clone();
    let fixed = client(&s.base).with_link_rewrite(move |l: &str| l.replace("BASE", &base));
    let all = fixed.get_pages("/forks", 5).await.unwrap();
    assert_eq!(
        all,
        vec![serde_json::json!(1), serde_json::json!(2), serde_json::json!(3)],
        "the cross-origin next link isn't followed"
    );
    assert_eq!(s.hits(), 2);
}

#[tokio::test]
async fn an_unreachable_host_is_a_network_error() {
    let e = client(&closed_base()).get("/user").await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Network);
    assert!(e.message.starts_with("Couldn't reach gitlab.example.com: "), "{}", e.message);
}

#[tokio::test]
async fn an_unreachable_api_fails_fast_for_a_minute_then_is_tried_again() {
    let base = closed_base();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let clock = now.clone();
    let c = HttpClient::with_clock(
        ClientConfig {
            host: "gitlab.example.com".into(),
            api_base: format!("{base}/api/v4"),
            token: Some(Secret::new(TOKEN)),
            headers: vec![],
            timeout: Duration::from_secs(5),
        },
        Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
    );
    let first = c.get("/user").await.unwrap_err();
    assert_eq!(first.kind, GbErrorKind::Network);
    // The port answers now, but the gate is closed: nothing is sent.
    let s = TestServer::start_at(base.trim_start_matches("http://"), |_, _| Canned::json(200, "{}"));
    let started = std::time::Instant::now();
    for _ in 0..3 {
        let again = c.get("/projects/1").await.unwrap_err();
        assert_eq!((again.kind, again.message.as_str()), (GbErrorKind::Network, first.message.as_str()));
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(s.hits(), 0, "no request while the forge is taken as down");
    now.store(NOW + NETWORK_COOLDOWN_SECS + 1, std::sync::atomic::Ordering::SeqCst);
    c.get("/user").await.unwrap();
    assert_eq!(s.hits(), 1);
    now.store(NOW, std::sync::atomic::Ordering::SeqCst);
    c.get("/user").await.unwrap();
    assert_eq!(s.hits(), 2, "a success opened the gate");
}

#[tokio::test]
async fn a_slow_api_fails_the_request_but_leaves_the_gate_open() {
    use std::io::{BufRead, BufReader, Write};
    // A live API: the first connection stalls past the client's timeout, the second's answer
    // is cut short, the third answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                match n {
                    0 => std::thread::sleep(Duration::from_millis(1500)),
                    1 => drop(
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"id\""),
                    ),
                    _ => drop(stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")),
                }
            });
        }
    });
    let c = HttpClient::with_clock(
        ClientConfig {
            host: "gitlab.example.com".into(),
            api_base: format!("{base}/api/v4"),
            token: Some(Secret::new(TOKEN)),
            headers: vec![],
            timeout: Duration::from_millis(300),
        },
        Arc::new(|| NOW),
    );
    let stalled = c.get("/user").await.unwrap_err();
    assert_eq!(stalled.kind, GbErrorKind::Network);
    let cut = c.get("/user").await.unwrap_err();
    assert_eq!(cut.kind, GbErrorKind::Network);
    assert!(cut.message.contains("the answer was cut short"), "{}", cut.message);
    c.get("/user").await.unwrap();
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3, "every request was sent: the gate stayed open");
}

#[tokio::test]
async fn get_image_sends_the_token_only_under_its_own_bases() {
    let s = TestServer::start(|_, _| Canned {
        status: 200,
        headers: vec![("Content-Type".into(), "image/png".into())],
        body: b"\x89PNGx".to_vec(),
    });
    let c = client(&s.base);
    let web = format!("{}/web", s.base);
    let (ct, bytes) = c.get_image(&format!("{web}/uploads/a.png"), &web).await.unwrap().unwrap();
    assert_eq!((ct.as_str(), bytes.as_slice()), ("image/png", b"\x89PNGx".as_slice()));
    c.get_image(&format!("{}/web-avatars/a.png", s.base), &web).await.unwrap();
    let heads = s.heads.lock().unwrap().clone();
    assert!(heads[0].contains("authorization: bearer"), "under the web base");
    assert!(!heads[1].contains("authorization"), "same host, another base: no token");
    let other = TestServer::start(|_, _| Canned {
        status: 200,
        headers: vec![("Content-Type".into(), "image/png".into())],
        body: b"\x89PNGy".to_vec(),
    });
    c.get_image(&format!("{}/a.png", other.base), &web).await.unwrap();
    assert!(!other.heads.lock().unwrap()[0].contains("authorization"), "another origin never gets the token");
    assert!(under("https://h/api/v4/x", "https://h/api/v4") && !under("https://h/api/v40", "https://h/api/v4"));
}

#[tokio::test]
async fn requests_never_leave_the_api_base() {
    let other = TestServer::start(|_, _| Canned::json(200, "{}"));
    let s = TestServer::start(|_, _| Canned::json(200, r#"{"ok":true}"#));
    let c = client(&s.base);
    assert!(c.get(&format!("{}/x", other.base)).await.is_err());
    assert!(c.get("@evil.example/x").await.is_err());
    assert!(c.get(".evil.example/x").await.is_err());
    assert!(c.get("//evil.example/x").await.is_err());
    assert_eq!(other.hits(), 0);
    assert_eq!(s.hits(), 0);
    assert!(c.get("/user").await.is_ok());
    assert_eq!(s.hits(), 1);
}

#[tokio::test]
async fn retry_after_is_clamped_end_to_end() {
    let s = TestServer::start(|n, _| match n {
        0 => Canned::json(429, "{}").header("Retry-After", "99999999999999999999999"),
        _ => Canned::json(429, "{}").header("Retry-After", "Sun, 06 Nov 2044 08:49:37 GMT"),
    });
    let c = client(&s.base);
    let e = c.get("/a").await.unwrap_err();
    assert_eq!(e.detail, Some(ErrorDetail::RateLimited { until: NOW + 3600 }));
    let c2 = client(&s.base);
    let e = c2.get("/a").await.unwrap_err();
    assert_eq!(e.detail, Some(ErrorDetail::RateLimited { until: NOW + 3600 }));
}

#[tokio::test]
async fn a_same_api_redirect_keeps_auth_and_others_are_refused() {
    let s = TestServer::start(|_, head| {
        if head.starts_with("get /api/v4/old ") {
            Canned::json(302, "").header("Location", "/api/v4/new")
        } else if head.starts_with("get /api/v4/away ") {
            Canned::json(302, "").header("Location", "http://127.0.0.1:1/x")
        } else {
            assert!(head.contains("authorization: bearer"), "{head}");
            Canned::json(200, r#"{"n":1}"#)
        }
    });
    let c = client(&s.base);
    assert_eq!(c.get("/old").await.unwrap().json::<serde_json::Value>("h").unwrap()["n"], 1);
    let e = c.get("/away").await.unwrap_err();
    assert!(e.message.contains("redirected"), "{}", e.message);
}

#[tokio::test]
async fn a_write_never_follows_a_redirect() {
    let s = TestServer::start(|_, _| Canned::json(307, "").header("Location", "/api/v4/else"));
    let c = client(&s.base);
    let e = c.send_json(Method::Post, "/x", &serde_json::json!({})).await.unwrap_err();
    assert_eq!(e.message, "gitlab.example.com redirected the request; nothing was changed");
    assert_eq!(s.hits(), 1);
}

#[tokio::test]
async fn an_image_redirect_from_a_third_party_never_gains_the_token() {
    let s = TestServer::start(|_, _| Canned {
        status: 200,
        headers: vec![("Content-Type".into(), "image/png".into())],
        body: b"\x89PNGz".to_vec(),
    });
    let target = format!("{}/api/v4/a.png", s.base);
    let other = TestServer::start(move |_, _| Canned::json(302, "").header("Location", &target));
    let c = client(&s.base);
    let got = c.get_image(&format!("{}/a.png", other.base), &format!("{}/web", s.base)).await.unwrap();
    assert!(got.is_some());
    assert!(!s.heads.lock().unwrap()[0].contains("authorization"));
}

#[tokio::test]
async fn a_304_without_a_copy_asks_again_unconditionally_once() {
    let s = TestServer::start(|n, head| {
        if n == 0 {
            Canned::json(304, "")
        } else {
            assert!(!head.contains("if-none-match"), "{head}");
            Canned::json(200, r#"{"a":2}"#)
        }
    });
    let r = client(&s.base).get("/x").await.unwrap();
    assert!(!r.not_modified);
    assert_eq!(r.json::<serde_json::Value>("h").unwrap()["a"], 2);
    assert_eq!(s.hits(), 2);
}

#[test]
fn the_etag_cache_is_lru_and_byte_bounded() {
    let mk = |n: usize| Cached {
        etag: "e".into(),
        body: Arc::new(vec![0; n]),
        poll_interval_secs: None,
        next_page: None,
        last_page: None,
        oauth_scopes: None,
        validated_ms: Default::default(),
        generation: Default::default(),
    };
    let mut c = EtagCache::default();
    c.put("a".into(), mk(1));
    c.put("b".into(), mk(1));
    c.put("a".into(), mk(1));
    assert_eq!(c.order, ["b", "a"]);
    c.put("big1".into(), mk(1024 * 1024));
    for i in 0..40 {
        c.put(format!("k{i}"), mk(1024 * 1024));
    }
    assert!(c.bytes <= ETAG_BYTES);
    assert!(!c.map.contains_key("a"));
}

#[test]
fn pure_helpers() {
    assert_eq!(
        parse_next_link(r#"<https://h/api?page=2>; rel="next", <https://h/api?page=9>; rel="last""#).as_deref(),
        Some("https://h/api?page=2")
    );
    assert_eq!(
        parse_link(r#"<https://h/api?page=2>; rel="next", <https://h/api?page=9>; rel="last""#, "last").as_deref(),
        Some("https://h/api?page=9")
    );
    assert_eq!(parse_next_link(r#"<https://h/api?page=1>; rel="prev""#), None);
    assert_eq!(encode_component("group/sub project@x"), "group%2Fsub%20project%40x");
    assert_eq!(encode_component("a-b_c.d~e"), "a-b_c.d~e");
    assert!(same_origin("https://GitLab.example.com/x", "https://gitlab.example.com"));
    assert!(!same_origin("https://gitlab.example.com:8443/x", "https://gitlab.example.com"));
    assert!(!same_origin("https://u@gitlab.example.com/x", "https://gitlab.example.com"));
    assert_eq!(
        body_message(format!(r#"{{"message":"token glpat-{} is bad"}}"#, "a".repeat(21)).as_bytes()).as_deref(),
        Some("token *** is bad")
    );
    assert_eq!(
        body_message(br#"{"error":"insufficient_scope","error_description":"needs api"}"#).as_deref(),
        Some("needs api")
    );
    assert_eq!(status_error("h", 404, b"").kind, GbErrorKind::NotFound);
    assert_eq!(status_error("h", 422, br#"{"message":"Branch exists"}"#).message, "h: Branch exists");
    assert_eq!(status_error("h", 403, br#"{"message":"insufficient_scope"}"#).message, "h refused: insufficient_scope");
    assert_eq!(status_error("h", 502, b"").message, "h answered HTTP 502");
}
#[test]
fn body_messages_join_gitlab_lists_and_githubs_validation_errors() {
    assert_eq!(
        body_message(br#"{"message": ["Another open merge request already exists for this source branch: !1"]}"#)
            .as_deref(),
        Some("Another open merge request already exists for this source branch: !1")
    );
    assert_eq!(
        body_message(br#"{"message": "Validation Failed", "errors": [{"resource": "PullRequest", "code": "custom", "message": "A pull request already exists for octo-org:feature."}]}"#).as_deref(),
        Some("Validation Failed: A pull request already exists for octo-org:feature.")
    );
    assert_eq!(body_message(br#"{"message": "Validation Failed", "errors": [{"resource": "PullRequest", "field": "head", "code": "missing_field"}]}"#).as_deref(), Some("Validation Failed"));
    assert_eq!(body_message(br#"{"message": ["", " "]}"#), None);
    // GitHub may list the reasons as plain strings.
    assert_eq!(
        body_message(br#"{"message": "Unprocessable Entity", "errors": ["User can only have one pending review per pull request"]}"#).as_deref(),
        Some("Unprocessable Entity: User can only have one pending review per pull request")
    );
    assert_eq!(
        status_error("gitlab.example.com", 409, br#"{"message": ["a", "b"]}"#).message,
        "gitlab.example.com: a; b"
    );
}
#[tokio::test]
async fn get_as_sends_its_own_accept_and_keeps_its_own_etag_copy() {
    let s = TestServer::start(|n, head| {
        let full = head.contains("accept: application/vnd.github.full+json");
        match n {
            0 => {
                assert!(!full, "{head}");
                Canned::json(200, r#"{"v":"plain"}"#).header("ETag", "\"p\"")
            }
            1 => {
                assert!(
                    full && !head.contains("if-none-match"),
                    "another representation: not the plain copy's ETag: {head}"
                );
                Canned::json(200, r#"{"v":"full"}"#).header("ETag", "\"f\"")
            }
            _ => {
                assert!(full && head.contains("if-none-match: \"f\""), "{head}");
                Canned::json(304, "")
            }
        }
    });
    let c = client(&s.base);
    let v = |r: HttpResponse| r.json::<serde_json::Value>("h").unwrap()["v"].clone();
    assert_eq!(v(c.get("/x").await.unwrap()), "plain");
    assert_eq!(v(c.get_as("/x", "application/vnd.github.full+json").await.unwrap()), "full");
    let again = c.get_as("/x", "application/vnd.github.full+json").await.unwrap();
    assert!(again.not_modified);
    assert_eq!(v(again), "full");
}

#[tokio::test]
async fn get_image_within_rechecks_a_redirect_and_tells_forbidden_from_missing() {
    let other = TestServer::start(|_, _| Canned {
        status: 200,
        headers: vec![("Content-Type".into(), "image/png".into())],
        body: b"\x89PNGz".to_vec(),
    });
    let to = format!("{}/elsewhere.png", other.base);
    let s = TestServer::start(move |n, _| match n {
        0 => Canned { status: 302, headers: vec![("Location".into(), to.clone())], body: Vec::new() },
        1 => Canned::json(403, r#"{"message":"expired"}"#),
        3 => Canned { status: 302, headers: vec![("Location".into(), "/web/users/sign_in".into())], body: Vec::new() },
        _ => Canned::json(404, r#"{"message":"404 Not Found"}"#),
    });
    let c = client(&s.base);
    let web = format!("{}/web", s.base);
    let only_web = |u: &str| under(u, &web);
    let host = other.base.trim_start_matches("http://").to_string();
    assert_eq!(
        c.get_image_within(&format!("{web}/a.png"), &web, &only_web).await.unwrap(),
        ImageFetch::Elsewhere(host)
    );
    assert_eq!(other.hits(), 0, "the address off the allowlist was never asked");
    assert_eq!(c.get_image_within(&format!("{web}/b.png"), &web, &only_web).await.unwrap(), ImageFetch::Forbidden(403));
    assert_eq!(c.get_image_within(&format!("{web}/c.png"), &web, &only_web).await.unwrap(), ImageFetch::Missing(404));
    assert_eq!(c.get_image_within(&format!("{web}/e.png"), &web, &only_web).await.unwrap(), ImageFetch::SignIn);
    assert_eq!(s.hits(), 4, "the sign-in page isn't fetched");
    let anywhere = |_: &str| true;
    let direct = c.get_image_within(&format!("{}/d.png", other.base), &web, &anywhere).await.unwrap();
    assert_eq!(direct, ImageFetch::Found { content_type: "image/png".into(), bytes: b"\x89PNGz".to_vec() });
    assert!(!other.heads.lock().unwrap()[0].contains("authorization"), "another origin never gets the token");
}

#[test]
fn an_image_redirect_to_plain_http_is_asked_like_one_off_the_allowlist() {
    let anywhere = |_: &str| true;
    let nowhere = |_: &str| false;
    assert!(
        !image_redirect_followed("https://github.com/a.png", "http://github.com/a.png", &anywhere),
        "https → http: ask, even on an allowed host"
    );
    assert!(!image_redirect_followed("HTTPS://github.com/a.png", "http://cdn.example.org/a.png", &anywhere));
    assert!(image_redirect_followed("https://github.com/a.png", "HTTPS://raw.githubusercontent.com/a.png", &anywhere));
    assert!(
        image_redirect_followed("http://127.0.0.1:9/a.png", "http://127.0.0.1:9/b.png", &anywhere),
        "the harness's plain http"
    );
    assert!(!image_redirect_followed("https://github.com/a.png", "https://cdn.example.org/a.png", &nowhere));
}
