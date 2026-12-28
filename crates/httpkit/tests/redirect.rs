//! Following redirects: RFC 9110 sections 10.2.2 and 15.4.
#![allow(missing_docs)]

use httpkit::client::{ClientConnection, ClientLimits, RequestSpec, Response};
use httpkit::redirect::{
    FollowError, NextHop, Redirect, RedirectError, RedirectPolicy, Step, follow,
};
use httpkit::uri::{HttpUri, UriError};

const HEADERS: &[(&str, &str)] = &[
    ("Authorization", "a"),
    ("cookie", "c"),
    ("PROXY-AUTHORIZATION", "p"),
    ("Content-Type", "text/plain"),
    ("Content-Language", "en"),
    ("Digest", "d"),
    ("Last-Modified", "l"),
    ("Expect", "100-continue"),
    ("Accept", "*/*"),
    ("X-Key", "k"),
    ("Keep-Alive", "1"),
];

fn uri(text: &str) -> HttpUri {
    HttpUri::parse(text).unwrap()
}

fn location(value: &str) -> Vec<(String, String)> {
    vec![("location".to_owned(), value.to_owned())]
}

/// Content may cross origins here: these tests are about what happens to it when it does.
fn start<'a>(method: &'a str, from: &str) -> Redirect<'a> {
    let policy = RedirectPolicy::new(5).allow_cross_origin_content();
    Redirect::new(policy, method, uri(from), HEADERS, b"body")
}

fn names<'a>(spec: &RequestSpec<'a>) -> Vec<&'a str> {
    spec.headers.iter().map(|&(name, _)| name).collect()
}

const fn yes(_: &NextHop<'_>) -> bool {
    true
}

#[test]
fn only_the_five_redirect_statuses_with_a_location_are_followed() {
    for status in [200, 201, 204, 300, 304, 305, 306, 309, 399, 401] {
        let mut redirect = start("GET", "http://h/a");
        let step = redirect.on_response(status, &location("/b"), yes);
        assert_eq!(step, Ok(Step::Final), "{status}");
        assert_eq!(redirect.uri(), &uri("http://h/a"));
    }
    for status in [301, 302, 303, 307, 308] {
        let mut redirect = start("GET", "http://h/a");
        assert_eq!(redirect.on_response(status, &[], yes), Ok(Step::Final));
        let step = redirect.on_response(status, &location("b"), yes);
        assert_eq!(step, Ok(Step::Follow), "{status}");
        assert_eq!(redirect.spec().target, "/b");
        assert_eq!(redirect.followed(), 1);
    }
}

#[test]
fn method_and_content_follow_the_status() {
    // method, status, method afterwards, content kept
    for (method, status, after, kept) in [
        ("POST", 301, "GET", false),
        ("POST", 302, "GET", false),
        ("POST", 303, "GET", false),
        ("POST", 307, "POST", true),
        ("POST", 308, "POST", true),
        ("PUT", 301, "PUT", true),
        ("PUT", 302, "PUT", true),
        ("PUT", 303, "GET", false),
        ("PUT", 307, "PUT", true),
        ("DELETE", 303, "GET", false),
        ("DELETE", 308, "DELETE", true),
        ("GET", 303, "GET", true),
        ("HEAD", 301, "HEAD", true),
        ("HEAD", 303, "HEAD", true),
        ("post", 302, "post", true),
    ] {
        let mut redirect = start(method, "http://h/a");
        redirect.on_response(status, &location("/b"), yes).unwrap();
        let spec = redirect.spec();
        assert_eq!(spec.method, after, "{method} {status}");
        assert_eq!(spec.body.is_empty(), !kept, "{method} {status}");
        let content = [
            "Content-Type",
            "Content-Language",
            "Digest",
            "Last-Modified",
            "Expect",
        ];
        for name in content {
            assert_eq!(
                names(&spec).contains(&name),
                kept,
                "{method} {status} {name}"
            );
        }
        assert!(names(&spec).contains(&"Accept"));
        assert!(!names(&spec).contains(&"Keep-Alive"));
    }
}

