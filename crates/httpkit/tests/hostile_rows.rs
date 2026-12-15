//! Hostile input, part five: the shapes listed by the `smug.*`, `hdr.reqline` and `msg.*` rows
//! that `docs/evidence.md` held back, each with a hidden second request behind it.
//!
//! A refused request is answered exactly once, with `Connection: close`, and the hidden request is
//! never answered. Every RFC citation below was read through the `rfc_read` tool; section and
//! paragraph numbers are those of RFC 9112 unless another document is named.
#![allow(clippy::too_many_lines)] // test code
mod hostile_common;

use ParseError::{
    BadByte, BadHost, BadMethod, BadRequestLine, BadTarget, BadVersion, BareCrOrLf,
    MethodNotAllowed, MethodNotImplemented, ObsFold, RequestLineTooLong, VersionNotSupported,
};
use hostile_common::{run_cuts, run_one_shot, small_files, statuses};
use httpkit::{Config, Host, Limits, Method, ParseError, Session, Version, parse_head};

const HIDDEN: &str = "GET /x HTTP/1.1\r\nHost: h\r\n\r\n";

/// Runs `head` followed by the hidden request, whole and one byte at a time, and requires the same
/// bytes out both ways: exactly one response with `status`, `Connection: close`, and a close.
/// Also requires `parse_head` on the bare head to give `want` (when `want` is not `None`).
fn refused(name: &str, head: &str, want: ParseError) {
    let status = want.status();
    let input = format!("{head}{HIDDEN}");
    let whole = run_one_shot(input.as_bytes());
    assert_eq!(statuses(&whole.out), [status], "{name}");
    assert!(whole.closed, "{name}: must close");
    let text = String::from_utf8_lossy(&whole.out);
    assert!(text.contains("\r\nConnection: close\r\n"), "{name}");
    assert!(!text.contains("\r\nLocation:"), "{name}: never redirects");
    let cuts: Vec<usize> = (1..input.len()).collect();
    let drip = run_cuts(small_files(), Config::default(), input.as_bytes(), &cuts, 7);
    assert_eq!(drip.out, whole.out, "{name}: byte-at-a-time differs");
    assert_eq!(
        parse_head(head.as_bytes(), &Limits::default()).unwrap_err(),
        want,
        "{name}: parser variant"
    );
}

fn served(name: &str, head: &str) {
    let input = format!("{head}{HIDDEN}");
    let r = run_one_shot(input.as_bytes());
    assert_eq!(statuses(&r.out), [200, 200], "{name}");
    assert!(!r.closed, "{name}");
}

// ---------------------------------------------------------------------------------------------
// smug.cr-only
// ---------------------------------------------------------------------------------------------

/// `smug.cr-only`. RFC 9112 section 2.2 paragraph 4: "A recipient of such a bare CR MUST consider
/// that element to be invalid or replace each bare CR with SP". This crate takes the first option.
/// Each case would be a different, valid request if the CR were replaced by SP or dropped, so a
/// 400 proves neither repair happens.
#[test]
fn bare_cr_in_the_request_line_a_name_or_a_value_is_refused_not_repaired() {
    let cases: &[(&str, &str)] = &[
        (
            "CR replaces SP before version",
            "GET /x\rHTTP/1.1\r\nHost: h\r\n\r\n",
        ),
        (
            "CR replaces SP after method",
            "GET\r/x HTTP/1.1\r\nHost: h\r\n\r\n",
        ),
        (
            "CR before the method",
            "\rGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
        ),
        (
            "CR doubled at the line end",
            "GET /x HTTP/1.1\r\r\nHost: h\r\n\r\n",
        ),
        (
            "CR is the whole line ending",
            "GET /x HTTP/1.1\rHost: h\r\n\r\n",
        ),
        (
            "CR inside a field name",
            "GET /x HTTP/1.1\r\nHo\rst: h\r\n\r\n",
        ),
        (
            "CR inside a field value",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: a\rb\r\n\r\n",
        ),
        (
            "CR doubled after a value",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: a\r\r\n\r\n",
        ),
        (
            "CR hides a Content-Length from a CR-as-SP parser",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: a\rContent-Length: 5\r\n\r\n",
        ),
        (
            "CR hides a Transfer-Encoding",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: a\rTransfer-Encoding: chunked\r\n\r\n",
        ),
        ("CR in Host", "GET /x HTTP/1.1\r\nHost: h\r\r\n\r\n"),
    ];
    for (name, head) in cases {
        refused(name, head, BareCrOrLf);
    }
    // The same request with a proper CRLF is served: the CR is the only difference.
    served("control", "GET /x HTTP/1.1\r\nHost: h\r\nX: a\r\n\r\n");
}

// ---------------------------------------------------------------------------------------------
// smug.line-start-ws
// ---------------------------------------------------------------------------------------------

