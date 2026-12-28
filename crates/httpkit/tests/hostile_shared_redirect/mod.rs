//! What must hold of `uri` and `redirect` for any input. `tests/hostile_redirect.rs` runs these over
//! a seeded corpus and the `uri` and `redirect` targets of `fuzz/` over what libFuzzer makes, so
//! there is one copy of each claim.
#![allow(dead_code)] // each user takes its half

use httpkit::client::RequestSpec;
use httpkit::redirect::{Redirect, RedirectPolicy, Step};
use httpkit::request::parse_authority;
use httpkit::uri::{HttpUri, Scheme, resolve};

/// A URI that was accepted is one the client sends, reads back as itself, and names in `Host` the
/// same place the caller connects to.
fn accepted(uri: &HttpUri) {
    let spec = RequestSpec {
        method: "GET",
        target: uri.request_target(),
        host: uri.host_header(),
        headers: &[],
        body: b"",
    };
    assert_eq!(spec.validate(), Ok(()), "{uri:?}");
    let written = uri.to_string();
    assert_eq!(HttpUri::parse(&written).as_ref(), Ok(uri), "{uri:?}");
    assert!(written.bytes().all(|b| b.is_ascii_graphic()), "{uri:?}");
    assert!(!uri.request_target().contains('#'), "{uri:?}");
    assert_eq!(uri.host(), uri.host().to_ascii_lowercase(), "{uri:?}");
    assert!(uri.path().starts_with('/'), "{uri:?}");
    assert!(
        uri.path().split('/').all(|s| s != "." && s != ".."),
        "{uri:?}"
    );
    // The server parser's reading of the `Host` value agrees with `host` and `port`.
    let read = parse_authority(uri.host_header()).expect("a Host value");
    let port = read.port.unwrap_or_else(|| uri.scheme().default_port());
    assert_eq!(port, uri.port(), "{uri:?}");
    assert!(uri.host_header().starts_with(uri.host()), "{uri:?}");
    assert!(!uri.host().contains(['@', '/', '?', '#', '%']), "{uri:?}");
}

/// Parsing and resolution. The first line of `data` is a base, the rest a reference.
pub fn uri(data: &[u8]) {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    let (base, reference) = text
        .split_once('\n')
        .unwrap_or(("http://a/b/c/d;p?q", text));
    let _ = resolve(base, reference);
    if let Ok(uri) = HttpUri::parse(reference) {
        accepted(&uri);
        // No userinfo was quietly dropped (RFC 9110 section 4.2.4).
        let authority = reference.split_once("//").map_or("", |(_, rest)| rest);
        let end = authority.find(['/', '?', '#']).unwrap_or(authority.len());
        assert!(!authority[..end].contains('@'), "{reference:?}");
    }
    let Ok(base) = HttpUri::parse(base) else {
        return;
    };
    accepted(&base);
    let joined = base.join(reference).ok();
    if let Some(uri) = &joined {
        accepted(uri);
    }
    // `join` and `resolve` are the same resolution.
    let resolved = resolve(&base.to_string(), reference);
    let again = resolved.ok().and_then(|t| HttpUri::parse(&t).ok());
    assert_eq!(again, joined, "{base} {reference:?}");
}

const STARTS: [&str; 4] = [
    "https://a.example/d/e",
    "http://a.example/d/e",
    "https://a.example:8443/",
    "http://[::1]:8080/x?y#z",
];
const METHODS: [&str; 5] = ["GET", "HEAD", "POST", "PUT", "OPTIONS"];
const STATUSES: [u16; 8] = [301, 302, 303, 307, 308, 300, 200, 304];
const SECRETS: [&str; 7] = [
    "authorization",
    "cookie",
    "proxy-authorization",
    "x-key",
    "x-api-key",
    "referer",
    "origin",
];
const HEADERS: &[(&str, &str)] = &[
    // Refused by the client on the first request, and gone from every later one.
    ("hOst", "old.example"),
    ("Authorization", "a"),
    ("COOKIE", "c"),
    ("Proxy-authorization", "p"),
    ("X-Key", "k"),
    ("Accept", "*/*"),
    ("Content-Type", "text/plain"),
    ("Transfer-Encoding", "chunked"),
    ("TE", "trailers"),
    ("Upgrade", "u"),
    ("Keep-Alive", "1"),
];