#[test]
fn credentials_go_no_further_than_their_origin() {
    let secret = ["Authorization", "cookie", "PROXY-AUTHORIZATION"];
    for (to, same) in [
        ("/b", true),
        ("HTTP://H:80/b", true),
        ("//other/b", false),
        ("http://h:81/b", false),
        ("https://h/b", false),
    ] {
        let mut redirect = start("GET", "http://h/a");
        redirect.on_response(307, &location(to), yes).unwrap();
        for name in secret {
            assert_eq!(names(&redirect.spec()).contains(&name), same, "{to} {name}");
        }
        assert!(names(&redirect.spec()).contains(&"X-Key"));
    }
    // Once removed they stay removed, even back at the first origin.
    let mut redirect = start("GET", "http://h/a");
    redirect
        .on_response(302, &location("http://o/"), yes)
        .unwrap();
    redirect
        .on_response(302, &location("http://h/a"), yes)
        .unwrap();
    assert!(!names(&redirect.spec()).contains(&"Authorization"));

    let policy = RedirectPolicy::new(1).sensitive_header("x-key");
    let mut redirect = Redirect::new(policy, "GET", uri("http://h/"), HEADERS, b"");
    redirect
        .on_response(302, &location("http://o/"), yes)
        .unwrap();
    assert!(!names(&redirect.spec()).contains(&"X-Key"));
}

#[test]
fn https_is_not_left_for_http_unless_the_policy_says_so() {
    let mut redirect = start("GET", "https://h/a");
    let step = redirect.on_response(301, &location("http://h/a"), |_| {
        panic!("the predicate is not asked")
    });
    assert_eq!(step, Err(RedirectError::Downgrade));
    assert_eq!(
        (redirect.uri(), redirect.followed()),
        (&uri("https://h/a"), 0)
    );

    let policy = RedirectPolicy::new(1).allow_https_to_http();
    let mut redirect = Redirect::new(policy, "GET", uri("https://h/a"), HEADERS, b"");
    assert_eq!(
        redirect.on_response(301, &location("http://h/a"), yes),
        Ok(Step::Follow)
    );
    assert!(!names(&redirect.spec()).contains(&"Authorization"));
}

#[test]
fn the_predicate_sees_the_absolute_target_and_can_refuse_it() {
    let mut redirect = start("POST", "https://h/a/b?q");
    let step = redirect.on_response(307, &location("../c?d"), |next| {
        assert_eq!(next.uri().to_string(), "https://h/c?d");
        assert_eq!((next.status(), next.method()), (307, "POST"));
        assert!(next.has_content() && !next.cross_origin());
        false
    });
    assert_eq!(step, Err(RedirectError::Refused));
    // Nothing changed.
    assert_eq!(redirect.uri(), &uri("https://h/a/b?q"));
    assert_eq!(redirect.spec().headers, HEADERS);
    assert_eq!(redirect.followed(), 0);

    let step = redirect.on_response(303, &location("https://o:8443/x"), |next| {
        assert_eq!((next.uri().host(), next.uri().port()), ("o", 8443));
        assert_eq!(next.method(), "GET");
        assert!(!next.has_content() && next.cross_origin());
        true
    });
    assert_eq!(step, Ok(Step::Follow));
    assert_eq!(redirect.spec().host, "o:8443");
}

#[test]
fn a_fragment_is_inherited_when_location_has_none() {
    // The two examples of RFC 9110 section 10.2.2.
    for (from, to, target) in [
        (
            "http://www.example.org/~tim",
            "/People.html#tim",
            "http://www.example.org/People.html#tim",
        ),
        (
            "http://www.example.org/index.html#larry",
            "http://www.example.net/index.html",
            "http://www.example.net/index.html#larry",
        ),
    ] {
        let mut redirect = start("GET", from);
        redirect.on_response(303, &location(to), yes).unwrap();
        assert_eq!(redirect.uri().to_string(), target);
        assert!(!redirect.spec().target.contains('#'));
    }
}