/// `smug.line-start-ws`. RFC 9112 section 2.2 paragraph 8: a recipient of whitespace between the
/// start-line and the first header field MUST "either reject the message as invalid or consume
/// each whitespace-preceded line"; this crate rejects. Consuming would hide a `Content-Length`
/// from this parser while a vulnerable downstream one still reads it, so each case that carries one
/// must be 400 and not 200.
#[test]
fn whitespace_preceded_lines_after_the_start_line_are_rejected_not_skipped() {
    let ws_cases: &[(&str, &str)] = &[
        (
            "SP line then real Host",
            "GET /x HTTP/1.1\r\n Content-Length: 5\r\nHost: h\r\n\r\n",
        ),
        (
            "HTAB line then real Host",
            "GET /x HTTP/1.1\r\n\tContent-Length: 5\r\nHost: h\r\n\r\n",
        ),
        (
            "whitespace-only line then Host",
            "GET /x HTTP/1.1\r\n \r\nHost: h\r\n\r\n",
        ),
        (
            "HTAB-only line then Host",
            "GET /x HTTP/1.1\r\n\t\r\nHost: h\r\n\r\n",
        ),
        (
            "two whitespace-preceded lines",
            "GET /x HTTP/1.1\r\n a: b\r\n\tc: d\r\nHost: h\r\n\r\n",
        ),
        (
            "whitespace line after a valid field",
            "GET /x HTTP/1.1\r\nHost: h\r\n Content-Length: 5\r\n\r\n",
        ),
        (
            "whitespace line just before the empty line",
            "GET /x HTTP/1.1\r\nHost: h\r\n \r\n\r\n",
        ),
        (
            "HTTP/1.0 with a whitespace line",
            "GET /x HTTP/1.0\r\n Content-Length: 5\r\n\r\n",
        ),
    ];
    for (name, head) in ws_cases {
        refused(name, head, ObsFold);
    }
    // VT and FF are not SP/HTAB: they are control octets and refused as such (section 2.2 para 2
    // requires an ASCII superset; the byte filter rejects C0 other than HTAB).
    for (name, head) in [
        (
            "VT-led line",
            "GET /x HTTP/1.1\r\n\u{b}Content-Length: 5\r\nHost: h\r\n\r\n",
        ),
        (
            "FF-led line",
            "GET /x HTTP/1.1\r\n\u{c}Content-Length: 5\r\nHost: h\r\n\r\n",
        ),
    ] {
        refused(name, head, BadByte);
    }
}

// ---------------------------------------------------------------------------------------------
// smug.reqline-ws and msg.reqline
// ---------------------------------------------------------------------------------------------

/// `smug.reqline-ws`, `msg.reqline`. RFC 9112 section 3 paragraph 1 and 2 give the grammar
/// `method SP request-target SP HTTP-version`; paragraph 3 only permits ("MAY") lenient whitespace
/// parsing and warns of smuggling. This crate takes the strict reading: each shape is 400.
#[test]
fn request_lines_with_other_whitespace_or_the_wrong_part_count_are_400() {
    let rl = |line: &str| format!("{line}\r\nHost: h\r\n\r\n");
    let bad_line: &[(&str, &str)] = &[
        ("double SP after method", "GET  /x HTTP/1.1"),
        ("double SP after target", "GET /x  HTTP/1.1"),
        ("triple SP", "GET   /x   HTTP/1.1"),
        ("leading SP", " GET /x HTTP/1.1"),
        ("trailing SP", "GET /x HTTP/1.1 "),
        ("trailing SP SP", "GET /x HTTP/1.1  "),
        ("tabs as separators", "GET\t/x\tHTTP/1.1"),
        ("tab after method only", "GET\t/x HTTP/1.1"),
        ("tab before version only", "GET /x\tHTTP/1.1"),
        ("trailing SP and tab", "GET /x HTTP/1.1 \t"),
        ("only spaces", "   "),
        ("one part", "GET"),
        ("two parts", "GET /x"),
        ("two parts with trailing SP", "GET /x "),
        ("four parts", "GET /x HTTP/1.1 extra"),
        ("five parts", "GET /x y z HTTP/1.1"),
    ];
    for (name, line) in bad_line {
        refused(name, &rl(line), BadRequestLine);
    }
    // A trailing tab or a VT or FF after the version fails the version or the byte filter, never
    // the separator rule; each is still 400.
    refused("trailing tab", &rl("GET /x HTTP/1.1\t"), BadVersion);
    refused("SP then tab", &rl("GET /x \tHTTP/1.1"), BadVersion);
    for (name, line) in [
        ("VT separators", "GET\u{b}/x\u{b}HTTP/1.1"),
        ("FF separators", "GET\u{c}/x\u{c}HTTP/1.1"),
        ("VT after version", "GET /x HTTP/1.1\u{b}"),
        ("FF after version", "GET /x HTTP/1.1\u{c}"),
        ("VT before method", "\u{b}GET /x HTTP/1.1"),
        ("FF between SP", "GET \u{c} /x HTTP/1.1"),
    ] {
        refused(name, &rl(line), BadByte);
    }
    refused("bare CR as separator", &rl("GET\r/x\rHTTP/1.1"), BareCrOrLf);
    served("exactly one SP is served", &rl("GET /x HTTP/1.1"));
}

// ---------------------------------------------------------------------------------------------
// smug.no-autocorrect
// ---------------------------------------------------------------------------------------------