/// A chain of redirects. The first three octets choose the request and the policy; then each line
/// is a response: an octet choosing the status, and the `Location`, a tab splitting it into two
/// field lines.
pub fn redirect(data: &[u8]) {
    let [start, method, policy, rest @ ..] = data else {
        return;
    };
    let pick = |n: u8, len: usize| usize::from(n) % len;
    let start = HttpUri::parse(STARTS[pick(*start, STARTS.len())]).expect("a start");
    let method = METHODS[pick(*method, METHODS.len())];
    let downgrade = policy & 1 != 0;
    let answer = policy & 2 == 0;
    let max = usize::from(policy >> 2) % 6;
    let mut rules = RedirectPolicy::new(max)
        .max_uri_length(200)
        .sensitive_header("x-KEY");
    if downgrade {
        rules = rules.allow_https_to_http();
    }
    let carries = policy & 0x80 != 0;
    if carries {
        rules = rules.allow_cross_origin_content();
    }
    let mut redirect = Redirect::new(rules, method, start, HEADERS, b"body");

    for line in rest.split(|&b| b == b'\n') {
        let Some((&status, location)) = line.split_first() else {
            continue;
        };
        let status = STATUSES[pick(status, STATUSES.len())];
        let text: String = location.iter().map(|&b| char::from(b)).collect();
        let fields: Vec<(String, String)> = text
            .split('\t')
            .map(|v| ("location".to_owned(), v.to_owned()))
            .collect();
        step(
            &mut redirect,
            status,
            &fields,
            answer,
            downgrade,
            carries,
            max,
        );
    }
}

fn owned(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |&(n, v): &(&str, &str)| (n.to_owned(), v.to_owned());
    headers.iter().map(own).collect()
}

fn step(
    redirect: &mut Redirect<'_>,
    status: u16,
    fields: &[(String, String)],
    answer: bool,
    downgrade: bool,
    carries: bool,
    max: usize,
) {
    let from = redirect.uri().clone();
    let followed = redirect.followed();
    let before = redirect.spec();
    let (method, headers, body) = (
        before.method.to_owned(),
        owned(before.headers),
        before.body.to_vec(),
    );
    let mut shown = None;
    let result = redirect.on_response(status, fields, |hop| {
        shown = Some((hop.uri().clone(), hop.cross_origin(), hop.has_content()));
        answer
    });
    let after = redirect.spec();
    if result != Ok(Step::Follow) {
        assert_eq!(redirect.uri(), &from);
        assert_eq!(redirect.followed(), followed);
        assert_eq!((after.method, after.body), (method.as_str(), &body[..]));
        assert_eq!(owned(after.headers), headers);
        return;
    }
    let to = redirect.uri();
    let (target, cross, has_content) = shown.expect("the caller was asked");
    assert!(answer);
    assert_eq!(&target, to);
    assert_eq!(has_content, !after.body.is_empty());
    assert_eq!(redirect.followed(), followed + 1);
    assert!(redirect.followed() <= max);
    accepted(to);
    assert!(
        downgrade || !(from.scheme() == Scheme::Https && to.scheme() == Scheme::Http),
        "{from} {to}"
    );
    let origin = |u: &HttpUri| (u.scheme(), u.host().to_owned(), u.port());
    assert_eq!(cross, origin(&from) != origin(to), "{from} {to}");
    // Nothing comes back, and nothing secret crosses an origin.
    assert!(owned(after.headers).iter().all(|h| headers.contains(h)));
    let named = |name: &str| {
        after
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    for name in SECRETS {
        let held = headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        assert_eq!(named(name), held && !cross, "{name} {from} {to}");
    }
    assert!(carries || !cross || after.body.is_empty(), "{from} {to}");
    assert!(after.method == method || after.method == "GET");
    assert!(after.body == body || after.body.is_empty());
    if matches!(status, 307 | 308) {
        assert_eq!((after.method, after.body), (method.as_str(), &body[..]));
    }
    // What is left can be sent, and says where it is going.
    assert_eq!(after.validate(), Ok(()));
    assert_eq!(after.host, to.host_header());
    assert_eq!(after.target, to.request_target());
}