#[test]
fn the_number_of_redirects_is_the_callers() {
    for max in [0, 1, 3] {
        let policy = RedirectPolicy::new(max);
        let mut redirect = Redirect::new(policy, "GET", uri("http://h/"), &[], b"");
        for _ in 0..max {
            let step = redirect.on_response(302, &location("/"), yes);
            assert_eq!(step, Ok(Step::Follow));
        }
        let step = redirect.on_response(302, &location("/"), yes);
        assert_eq!(step, Err(RedirectError::TooManyRedirects));
        assert_eq!(redirect.followed(), max);
    }
}

#[test]
fn hostile_redirect_a_location_that_cannot_be_trusted_is_refused() {
    let step =
        |headers: &[(String, String)]| start("GET", "http://h/a").on_response(302, headers, yes);
    for (value, error) in [
        ("http://user:pw@h/", UriError::Userinfo),
        ("javascript:alert(1)", UriError::UnsupportedScheme),
        ("file:///etc/passwd", UriError::UnsupportedScheme),
        ("http:g", UriError::Host),
        ("//", UriError::Host),
        ("/a b", UriError::Syntax),
        ("/\r\nHost: x", UriError::Syntax),
        ("\\\\evil\\x", UriError::Syntax),
        ("/\u{80}", UriError::Syntax),
    ] {
        assert_eq!(
            step(&location(value)),
            Err(RedirectError::Location(error)),
            "{value:?}"
        );
    }
    let two = [location("/x"), location("/x")].concat();
    assert_eq!(step(&two), Err(RedirectError::MultipleLocation));
    let other = vec![("LOCATION".to_owned(), "/y".to_owned())];
    let mixed = [location("/x"), other].concat();
    assert_eq!(step(&mixed), Err(RedirectError::MultipleLocation));
}

#[test]
fn hostile_redirect_uris_are_bounded() {
    let too_long = Err(RedirectError::Location(UriError::TooLong));
    let long = format!("/{}", "a".repeat(8000));
    let step = start("GET", "http://h/a").on_response(302, &location(&long), yes);
    assert_eq!(step, too_long);
    // The reference itself is bounded, however short the URI it resolves to.
    let dots = "./".repeat(4001);
    let step = start("GET", "http://h/a").on_response(302, &location(&dots), yes);
    assert_eq!(step, too_long);
    // The bound is on the resolved URI too: "http://h/" is nine octets.
    let policy = RedirectPolicy::new(5).max_uri_length(20);
    let mut redirect = Redirect::new(policy, "GET", uri("http://h/"), &[], b"");
    let over = redirect.on_response(302, &location(&"b".repeat(12)), yes);
    assert_eq!(over, too_long);
    let at = redirect.on_response(302, &location(&"b".repeat(11)), yes);
    assert_eq!(at, Ok(Step::Follow));
}

/// One exchange over a fresh connection, the server's octets being `answer`.
fn canned(spec: &RequestSpec<'_>, answer: &str) -> (Vec<u8>, Response) {
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.send_request(spec).unwrap();
    let sent = connection.pending_transmit().to_vec();
    connection.advance_transmit(sent.len());
    connection.feed(answer.as_bytes()).unwrap();
    (sent, connection.poll_response().unwrap())
}