/// `smug.no-autocorrect`. RFC 9112 section 3.2 paragraph 3: "No whitespace is allowed in the
/// request-target"; paragraph 4: a recipient of an invalid request-line SHOULD answer 400 or 301,
/// and "SHOULD NOT attempt to autocorrect and then process the request without a redirect". Every
/// case below has a repaired form that would be served 200 (or 404 for the encoded space), so a
/// bare 400 with no `Location` shows nothing was fixed and processed.
#[test]
fn an_invalid_target_is_never_fixed_up_and_served() {
    let rl = |line: &str| format!("{line}\r\nHost: h\r\n\r\n");
    let cases: &[(&str, &str, ParseError)] = &[
        (
            "space inside target, tail dropped would serve",
            "GET /boot/a.efi junk HTTP/1.1",
            BadRequestLine,
        ),
        (
            "space inside target, split name",
            "GET /boot/a .efi HTTP/1.1",
            BadRequestLine,
        ),
        ("space then query", "GET /x ?a=b HTTP/1.1", BadRequestLine),
        (
            "tab inside target",
            "GET /boot/a.efi\tjunk HTTP/1.1",
            BadTarget,
        ),
        ("SOH in target", "GET /boot/a.efi\u{1} HTTP/1.1", BadByte),
        ("DEL in target", "GET /boot/a.efi\u{7f} HTTP/1.1", BadByte),
        (
            "NUL in target",
            "GET /boot/a.efi\u{0}junk HTTP/1.1",
            BadByte,
        ),
        (
            "LF-free VT in target",
            "GET /boot/a.efi\u{b}junk HTTP/1.1",
            BadByte,
        ),
        (
            "non-ASCII in target",
            "GET /boot/caf\u{e9} HTTP/1.1",
            BadByte,
        ),
        ("truncated escape", "GET /boot/a.efi%2 HTTP/1.1", BadTarget),
        ("non-hex escape", "GET /boot/a.efi%zz HTTP/1.1", BadTarget),
        ("lone percent", "GET /boot/a.efi% HTTP/1.1", BadTarget),
        ("double quote", "GET /boot/a.efi\" HTTP/1.1", BadTarget),
        ("angle bracket", "GET /boot/a.efi<x> HTTP/1.1", BadTarget),
        ("backslash", "GET /boot\\a.efi HTTP/1.1", BadTarget),
        ("fragment", "GET /boot/a.efi#frag HTTP/1.1", BadTarget),
    ];
    for (name, line, want) in cases {
        refused(name, &rl(line), *want);
    }
}

// ---------------------------------------------------------------------------------------------
// smug.host-dup
// ---------------------------------------------------------------------------------------------

/// `smug.host-dup`. RFC 9112 section 3.2 paragraph 6: "A server MUST respond with a 400 (Bad
/// Request) status code to any HTTP/1.1 request message that lacks a Host header field and to any
/// request message that contains more than one Host header field line or a Host header field with
/// an invalid field value."
#[test]
fn repeated_missing_or_empty_host_is_400_whatever_the_case_of_the_name() {
    let r = |lines: &str| format!("GET /x HTTP/1.1\r\n{lines}\r\n");
    let cases: &[(&str, String)] = &[
        ("same value twice", r("Host: h\r\nHost: h\r\n")),
        ("different values", r("Host: h\r\nHost: g\r\n")),
        ("case differs: host", r("Host: h\r\nhost: h\r\n")),
        ("case differs: HOST", r("HOST: h\r\nHost: g\r\n")),
        ("case differs: hOsT", r("Host: h\r\nhOsT: g\r\n")),
        ("three lines", r("Host: h\r\nHost: h\r\nHost: h\r\n")),
        (
            "separated by another field",
            r("Host: h\r\nX: y\r\nHost: h\r\n"),
        ),
        ("empty then valid", r("Host:\r\nHost: h\r\n")),
        ("valid then empty", r("Host: h\r\nHost:\r\n")),
        ("empty twice", r("Host:\r\nhost:\r\n")),
        ("absent on 1.1", r("X: y\r\n")),
        ("empty on 1.1", r("Host:\r\n")),
        ("blank-only on 1.1", r("Host:  \t \r\n")),
    ];
    for (name, head) in cases {
        refused(name, head, BadHost);
    }
    // An empty Host on a request whose target has a non-empty authority: RFC 9112 section 3.2.2
    // paragraph 8 says the origin server ignores Host in absolute-form, but the row (and this
    // crate) refuse an invalid or empty Host first. Pinned as the row states it.
    for (name, head) in [
        (
            "empty Host with absolute-form",
            "GET http://h/x HTTP/1.1\r\nHost:\r\n\r\n",
        ),
        (
            "blank Host with absolute-form",
            "GET http://h/x HTTP/1.1\r\nHost:  \r\n\r\n",
        ),
        (
            "two Hosts with absolute-form",
            "GET http://h/x HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n",
        ),
    ] {
        refused(name, head, BadHost);
    }
    // HTTP/1.0 may omit Host but may not repeat it.
    refused(
        "two Hosts on 1.0",
        "GET /x HTTP/1.0\r\nHost: h\r\nHost: h\r\n\r\n",
        BadHost,
    );
    let r10 = run_one_shot(b"GET /x HTTP/1.0\r\n\r\n");
    assert_eq!(statuses(&r10.out), [200], "1.0 without Host is served");
    served("one Host is served", &r("Host: h\r\nX: y\r\n"));
}

