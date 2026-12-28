//! Tests for behaviour that mutation testing found unpinned in the client side: redirects, URIs and
//! redaction. No socket is opened.
#![allow(missing_docs)]

use std::error::Error as _;

use httpkit::client::{ClientError, ExchangeError, RequestSpec, Response, StreamError};
use httpkit::redirect::{FollowError, Redirect, RedirectError, RedirectPolicy, Step, follow};
use httpkit::uri::{HttpUri, UriError, resolve};
use httpkit::{DateError, format_http_date};

fn location(value: &str) -> Vec<(String, String)> {
    vec![("location".to_owned(), value.to_owned())]
}

fn redirect_from(policy: RedirectPolicy) -> Redirect<'static> {
    let start = HttpUri::parse("http://h/a").unwrap();
    Redirect::new(policy, "GET", start, &[], b"")
}

/// The URI limit is on the `Location` value and on what it resolves to, each by itself: a value of
/// exactly the limit is accepted.
#[test]
fn a_location_of_exactly_the_uri_limit_is_followed() {
    let value = "http://h/bcdefgh";
    let policy = RedirectPolicy::new(5).max_uri_length(value.len());
    let mut redirect = redirect_from(policy);
    let step = redirect.on_response(302, &location(value), |_| true);
    assert_eq!(step, Ok(Step::Follow));
    assert_eq!(redirect.uri().to_string(), value);

    let policy = RedirectPolicy::new(5).max_uri_length(value.len() - 1);
    let step = redirect_from(policy).on_response(302, &location(value), |_| true);
    assert_eq!(step, Err(RedirectError::Location(UriError::TooLong)));
}

/// A `:` after the first `/` of a relative reference does not end a scheme (RFC 3986 section 4.2).
#[test]
fn a_colon_in_a_later_segment_is_part_of_a_relative_path() {
    assert_eq!(
        resolve("http://h/a/b", "c/d:e").as_deref(),
        Ok("http://h/a/c/d:e")
    );
    let mut redirect = redirect_from(RedirectPolicy::new(5));
    let step = redirect.on_response(302, &location("c/d:e"), |_| true);
    assert_eq!(step, Ok(Step::Follow));
    assert_eq!(redirect.uri().to_string(), "http://h/c/d:e");
}

/// A path that is only `.` or `..` is removed whole (RFC 3986 section 5.2.4, step D). Only a
/// reference with a scheme of its own reaches the step with such a path.
#[test]
fn a_path_of_only_dots_is_emptied() {
    for reference in ["g:.", "g:..", "g:./..", "g:../."] {
        assert_eq!(
            resolve("http://h/a", reference).as_deref(),
            Ok("g:"),
            "{reference}"
        );
    }
}

/// The texts say what went wrong and repeat nothing of the URI, which may carry secrets.
#[test]
fn errors_have_texts_and_sources() {
    let uri_errors = [
        (UriError::Syntax, "not a URI reference"),
        (UriError::NotAbsolute, "not an absolute URI"),
        (UriError::UnsupportedScheme, "scheme is not http or https"),
        (UriError::Userinfo, "userinfo in an http URI"),
        (UriError::Host, "missing or unsupported host"),
        (UriError::Port, "port out of range"),
        (UriError::TooLong, "URI is too long"),
    ];
    for (error, text) in uri_errors {
        assert_eq!(error.to_string(), text);
    }
    let redirect_errors = [
        (RedirectError::TooManyRedirects, "too many redirects"),
        (
            RedirectError::MultipleLocation,
            "more than one Location field",
        ),
        (
            RedirectError::Location(UriError::Port),
            "unusable Location: port out of range",
        ),
        (
            RedirectError::Downgrade,
            "redirect from https to http refused",
        ),
        (RedirectError::Refused, "redirect refused by the caller"),
    ];
    for (error, text) in redirect_errors {
        assert_eq!(error.to_string(), text);
    }
}

#[test]
fn a_failed_follow_shows_and_chains_its_cause() {
    let refused = follow(
        &mut redirect_from(RedirectPolicy::new(5)),
        |_| false,
        |_, _| {
            Ok::<_, std::io::Error>(Response {
                version: httpkit::Version::Http11,
                status: 302,
                headers: location("/b"),
                body: Vec::new(),
            })
        },
    )
    .unwrap_err();
    assert_eq!(refused.to_string(), "redirect refused by the caller");
    let source = refused
        .source()
        .and_then(|e| e.downcast_ref::<RedirectError>());
    assert_eq!(source, Some(&RedirectError::Refused));

    let failed = follow(
        &mut redirect_from(RedirectPolicy::new(5)),
        |_| true,
        |_, _| Err(std::io::Error::other("cable")),
    )
    .unwrap_err();
    assert!(matches!(failed, FollowError::Exchange(_)));
    assert_eq!(failed.to_string(), "cable");
    assert_eq!(
        failed.source().map(ToString::to_string).as_deref(),
        Some("cable")
    );
}