#[test]
fn follow_drives_the_callers_exchange_to_the_final_response() {
    let answers = [
        "HTTP/1.1 307 T\r\nLocation: https://other.example/b\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 303 S\r\nLocation: c\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
    ];
    let mut seen = Vec::new();
    let mut wire = Vec::new();
    let headers = [("Authorization", "a")];
    let start = uri("https://example.org/a");
    let policy = RedirectPolicy::new(2).allow_cross_origin_content();
    let mut redirect = Redirect::new(policy, "POST", start, &headers, b"hi");
    let response = follow(&mut redirect, yes, |target, spec| {
        let (sent, response) = canned(spec, answers[seen.len()]);
        seen.push(target.to_string());
        wire.push(String::from_utf8(sent).unwrap());
        Ok::<_, ()>(response)
    })
    .unwrap();
    assert_eq!((response.status, &response.body[..]), (200, &b"ok"[..]));
    assert_eq!(redirect.followed(), 2);
    assert_eq!(
        seen,
        [
            "https://example.org/a",
            "https://other.example/b",
            "https://other.example/c"
        ]
    );
    assert_eq!(
        wire,
        [
            "POST /a HTTP/1.1\r\nHost: example.org\r\nAuthorization: a\r\nContent-Length: 2\r\n\r\nhi",
            "POST /b HTTP/1.1\r\nHost: other.example\r\nContent-Length: 2\r\n\r\nhi",
            "GET /c HTTP/1.1\r\nHost: other.example\r\n\r\n",
        ]
    );
}

#[test]
fn follow_returns_the_callers_error_and_the_response_it_would_not_follow() {
    let mut redirect = start("GET", "http://h/a");
    match follow(&mut redirect, yes, |_, _| Err("down")) {
        Err(FollowError::Exchange("down")) => {}
        other => panic!("{other:?}"),
    }
    let answer = "HTTP/1.1 302 F\r\nLocation: /b\r\nContent-Length: 1\r\n\r\nx";
    let mut calls = 0;
    let result = follow(
        &mut redirect,
        |_| false,
        |_, spec| {
            calls += 1;
            Ok::<_, ()>(canned(spec, answer).1)
        },
    );
    match result {
        Err(FollowError::Redirect { error, response }) => {
            assert_eq!(error, RedirectError::Refused);
            assert_eq!((response.status, &response.body[..]), (302, &b"x"[..]));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(calls, 1);
}

#[test]
fn key_fields_referer_and_origin_go_no_further_than_their_origin() {
    let fields = [
        "X-API-Key",
        "Api-Key",
        "x-auth-token",
        "X-CSRF-TOKEN",
        "X-Amz-Security-Token",
        "Referer",
        "ORIGIN",
    ];
    let headers: Vec<(&str, &str)> = fields.iter().map(|name| (*name, "v")).collect();
    for (to, same) in [("/b", true), ("//other/b", false), ("https://h/b", false)] {
        let policy = RedirectPolicy::new(1);
        let mut redirect = Redirect::new(policy, "GET", uri("http://h/a"), &headers, b"");
        redirect.on_response(307, &location(to), yes).unwrap();
        for name in fields {
            assert_eq!(names(&redirect.spec()).contains(&name), same, "{to} {name}");
        }
    }
}

#[test]
fn content_does_not_cross_an_origin_unasked() {
    for (method, status) in [("POST", 307), ("POST", 308), ("PUT", 301), ("PUT", 302)] {
        let policy = RedirectPolicy::new(5);
        let mut redirect = Redirect::new(policy, method, uri("http://h/a"), &[], b"hi");
        let result = redirect.on_response(status, &location("http://o/b"), yes);
        assert_eq!(
            result,
            Err(RedirectError::CrossOriginContent),
            "{method} {status}"
        );
        assert_eq!(redirect.spec().body, b"hi", "nothing changed");

        // The same origin needs no leave.
        redirect.on_response(status, &location("/b"), yes).unwrap();

        let policy = RedirectPolicy::new(1).allow_cross_origin_content();
        let mut allowed = Redirect::new(policy, method, uri("http://h/a"), &[], b"hi");
        allowed
            .on_response(status, &location("http://o/b"), yes)
            .unwrap();
        assert_eq!(allowed.spec().body, b"hi");
    }
}