// ---------------------------------------------------------------------------------------------
// smug.version-forms and msg.version
// ---------------------------------------------------------------------------------------------

/// `smug.version-forms`, `msg.version`. RFC 9112 section 2.3 paragraph 2: "HTTP-version is
/// case-sensitive"; paragraph 3: `HTTP-version = HTTP-name "/" DIGIT "." DIGIT`, `HTTP-name = %s"HTTP"`.
/// A string that is not that grammar is 400 (section 2.2 paragraph 9: a sequence that does not
/// match the grammar SHOULD get 400 and a close); a well-formed version this server does not
/// serve is 505 (RFC 9110 section 15.6.6 paragraph 1: the server "does not support, or refuses to
/// support, the major version"). The 505 answer for another *minor* of major 1 is this crate's
/// choice, pinned here as `msg.version` states it.
#[test]
fn every_version_form_that_is_not_one_zero_or_one_one_is_400_or_505() {
    let rl = |v: &str| format!("GET /x {v}\r\nHost: h\r\n\r\n");
    let malformed: &[(&str, ParseError)] = &[
        ("http/1.1", BadVersion),
        ("Http/1.1", BadVersion),
        ("HTtp/1.1", BadVersion),
        ("HTTP/1.10", BadVersion),
        ("HTTP/1.01", BadVersion),
        ("HTTP/01.1", BadVersion),
        ("HTTP/001.1", BadVersion),
        ("HTTP/1.", BadVersion),
        ("HTTP/.1", BadVersion),
        ("HTTP/1", BadVersion),
        ("HTTP/", BadVersion),
        ("HTTP", BadVersion),
        ("HTTP/1.1.1", BadVersion),
        ("HTTP/1..1", BadVersion),
        ("HTTP/1,1", BadVersion),
        ("HTTP/1-1", BadVersion),
        ("HTTP/a.b", BadVersion),
        ("HTTP/1.x", BadVersion),
        ("HTTP/x.1", BadVersion),
        ("HTTP/-1.1", BadVersion),
        ("HTTP/+1.1", BadVersion),
        ("HTTP/11", BadVersion),
        ("HTTP\\1.1", BadVersion),
        ("HTTP:1.1", BadVersion),
        ("HTTPS/1.1", BadVersion),
        ("1.1", BadVersion),
        ("HTTP/1.1\t", BadVersion),
        // SP inside or around the version makes the request line the wrong part count.
        ("HTTP/ 1.1", BadRequestLine),
        ("HTTP /1.1", BadRequestLine),
        ("HTTP/1.1 ", BadRequestLine),
        ("HTTP/1. 1", BadRequestLine),
        ("HTTP/1.1 HTTP/1.1", BadRequestLine),
        // Octets outside printable ASCII never reach the version check.
        ("HTTP/\u{661}.\u{661}", BadByte),
        ("HTTP/1.1\u{0}", BadByte),
        ("HTTP/\u{0}.1", BadByte),
        ("HTTP/1.1\u{b}", BadByte),
    ];
    for (v, want) in malformed {
        refused(&format!("version {v:?}"), &rl(v), *want);
    }
    let unsupported = ["0.9", "0.0", "0.1", "2.0", "2.1", "3.0", "9.9"];
    for v in unsupported {
        refused(
            &format!("version HTTP/{v}"),
            &rl(&format!("HTTP/{v}")),
            VersionNotSupported,
        );
    }
    // A missing version, and the HTTP/0.9 short request (no version, no fields).
    refused(
        "missing version",
        "GET /x\r\nHost: h\r\n\r\n",
        BadRequestLine,
    );
    refused(
        "missing version, trailing SP",
        "GET /x \r\nHost: h\r\n\r\n",
        BadRequestLine,
    );
    refused("HTTP/0.9 short request", "GET /x\r\n\r\n", BadRequestLine);
    refused(
        "HTTP/0.9 with a Host-less head",
        "GET\r\n\r\n",
        BadRequestLine,
    );
    // The two served forms, answered with an HTTP/1.1 status line (`statuses` requires it).
    served("HTTP/1.1", &rl("HTTP/1.1"));
    let r = run_one_shot(format!("GET /x HTTP/1.0\r\nHost: h\r\n\r\n{HIDDEN}").as_bytes());
    assert_eq!(statuses(&r.out), [200], "HTTP/1.0 is served, then closed");
    assert!(r.closed);
    assert!(
        String::from_utf8_lossy(&r.out).starts_with("HTTP/1.1 200 "),
        "no automatic downgrade of the response version"
    );
    // Reading and keeping the versions apart.
    let v10 = parse_head(b"GET /x HTTP/1.0\r\n\r\n", &Limits::default()).unwrap();
    assert_eq!(v10.version, Version::Http10);
    let v11 = parse_head(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n", &Limits::default()).unwrap();
    assert_eq!(v11.version, Version::Http11);
}

// ---------------------------------------------------------------------------------------------
// smug.method-forms and msg.method
// ---------------------------------------------------------------------------------------------

/// `smug.method-forms`, `msg.method`. RFC 9112 section 3.1 paragraphs 1 and 2: "The request method
/// is case-sensitive", `method = token`; section 3 paragraph 4: a method longer than any the
/// server implements SHOULD be 501. A non-token is not a method at all (400); a token this crate
/// has not implemented is 501; a known method it does not serve is 405 with `Allow`.
#[test]
fn method_forms_are_501_405_or_400_and_never_normalised() {
    let rl = |m: &str| format!("{m} /x HTTP/1.1\r\nHost: h\r\n\r\n");
    let not_implemented: &[&str] = &[
        "get",
        "Get",
        "gEt",
        "head",
        "Head",
        "FOO",
        "QUERY",
        "PROPFIND",
        "BREW",
        "GET1",
        "G.T",
        "G!T",
        "G~T",
        "G_T",
        "G-T",
        "G+T",
        "G*T",
        "G^T",
        "G|T",
        "G`T",
        "G'T",
        "G&T",
        "G%T",
        "G$T",
        "G#T",
        "GETGETGETGET",
    ];
    for m in not_implemented {
        refused(&format!("method {m}"), &rl(m), MethodNotImplemented);
    }
    let long = "A".repeat(100);
    refused("100-octet token", &rl(&long), MethodNotImplemented);
    refused(
        "8000-octet token, line under the limit",
        &rl(&"A".repeat(8000)),
        MethodNotImplemented,
    );
    // `OPTIONS` is answered by the session (`res.options`, `tests/options.rs`), though
    // `parse_head` still calls it a method it does not serve.
    assert_eq!(
        parse_head(rl("OPTIONS").as_bytes(), &Limits::default()),
        Err(MethodNotAllowed)
    );
    let known: &[&str] = &["POST", "PUT", "DELETE", "CONNECT", "TRACE", "PATCH"];
    for m in known {
        refused(&format!("method {m}"), &rl(m), MethodNotAllowed);
        let r = run_one_shot(rl(m).as_bytes());
        assert!(
            String::from_utf8_lossy(&r.out).contains("\r\nAllow: GET, HEAD, OPTIONS\r\n"),
            "{m}: 405 carries Allow"
        );
    }
    let not_a_token: &[(&str, ParseError)] = &[
        ("GET\t", BadMethod),
        ("G\tT", BadMethod),
        ("\tGET", BadMethod),
        ("GET,", BadMethod),
        ("GET;", BadMethod),
        ("G(T", BadMethod),
        ("G)T", BadMethod),
        ("G:T", BadMethod),
        ("G@T", BadMethod),
        ("G\"T", BadMethod),
        ("G/T", BadMethod),
        ("G<T", BadMethod),
        ("G=T", BadMethod),
        ("G?T", BadMethod),
        ("G[T", BadMethod),
        ("G\\T", BadMethod),
        ("G{T", BadMethod),
        ("[GET]", BadMethod),
        ("GET\u{0}", BadByte),
        ("G\u{0}T", BadByte),
        ("\u{0}GET", BadByte),
        ("G\u{e9}T", BadByte),
        ("\u{e9}", BadByte),
        ("G\u{7f}T", BadByte),
        ("GET\u{b}", BadByte),
        ("GET\u{c}", BadByte),
        ("G\u{1b}T", BadByte),
        ("G\rT", BareCrOrLf),
    ];
    for (m, want) in not_a_token {
        refused(&format!("method {m:?}"), &rl(m), *want);
    }
    // Empty method: the request line starts with SP.
    refused(
        "empty method",
        " /x HTTP/1.1\r\nHost: h\r\n\r\n",
        BadRequestLine,
    );
    refused(
        "SP inside the method",
        "G ET /x HTTP/1.1\r\nHost: h\r\n\r\n",
        BadRequestLine,
    );
    // The lowercase of a served method must not be answered as the served method, HEAD included:
    // a 501 to `head` carries a body, which a real HEAD answer would not.
    let r = run_one_shot(b"head /x HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&r.out), [501]);
    assert!(
        r.out.ends_with(b"501 Not Implemented\n"),
        "body present for `head`"
    );
    let r = run_one_shot(b"HEAD /nope HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&r.out), [404], "HEAD itself is served");
    // RFC 9112 section 3.1 / 6.3: an unknown or unserved method with a body is framed, then
    // refused: the declared body (here a complete request) is never parsed as the next request.
    let body_head = |m: &str| {
        format!(
            "{m} /x HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n",
            HIDDEN.len()
        )
    };
    refused(
        "FOO with a request as body",
        &body_head("FOO"),
        MethodNotImplemented,
    );
    refused(
        "post with a request as body",
        &body_head("post"),
        MethodNotImplemented,
    );
    refused(
        "POST with a request as body",
        &body_head("POST"),
        MethodNotAllowed,
    );
    refused(
        "FOO chunked",
        &format!(
            "FOO /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{HIDDEN}\r\n0\r\n\r\n",
            HIDDEN.len()
        ),
        MethodNotImplemented,
    );
}

// ---------------------------------------------------------------------------------------------
// msg.target.forms
// ---------------------------------------------------------------------------------------------

/// `msg.target.forms`. RFC 9112 section 3.2 paragraph 2 lists origin-, absolute-, authority- and
/// asterisk-form; section 3.2.2 paragraph 9: "A server MUST accept the absolute-form"; paragraph 8:
/// the origin server "MUST ignore the received Host header field (if any) and instead use the host
/// information of the request-target". Sections 3.2.3 and 3.2.4 say authority-form is only for
/// CONNECT and asterisk-form only for server-wide OPTIONS; CONNECT is not served here.
#[test]
fn the_four_target_forms_are_served_refused_or_405() {
    let l = Limits::default();
    let ok = |line: &str| parse_head(format!("{line}\r\nHost: other\r\n\r\n").as_bytes(), &l);
    // origin-form
    let r = ok("GET /a/b?q=1 HTTP/1.1").unwrap();
    assert_eq!((r.path.as_str(), r.query.as_deref()), ("/a/b", Some("q=1")));
    assert_eq!(r.method, Method::Get);
    // absolute-form: accepted, host from the target, Host ignored, scheme case-insensitive,
    // an empty path becomes "/".
    for line in [
        "GET http://h/a HTTP/1.1",
        "GET HTTP://h/a HTTP/1.1",
        "GET hTtP://h/a HTTP/1.1",
    ] {
        let r = ok(line).unwrap();
        assert_eq!(r.path, "/a", "{line}");
        assert_eq!(
            r.authority.as_ref().unwrap().host,
            Host::Name("h".into()),
            "{line}"
        );
    }
    assert_eq!(ok("GET http://h HTTP/1.1").unwrap().path, "/");
    let r = ok("GET http://h?q=1 HTTP/1.1").unwrap();
    assert_eq!((r.path.as_str(), r.query.as_deref()), ("/", Some("q=1")));
    // absolute-form is served over the wire too, and a hidden request behind it is answered.
    served(
        "absolute-form",
        "GET http://elsewhere/x HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    // Server-wide OPTIONS, in either form that names it (section 3.2.4), is answered here.
    served(
        "OPTIONS asterisk-form",
        "OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    served(
        "OPTIONS absolute-form",
        "OPTIONS http://h HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    // origin-form is the only form served for GET and HEAD; the rest of the table is refused with
    // the status the row names, never forwarded.
    let rl = |line: &str| format!("{line}\r\nHost: h\r\n\r\n");
    let refused_forms: &[(&str, &str, ParseError)] = &[
        ("asterisk-form on GET", "GET * HTTP/1.1", BadTarget),
        ("asterisk-form on HEAD", "HEAD * HTTP/1.1", BadTarget),
        ("authority-form on GET", "GET h:80 HTTP/1.1", BadTarget),
        ("authority-form on HEAD", "HEAD h:80 HTTP/1.1", BadTarget),
        (
            "CONNECT authority-form",
            "CONNECT h:80 HTTP/1.1",
            MethodNotAllowed,
        ),
        ("https absolute-form", "GET https://h/x HTTP/1.1", BadTarget),
        (
            "other scheme absolute-form",
            "GET ftp://h/x HTTP/1.1",
            BadTarget,
        ),
        ("scheme only", "GET http:// HTTP/1.1", BadTarget),
        ("empty authority", "GET http:///x HTTP/1.1", BadTarget),
        ("userinfo", "GET http://u@h/x HTTP/1.1", BadTarget),
        (
            "userinfo and password",
            "GET http://u:p@h/x HTTP/1.1",
            BadTarget,
        ),
        ("relative path", "GET x HTTP/1.1", BadTarget),
        ("empty target", "GET  HTTP/1.1", BadRequestLine),
        ("whitespace in target", "GET /a b HTTP/1.1", BadRequestLine),
    ];
    for (name, line, want) in refused_forms {
        refused(name, &rl(line), *want);
    }
    // Scheme-relative `//h/x` parses as an origin-form path with an empty first segment; the
    // sandbox, not the parser, refuses it (400), so it is never read as authority-form either.
    let r = run_one_shot(format!("{}{HIDDEN}", rl("GET //h/x HTTP/1.1")).as_bytes());
    assert_eq!(statuses(&r.out), [400]);
    assert!(r.closed);
}

// ---------------------------------------------------------------------------------------------
// smug.leftover
// ---------------------------------------------------------------------------------------------

fn feed_all(s: &mut Session<httpkit::MemoryFiles>, data: &[u8]) -> usize {
    let mut taken = 0;
    while taken < data.len() {
        let n = s.feed(&data[taken..]);
        taken += n;
        drain(s);
        if n == 0 {
            break;
        }
    }
    taken
}

fn drain(s: &mut Session<httpkit::MemoryFiles>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 16];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// `smug.leftover`. RFC 9112 section 9.3 paragraph 7: "the remaining data on a persistent
/// connection would be misinterpreted as the next request" unless the message has a self-defined
/// length; section 6.3 paragraph 8 (for a client) shows the same refusal to treat extra data as a
/// message. Bytes after a complete request in one `feed` are the next request, answered in order
/// after the first response, or discarded with the connection when the first was refused or the
/// connection is not persistent; bytes inside a declared body never reach the request parser.
#[test]
fn bytes_after_a_complete_request_are_the_next_request_or_nothing() {
    // Two requests in one feed: answered in order (404 then 200 tells them apart), and the second
    // is not parsed until the first response is out (a one-byte buffer sees them one at a time).
    let two = b"GET /nope HTTP/1.1\r\nHost: h\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n";
    let r = run_one_shot(two);
    assert_eq!(statuses(&r.out), [404, 200]);
    assert!(!r.closed);
    let cuts: Vec<usize> = (1..two.len()).collect();
    let r2 = run_cuts(small_files(), Config::default(), two, &cuts, 1);
    assert_eq!(
        r2.out, r.out,
        "split and one-byte output give the same stream"
    );
    let mut s = Session::new(small_files(), Config::default());
    assert_eq!(s.feed(two), two.len());
    let mut one = [0u8; 1];
    assert_eq!(s.poll_transmit(&mut one).unwrap(), 1);
    assert!(s.has_output(), "first response still pending");
    // The second request arrives in a later feed while the first response is still unread: it
    // waits, and the answers stay in request order (RFC 9112 section 9.3.2 paragraph 1).
    let mut s = Session::new(small_files(), Config::default());
    s.feed(b"GET /nope HTTP/1.1\r\nHost: h\r\n\r\n");
    s.feed(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&drain(&mut s)), [404, 200]);
    // A request that stops half way after a complete one: answered once, then waited for.
    let mut s = Session::new(small_files(), Config::default());
    s.feed(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\nGET /x HTTP/1.1\r\nHo");
    let out = drain(&mut s);
    assert_eq!(statuses(&out), [200]);
    assert!(!s.should_close() && !s.has_output());
    // Garbage after a complete request: the first is answered, the garbage is 400 and the
    // connection closes; what follows the garbage is never read.
    let r = run_one_shot(
        format!("GET /x HTTP/1.1\r\nHost: h\r\n\r\nGARBAGE\r\n\r\n{HIDDEN}").as_bytes(),
    );
    assert_eq!(statuses(&r.out), [200, 400]);
    assert!(r.closed);
    // A refused first request: the rest of the feed is discarded with the connection, and later
    // feeds are consumed and ignored.
    let mut s = Session::new(small_files(), Config::default());
    let input = format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n{HIDDEN}");
    assert_eq!(s.feed(input.as_bytes()), input.len());
    assert_eq!(statuses(&drain(&mut s)), [400]);
    assert!(s.should_close());
    assert_eq!(
        s.feed(HIDDEN.as_bytes()),
        HIDDEN.len(),
        "consumed and ignored"
    );
    assert!(!s.has_output());
    let huge = vec![b'x'; 1 << 20];
    assert_eq!(
        s.feed(&huge),
        huge.len(),
        "a refused connection buffers nothing more"
    );
    // Bytes inside a declared body never reach the request parser, whatever the length.
    for n in [
        1,
        5,
        HIDDEN.len() - 1,
        HIDDEN.len(),
        HIDDEN.len() + 1,
        1 << 30,
    ] {
        let head = format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {n}\r\n\r\n");
        refused(
            &format!("declared body of {n}"),
            &head,
            ParseError::BodyNotSupported,
        );
        let head = format!("HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: {n}\r\n\r\n");
        refused(
            &format!("HEAD, declared body of {n}"),
            &head,
            ParseError::BodyNotSupported,
        );
    }
    // A zero Content-Length declares no body: what follows is the next request.
    served(
        "Content-Length: 0",
        "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n",
    );
    // A connection that is not persistent ends after its response: the leftover is discarded.
    for head in [
        "GET /x HTTP/1.0\r\nHost: h\r\n\r\n",
        "GET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
        "GET /x HTTP/1.0\r\nConnection: keep-alive, close\r\n\r\n",
    ] {
        let r = run_one_shot(format!("{head}{HIDDEN}").as_bytes());
        assert_eq!(statuses(&r.out), [200], "{head:?}");
        assert!(r.closed, "{head:?}");
    }
    // The leftover rule is the same however the transport cut the bytes.
    let mut s = Session::new(small_files(), Config::default());
    assert_eq!(feed_all(&mut s, two), two.len());
}

// ---------------------------------------------------------------------------------------------
// hdr.reqline
// ---------------------------------------------------------------------------------------------

fn small_line_cfg(limit: usize) -> Config {
    Config {
        limits: Limits {
            max_request_line: limit,
            ..Limits::default()
        },
        ..Config::default()
    }
}

/// Feeds one byte at a time; returns bytes taken when the session first has output or closes.
fn drip_until_answer(cfg: Config, data: &[u8]) -> (usize, Vec<u8>, bool) {
    let mut s = Session::new(small_files(), cfg);
    let mut taken = 0;
    for b in data {
        taken += s.feed(&[*b]);
        if s.has_output() || s.should_close() {
            break;
        }
    }
    let out = drain(&mut s);
    (taken, out, s.should_close())
}

/// `hdr.reqline`. RFC 9112 section 3 paragraph 5: "It is RECOMMENDED that all HTTP senders and
/// recipients support, at a minimum, request-line lengths of 8000 octets"; paragraph 4: a server
/// that receives "a request-target longer than any URI it wishes to parse MUST respond with a 414"
/// (RFC 9110 section 15.5.15 paragraph 1: the target URI is longer than the server is willing to
/// interpret) and one that receives "a method longer than any that it implements SHOULD respond
/// with a 501". Today's behaviour, fixed by this change: a long target is 414, a method longer than
/// the request-line limit is 501, and nothing is ever truncated and served.
#[test]
fn a_long_target_is_414_and_a_long_method_is_501_never_a_truncation() {
    let l = Limits::default();
    assert!(l.max_request_line >= 8000, "paragraph 5 minimum");
    let rl = |n: usize| {
        let pad = n - "GET /x? HTTP/1.1".len();
        format!("GET /x?{} HTTP/1.1\r\nHost: h\r\n\r\n", "q".repeat(pad))
    };
    // Inclusive at the limit: 8192 is served (the query never picks a file), 8193 is 414. A
    // truncating server would serve /x for the long one.
    let r = run_one_shot(rl(l.max_request_line).as_bytes());
    assert_eq!(statuses(&r.out), [200]);
    let long = rl(l.max_request_line + 1);
    let r = run_one_shot(long.as_bytes());
    assert_eq!(statuses(&r.out), [414]);
    assert!(r.closed);
    assert!(String::from_utf8_lossy(&r.out).contains("\r\nConnection: close\r\n"));
    // The same answer cut at every offset around the limit.
    for cut in [1, 8, 4096, 8192, 8193, 8194, 9000] {
        let x = run_cuts(
            small_files(),
            Config::default(),
            long.as_bytes(),
            &[cut],
            4096,
        );
        assert_eq!(statuses(&x.out), [414], "cut {cut}");
    }
    // HEAD: the 414 carries no body (RFC 9110 section 9.3.2 paragraph 1).
    let head = format!("HEAD /x?{} HTTP/1.1\r\nHost: h\r\n\r\n", "q".repeat(9000));
    let r = run_one_shot(head.as_bytes());
    assert_eq!(statuses(&r.out), [414]);
    assert!(r.out.ends_with(b"\r\n\r\n"), "no body on a HEAD refusal");
    // A long version part is the line being too long, not a bad version.
    let r = run_one_shot(format!("GET /x HTTP/{}\r\nHost: h\r\n\r\n", "1".repeat(9000)).as_bytes());
    assert_eq!(statuses(&r.out), [414]);

    // A method longer than the request-line limit: 501, terminated or not, one read or many.
    let method = "A".repeat(l.max_request_line + 1);
    let line = format!("{method} /x HTTP/1.1\r\nHost: h\r\n\r\n{HIDDEN}");
    let r = run_one_shot(line.as_bytes());
    assert_eq!(statuses(&r.out), [501], "long method, one read");
    assert!(r.closed);
    let cuts: Vec<usize> = (1..line.len()).step_by(997).collect();
    let r = run_cuts(
        small_files(),
        Config::default(),
        line.as_bytes(),
        &cuts,
        4096,
    );
    assert_eq!(statuses(&r.out), [501], "long method, cut");
    let r = run_cuts(
        small_files(),
        Config::default(),
        method.as_bytes(),
        &[],
        4096,
    );
    assert_eq!(statuses(&r.out), [501], "long method, no terminator at all");
    // Unterminated and endless: refused at the limit plus one octet, as a 501, with a small cap.
    let cfg = small_line_cfg(64);
    let (taken, out, closed) = drip_until_answer(cfg, &[b'A'; 5000]);
    assert_eq!(taken, 65, "the 65th octet is the first over 64");
    assert_eq!(statuses(&out), [501]);
    assert!(closed);
    // The same limit with a long target, byte at a time: 414 at the same octet.
    let mut data = b"GET /".to_vec();
    data.extend([b'a'; 5000]);
    let (taken, out, closed) = drip_until_answer(cfg, &data);
    assert_eq!(taken, 65);
    assert_eq!(statuses(&out), [414]);
    assert!(closed);
    // The parser alone agrees with the session.
    let small = Limits {
        max_request_line: 64,
        ..Limits::default()
    };
    let m = format!("{} /x HTTP/1.1\r\nHost: h\r\n\r\n", "A".repeat(65));
    assert_eq!(
        parse_head(m.as_bytes(), &small).unwrap_err(),
        MethodNotImplemented
    );
    let t = format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(65));
    assert_eq!(
        parse_head(t.as_bytes(), &small).unwrap_err(),
        RequestLineTooLong
    );

    // Pinned residuals, stated so nobody mistakes them for RFC text. (1) A method of at most
    // `max_request_line` octets in a line that is over the limit is blamed on the line, 414: the
    // session cannot know from the first limit+1 octets whether the target is short. (2) A line
    // over the limit whose first limit+1 octets are not all `tchar` is 414 whatever it is.
    let line_414 = format!("{} /x HTTP/1.1\r\nHost: h\r\n\r\n", "A".repeat(64));
    assert_eq!(
        parse_head(line_414.as_bytes(), &small).unwrap_err(),
        RequestLineTooLong
    );
    let junk = format!("{}\r\nHost: h\r\n\r\n", "(".repeat(100));
    assert_eq!(
        parse_head(junk.as_bytes(), &small).unwrap_err(),
        RequestLineTooLong
    );
    let (taken, out, _) = drip_until_answer(cfg, &[b'\r'; 500]);
    assert_eq!((taken, statuses(&out)), (65, vec![414]));
}