#[test]
fn stream_and_date_errors_have_texts_and_sources() {
    let exchange = StreamError::Exchange(ExchangeError::Client(ClientError::Truncated));
    assert_eq!(exchange.to_string(), "response ended early");
    assert_eq!(
        exchange.source().map(ToString::to_string).as_deref(),
        Some("response ended early")
    );
    let sink = StreamError::Sink(std::io::Error::other("disk"));
    assert_eq!(sink.to_string(), "sink: disk");
    assert_eq!(
        sink.source().map(ToString::to_string).as_deref(),
        Some("disk")
    );

    assert_eq!(
        format_http_date(u64::MAX).map_err(|e| e.to_string()),
        Err("instant outside 1970-01-01 to 9999-12-31".to_owned())
    );
    assert_eq!(DateError::Malformed.to_string(), "not an IMF-fixdate");
}

/// The `Debug` of a URI and of a redirect says that something was left out.
#[test]
fn what_is_left_out_is_marked() {
    let uri = HttpUri::parse("https://h/p?token=s3cret#frag").unwrap();
    let shown = format!("{uri:?}");
    assert!(shown.contains("fragment: Some(<redacted>)"), "{shown}");
    assert!(
        !shown.contains("s3cret") && !shown.contains("frag\""),
        "{shown}"
    );

    let headers = [("Authorization", "Bearer s3cret"), ("X-Key", "k3y")];
    let policy = RedirectPolicy::new(5).sensitive_header("x-key");
    let redirect = Redirect::new(policy, "PUT", uri, &headers, b"content");
    let shown = format!("{redirect:?}");
    assert!(shown.starts_with("Redirect {"), "{shown}");
    assert!(shown.contains(r#"method: "PUT""#), "{shown}");
    assert!(
        shown.contains(r#"("Authorization", <redacted>)"#),
        "{shown}"
    );
    assert!(shown.contains(r#"("X-Key", <redacted>)"#), "{shown}");
    assert!(shown.contains("body: <7 bytes>"), "{shown}");
    assert!(
        !shown.contains("s3cret") && !shown.contains("k3y\""),
        "{shown}"
    );
}

/// `Proxy-Connection` belongs to the connection and `Repr-Digest` to the content: neither is
/// carried over to a request without them (RFC 9110 section 15.4 paragraph 6).
#[test]
fn connection_and_content_fields_do_not_survive_a_redirect_to_get() {
    let headers = [
        ("Proxy-Connection", "keep-alive"),
        ("Repr-Digest", "sha-256=:AA==:"),
        ("Accept", "*/*"),
    ];
    let start = HttpUri::parse("http://h/a").unwrap();
    let mut redirect = Redirect::new(RedirectPolicy::new(5), "POST", start, &headers, b"x");
    let step = redirect.on_response(303, &location("/b"), |_| true);
    assert_eq!(step, Ok(Step::Follow));
    assert_eq!(redirect.spec().headers, [("Accept", "*/*")]);
}

/// The key fields that are redacted without being named by the caller.
#[test]
fn key_fields_are_redacted() {
    for name in ["API-Key", "X-CSRF-Token", "X-Amz-Security-Token"] {
        let headers = [(name, "s3cret")];
        let spec = RequestSpec {
            method: "GET",
            target: "/",
            host: "h",
            headers: &headers,
            body: b"",
        };
        let shown = format!("{spec:?}");
        assert!(!shown.contains("s3cret"), "{name}: {shown}");
        assert!(shown.contains("<redacted>"), "{name}: {shown}");
    }
}

/// An unencoded `@` in a password does not let its tail into a log: everything up to the last `@`
/// of the authority is userinfo as far as redaction is concerned.
#[test]
fn userinfo_with_an_at_sign_in_it_is_redacted_whole() {
    let response = Response {
        version: httpkit::Version::Http11,
        status: 302,
        headers: location("http://user:pa@ss3cret@h/x"),
        body: Vec::new(),
    };
    let shown = format!("{response:?}");
    assert!(shown.contains("http://<redacted>@h/x"), "{shown}");
    assert!(!shown.contains("ss3cret"), "{shown}");

    let spec = RequestSpec {
        method: "GET",
        target: "/",
        host: "user:pa@ss3cret@h",
        headers: &[],
        body: b"",
    };
    let shown = format!("{spec:?}");
    assert!(shown.contains(r#"host: "<redacted>@h""#), "{shown}");
    assert!(!shown.contains("ss3cret"), "{shown}");
}
