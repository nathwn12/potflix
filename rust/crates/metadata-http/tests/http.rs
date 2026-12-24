mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{Reply, TestServer};
use metadata_http::{Cancel, CancelError, Error, HttpClient, MAX_429_RETRIES, decode_capped};

#[derive(serde::Deserialize, Debug)]
struct Meta {
    ok: bool,
}

#[derive(serde::Serialize)]
struct GraphQl<'a> {
    query: &'a str,
}

fn server_error() -> Reply {
    Reply {
        status: 500,
        reason: "Internal Server Error",
        retry_after: None,
        body: r#"{"error":"boom"}"#.to_string(),
    }
}

fn header_values(head: &str, name: &str) -> Vec<String> {
    head.lines()
        .filter_map(|line| {
            let (field, value) = line.split_once(':')?;
            field
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
        .collect()
}

#[test]
fn get_sends_the_shared_user_agent_and_accept() {
    let server = TestServer::start(vec![Reply::ok_json("{\"ok\":true}")]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let _: Meta = decode_capped(response).expect("decode");

    let heads = server.heads();
    assert_eq!(heads.len(), 1, "one request expected");
    assert!(
        heads[0].starts_with("GET /meta HTTP/1.1"),
        "request line: {:?}",
        heads[0].lines().next()
    );
    assert_eq!(
        header_values(&heads[0], "user-agent"),
        vec!["potflix-metadata/1.0".to_string()]
    );
    assert_eq!(
        header_values(&heads[0], "accept"),
        vec!["application/json".to_string()]
    );
    for value in header_values(&heads[0], "accept-encoding") {
        assert!(
            !value.contains("gzip") && !value.contains("br"),
            "compression must not be negotiated: accept-encoding: {value}"
        );
    }
}

#[test]
fn post_json_sends_content_type_and_payload() {
    let server = TestServer::start(vec![Reply::ok_json("{\"ok\":true}")]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .post_json(
            &Cancel::background(),
            &server.url("/graphql"),
            &GraphQl {
                query: "query ($search:String){Media(search:$search)}",
            },
        )
        .expect("post");
    let _: Meta = decode_capped(response).expect("decode");

    let heads = server.heads();
    assert_eq!(heads.len(), 1, "one request expected");
    assert!(
        heads[0].starts_with("POST /graphql HTTP/1.1"),
        "request line: {:?}",
        heads[0].lines().next()
    );
    assert_eq!(
        header_values(&heads[0], "content-type"),
        vec!["application/json".to_string()]
    );
    assert_eq!(
        header_values(&heads[0], "user-agent"),
        vec!["potflix-metadata/1.0".to_string()]
    );
    assert_eq!(
        server.bodies(),
        vec!["{\"query\":\"query ($search:String){Media(search:$search)}\"}".to_string()]
    );
}

#[test]
fn decode_capped_rejects_non_2xx_without_the_body() {
    let server = TestServer::start(vec![Reply::too_many_requests(None)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("429 is a response, not a transport error");
    assert_eq!(response.status().as_u16(), 429);
    let err = decode_capped::<Meta>(response).expect_err("429 must not decode");
    assert!(
        matches!(err, Error::Status(status) if status.as_u16() == 429),
        "unexpected error: {err}"
    );
    let message = err.to_string();
    assert!(
        message.contains("unexpected HTTP status 429"),
        "message: {message}"
    );
    assert!(
        !message.contains("rate limited"),
        "the response body must never be logged: {message}"
    );
    assert_eq!(
        server.hits(),
        MAX_429_RETRIES as usize + 1,
        "one initial attempt plus the bounded retries"
    );
}

#[test]
fn persistent_429_stops_after_the_bounded_retries() {
    let server = TestServer::start(vec![Reply::too_many_requests(None)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("429 is a response, not a transport error");
    assert_eq!(response.status().as_u16(), 429);
    assert_eq!(
        server.hits(),
        MAX_429_RETRIES as usize + 1,
        "retries must be capped"
    );
}

#[test]
fn one_retry_on_429_returns_the_second_response() {
    let server = TestServer::start(vec![
        Reply::too_many_requests(Some("0")),
        Reply::ok_json("{\"ok\":true}"),
    ]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(
        server.hits(),
        2,
        "one initial attempt plus exactly one retry"
    );
}

#[test]
fn post_json_is_never_retried_on_429() {
    let server = TestServer::start(vec![
        Reply::too_many_requests(Some("0")),
        Reply::ok_json("{\"ok\":true}"),
    ]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .post_json(
            &Cancel::background(),
            &server.url("/graphql"),
            &GraphQl {
                query: "query {Media}",
            },
        )
        .expect("429 is a response, not a transport error");
    assert_eq!(response.status().as_u16(), 429);
    assert_eq!(server.hits(), 1, "a non-idempotent POST must not retry");
}

#[test]
fn post_json_idempotent_retries_on_429() {
    let server = TestServer::start(vec![
        Reply::too_many_requests(Some("0")),
        Reply::ok_json("{\"ok\":true}"),
    ]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .post_json_idempotent(
            &Cancel::background(),
            &server.url("/graphql"),
            &GraphQl {
                query: "query {Media}",
            },
        )
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(server.hits(), 2, "an idempotent POST retries like a GET");
}

#[test]
fn retry_without_retry_after_waits_for_backoff() {
    let server = TestServer::start(vec![
        Reply::too_many_requests(None),
        Reply::ok_json("{\"ok\":true}"),
    ]);
    let client = HttpClient::new(Duration::from_secs(8));
    let started = Instant::now();
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert!(
        started.elapsed() >= Duration::from_millis(150),
        "the backoff floor was skipped: {:?}",
        started.elapsed()
    );
    assert_eq!(server.hits(), 2);
}

#[test]
fn retry_after_delays_the_retry() {
    let server = TestServer::start(vec![
        Reply::too_many_requests(Some("1")),
        Reply::ok_json("{\"ok\":true}"),
    ]);
    let client = HttpClient::new(Duration::from_secs(8));
    let started = Instant::now();
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the Retry-After was not honored: {:?}",
        started.elapsed()
    );
    assert_eq!(server.hits(), 2);
}

#[test]
fn get_retries_a_500_then_returns_the_second_response() {
    let server = TestServer::start(vec![server_error(), Reply::ok_json(r#"{"ok":true}"#)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(
        server.hits(),
        2,
        "one initial attempt plus exactly one retry"
    );
}

#[test]
fn persistent_5xx_stops_after_the_bounded_retries() {
    let server = TestServer::start(vec![server_error()]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("5xx is a response, not a transport error");
    assert_eq!(response.status().as_u16(), 500);
    let err = decode_capped::<Meta>(response).expect_err("500 must not decode");
    assert!(
        matches!(err, Error::Status(status) if status.as_u16() == 500),
        "unexpected error: {err}"
    );
    assert_eq!(server.hits(), 3, "1 initial attempt plus 2 bounded retries");
}

#[test]
fn post_json_is_never_retried_on_5xx() {
    let server = TestServer::start(vec![server_error(), Reply::ok_json(r#"{"ok":true}"#)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .post_json(
            &Cancel::background(),
            &server.url("/graphql"),
            &GraphQl {
                query: "query {Media}",
            },
        )
        .expect("5xx is a response, not a transport error");
    assert_eq!(response.status().as_u16(), 500);
    assert_eq!(server.hits(), 1, "a non-idempotent POST must not retry");
}

#[test]
fn post_json_idempotent_retries_on_5xx() {
    let server = TestServer::start(vec![server_error(), Reply::ok_json(r#"{"ok":true}"#)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .post_json_idempotent(
            &Cancel::background(),
            &server.url("/graphql"),
            &GraphQl {
                query: "query {Media}",
            },
        )
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(server.hits(), 2, "an idempotent POST retries like a GET");
}

#[test]
fn retry_after_is_bounded_and_cancellable() {
    let server = TestServer::start(vec![Reply::too_many_requests(Some("3600"))]);
    let client = HttpClient::new(Duration::from_secs(8));
    let cancel = Cancel::with_deadline(Duration::from_millis(50));
    let started = Instant::now();
    let err = client
        .get(&cancel, &server.url("/meta"))
        .expect_err("the deadline must abort the retry wait");
    assert!(
        matches!(err, Error::Cancelled(CancelError::DeadlineExceeded)),
        "unexpected error: {err}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the bounded wait took {:?}",
        started.elapsed()
    );
    assert_eq!(
        server.hits(),
        1,
        "the retry must not be sent after the abort"
    );
}

#[test]
fn a_cancelled_scope_aborts_before_the_request() {
    let server = TestServer::start(vec![Reply::ok_json("{\"ok\":true}")]);
    let client = HttpClient::new(Duration::from_secs(8));
    let cancel = Cancel::background();
    cancel.cancel();
    let err = client
        .get(&cancel, &server.url("/meta"))
        .expect_err("a cancelled scope must abort");
    assert!(
        matches!(err, Error::Cancelled(CancelError::Cancelled)),
        "unexpected error: {err}"
    );
    assert_eq!(server.hits(), 0);
}

#[test]
fn decode_capped_ignores_trailing_content() {
    let padded = format!("{{\"ok\":true}}{}", " ".repeat(64 << 10));
    let server = TestServer::start(vec![Reply::ok_json(padded)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
}

#[test]
fn decode_capped_errors_on_an_empty_body() {
    let server = TestServer::start(vec![Reply::ok_json("")]);
    let client = HttpClient::new(Duration::from_secs(8));
    let response = client
        .get(&Cancel::background(), &server.url("/meta"))
        .expect("fetch");
    let err = decode_capped::<Meta>(response).expect_err("an empty body must not decode");
    assert!(matches!(err, Error::Decode(_)), "unexpected error: {err}");
}

struct RedirectReply {
    status: u16,
    location: Option<String>,
    body: String,
}

struct RedirectServer {
    addr: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl RedirectServer {
    fn start(replies: Vec<RedirectReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener
            .set_nonblocking(true)
            .expect("non-blocking listener");
        let addr = listener.local_addr().expect("local addr").to_string();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let replies = Arc::new(Mutex::new(replies));
        let thread_hits = Arc::clone(&hits);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        loop {
                            let mut head: Vec<u8> = Vec::new();
                            let mut buf = [0u8; 1024];
                            while !head.windows(4).any(|window| window == b"\r\n\r\n")
                                && head.len() < 16_384
                            {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(count) => head.extend_from_slice(&buf[..count]),
                                }
                            }
                            if !head.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                            let index = thread_hits.fetch_add(1, Ordering::SeqCst);
                            let reply = {
                                let replies = replies.lock().expect("replies lock");
                                let reply = &replies[index.min(replies.len() - 1)];
                                RedirectReply {
                                    status: reply.status,
                                    location: reply.location.clone(),
                                    body: reply.body.clone(),
                                }
                            };
                            let mut response = format!(
                                "HTTP/1.1 {} X\r\nContent-Length: {}\r\n",
                                reply.status,
                                reply.body.len()
                            );
                            if let Some(location) = &reply.location {
                                response.push_str(&format!("Location: {location}\r\n"));
                            }
                            response.push_str("\r\n");
                            response.push_str(&reply.body);
                            if stream.write_all(response.as_bytes()).is_err() {
                                break;
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return,
                }
            }
        });
        RedirectServer {
            addr,
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for RedirectServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn redirect_to(location: String) -> RedirectReply {
    RedirectReply {
        status: 302,
        location: Some(location),
        body: String::new(),
    }
}

fn ok_reply() -> RedirectReply {
    RedirectReply {
        status: 200,
        location: None,
        body: "{\"ok\":true}".to_string(),
    }
}

#[test]
fn guarded_redirect_to_a_blocked_host_is_never_requested() {
    let blocked = RedirectServer::start(vec![ok_reply()]);
    let blocked_addr = blocked.addr.clone();
    let public = RedirectServer::start(vec![redirect_to(blocked.url("/secret"))]);
    let client = HttpClient::new(Duration::from_secs(8))
        .with_redirect_guard(move |url: &str| !url.contains(blocked_addr.as_str()));
    let err = client
        .get(&Cancel::background(), &public.url("/poster.jpg"))
        .expect_err("a blocked redirect target must fail the fetch");
    assert!(
        matches!(err, Error::RedirectBlocked),
        "unexpected error: {err}"
    );
    assert_eq!(
        blocked.hits(),
        0,
        "the blocked endpoint must never be requested"
    );
    assert_eq!(public.hits(), 1, "only the redirecting endpoint is hit");
}

#[test]
fn guarded_redirect_to_an_allowed_host_returns_the_body() {
    let allowed = RedirectServer::start(vec![ok_reply()]);
    let allowed_addr = allowed.addr.clone();
    let public = RedirectServer::start(vec![redirect_to(allowed.url("/final.jpg"))]);
    let client = HttpClient::new(Duration::from_secs(8))
        .with_redirect_guard(move |url: &str| url.contains(allowed_addr.as_str()));
    let response = client
        .get(&Cancel::background(), &public.url("/poster.jpg"))
        .expect("an allowed redirect must be followed");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(allowed.hits(), 1);
    assert_eq!(public.hits(), 1);
}

#[test]
fn guarded_relative_redirect_resolves_and_is_followed() {
    let server = RedirectServer::start(vec![redirect_to("/final.jpg".to_string()), ok_reply()]);
    let server_addr = server.addr.clone();
    let client = HttpClient::new(Duration::from_secs(8))
        .with_redirect_guard(move |url: &str| url.contains(server_addr.as_str()));
    let response = client
        .get(&Cancel::background(), &server.url("/poster.jpg"))
        .expect("a same-host relative redirect must be followed");
    let meta: Meta = decode_capped(response).expect("decode");
    assert!(meta.ok);
    assert_eq!(
        server.hits(),
        2,
        "the initial request plus the resolved hop"
    );
}

#[test]
fn guarded_redirect_loop_stops_at_the_hop_cap() {
    let server = RedirectServer::start(vec![redirect_to("/loop".to_string())]);
    let client =
        HttpClient::new(Duration::from_secs(8)).with_redirect_guard(|url: &str| !url.is_empty());
    let err = client
        .get(&Cancel::background(), &server.url("/poster.jpg"))
        .expect_err("a redirect loop must stop at the cap");
    assert!(
        matches!(err, Error::RedirectBlocked),
        "unexpected error: {err}"
    );
    assert_eq!(
        server.hits(),
        metadata_http::http::MAX_REDIRECT_HOPS as usize + 1,
        "the initial request plus exactly the capped hops"
    );
}
