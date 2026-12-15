//! The token, field-name and field-value checks, through the public parse paths, against a copy
//! of the checks as they were before they moved into one module (`src/message.rs`). A few
//! thousand deterministic names and values go to the server's `parse_head`, to the client's
//! request validation and response parser, and to the chunked decoder; every result is compared
//! with what the old copy says it must be.
//!
//! The copy below is meant to stay as it was. If a byte class is changed on purpose, change it
//! here in the same commit and say why.
#![allow(missing_docs)]

mod hostile_common;

use hostile_common::Xorshift;
use httpkit::client::{ClientConnection, ClientError, ClientLimits, RequestSpec};
use httpkit::{ChunkedDecoder, ChunkedError, ChunkedLimits, Limits, ParseError, parse_head};

// ---- The old checks, as they stood in request.rs, client.rs and chunked.rs. ----

/// request.rs `is_tchar`.
fn old_request_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// request.rs `is_token`.
fn old_request_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().copied().all(old_request_tchar)
}

/// request.rs, the byte class of a whole head.
fn old_request_head_byte(b: u8) -> bool {
    b == b'\t' || b == b'\r' || b == b'\n' || (0x20..0x7f).contains(&b)
}

/// client.rs `is_token`.
fn old_client_token(s: &[u8]) -> bool {
    !s.is_empty()
        && s.iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// client.rs `is_text`.
fn old_client_text(b: u8) -> bool {
    b == b'\t' || (b >= b' ' && b != 0x7F)
}

/// chunked.rs `is_tchar`.
fn old_chunked_tchar(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`'
            | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z'
    )
}

// ---- Deterministic inputs. ----

/// Strings of octets: empty, each octet alone and at the front, middle and end of a token, runs at
/// the lengths where a limit might sit, and random ones from all 256 values and from the
/// token-heavy and text-heavy alphabets.
fn corpus(seed: u64, random: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = vec![Vec::new()];
    for b in 0..=255u8 {
        out.push(vec![b]);
        out.push(vec![b'a', b]);
        out.push(vec![b, b'a']);
        out.push(vec![b'a', b, b'z']);
        out.push(vec![b; 3]);
    }
    for len in [63, 64, 65, 255, 256, 257, 1000] {
        out.push(vec![b'x'; len]);
        out.push([vec![b'x'; len - 1], vec![0x80]].concat());
        out.push([vec![b'x'; len - 1], vec![0x7f]].concat());
    }
    let mut rng = Xorshift(seed);
    let token_heavy = b"abcXYZ019!#$%&'*+-.^_`|~ \t:;,=\"()/<>?@[]{}\\";
    for i in 0..random {
        let len = rng.below(40);
        let mut s = Vec::with_capacity(len);
        for _ in 0..len {
            s.push(match i % 3 {
                0 => u8::try_from(rng.below(256)).unwrap(),
                1 => token_heavy[rng.below(token_heavy.len())],
                _ => u8::try_from(0x20 + rng.below(0x60)).unwrap(),
            });
        }
        out.push(s);
    }
    out
}

fn has_any(s: &[u8], set: &[u8]) -> bool {
    s.iter().any(|b| set.contains(b))
}

// ---- The server: `parse_head`. ----

fn head_with(line: &[u8]) -> Vec<u8> {
    [
        &b"GET / HTTP/1.1\r\nHost: example.org\r\n"[..],
        line,
        b"\r\n\r\n",
    ]
    .concat()
}

/// Names the server gives a meaning to, which could fail for another reason than the byte class.
fn is_meaningful(name: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        &b"host"[..],
        b"content-length",
        b"transfer-encoding",
        b"te",
        b"connection",
        b"expect",
        b"content-type",
        b"upgrade",
        b"range",
        b"if-range",
        b"if-match",
        b"if-none-match",
        b"if-modified-since",
        b"if-unmodified-since",
    ]
    .contains(&lower.as_slice())
}

#[test]
fn server_field_lines_agree_with_the_old_checks() {
    let names = corpus(0x1234_5678_9ABC_DEF1, 1500);
    let values = corpus(0x0FED_CBA9_8765_4321, 1500);
    let mut checked = 0usize;
    let mut accepted = 0usize;
    for (i, name) in names.iter().enumerate() {
        if has_any(name, b"\r\n:") || is_meaningful(name) {
            continue;
        }
        let value = values.get(i % values.len()).unwrap();
        for value in [value.as_slice(), b"v"] {
            if has_any(value, b"\r\n") {
                continue;
            }
            let line = [name.as_slice(), b":", value].concat();
            let got = parse_head(&head_with(&line), &Limits::default());
            let bytes_ok = line.iter().copied().all(old_request_head_byte);
            let want = if !bytes_ok {
                Err(ParseError::BadByte)
            } else if name.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
                Err(ParseError::ObsFold)
            } else if !old_request_token(name) {
                Err(ParseError::BadFieldLine)
            } else {
                Ok(())
            };
            assert_eq!(got.as_ref().map(|_| ()).map_err(|e| *e), want, "{line:?}");
            if let Ok(request) = &got {
                accepted += 1;
                let key = String::from_utf8(name.to_ascii_lowercase()).unwrap();
                let trimmed: Vec<u8> = value
                    .iter()
                    .copied()
                    .skip_while(|b| *b == b' ' || *b == b'\t')
                    .collect();
                let end = trimmed
                    .iter()
                    .rposition(|b| *b != b' ' && *b != b'\t')
                    .map_or(0, |p| p + 1);
                assert_eq!(
                    request.header(&key).map(str::as_bytes),
                    Some(&trimmed[..end]),
                    "{line:?}"
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 2000 && accepted > 100, "{checked} {accepted}");
}

#[test]
fn server_bare_cr_and_lf_in_a_field_are_never_accepted() {
    for b in *b"\r\n" {
        for line in [
            vec![b'a', b, b'b', b':', b'v'],
            vec![b'a', b':', b'v', b, b'w'],
        ] {
            assert!(parse_head(&head_with(&line), &Limits::default()).is_err());
        }
    }
}

#[test]
fn server_methods_agree_with_the_old_token_check() {
    for method in corpus(0xA5A5_A5A5_1357_9BDF, 800) {
        if has_any(&method, b" \r\n") {
            continue;
        }
        let head = [
            method.as_slice(),
            b" / HTTP/1.1\r\nHost: example.org\r\n\r\n",
        ]
        .concat();
        let got = parse_head(&head, &Limits::default());
        let non_ascii_or_control = !method.iter().copied().all(old_request_head_byte);
        if method.is_empty() {
            assert_eq!(got.err(), Some(ParseError::BadRequestLine));
        } else if non_ascii_or_control {
            assert_eq!(got.err(), Some(ParseError::BadByte), "{method:?}");
        } else {
            assert_eq!(
                got.err() == Some(ParseError::BadMethod),
                !old_request_token(&method),
                "{method:?}"
            );
        }
    }
}

// ---- The client: request validation. ----

fn text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok()
}

#[test]
fn client_request_fields_agree_with_the_old_checks() {
    let names = corpus(0xC0FF_EE00_1111_2222, 1500);
    let values = corpus(0xDEAD_BEEF_3333_4444, 1500);
    let mut checked = 0usize;
    for (i, name) in names.iter().enumerate() {
        let value = values.get(i % values.len()).unwrap();
        let (Some(name), Some(value)) = (text(name), text(value)) else {
            continue;
        };
        if is_meaningful(name.as_bytes()) {
            continue;
        }
        let headers = [(name, value)];
        let spec = RequestSpec {
            method: "GET",
            target: "/",
            host: "example.org",
            headers: &headers,
            body: b"",
        };
        let want = if !old_client_token(name.as_bytes()) {
            Err(ClientError::InvalidHeaderName)
        } else if !value.bytes().all(|b| b.is_ascii() && old_client_text(b)) {
            Err(ClientError::InvalidHeaderValue)
        } else {
            Ok(())
        };
        assert_eq!(spec.validate(), want, "{name:?} {value:?}");
        checked += 1;
    }
    assert!(checked > 1500, "{checked}");
}

#[test]
fn client_methods_agree_with_the_old_check() {
    for method in corpus(0x0BAD_CAFE_5555_6666, 800) {
        let Some(method) = text(&method) else {
            continue;
        };
        let spec = RequestSpec {
            method,
            target: "/",
            host: "example.org",
            headers: &[],
            body: b"",
        };
        let want = if !old_client_token(method.as_bytes()) || method == "CONNECT" {
            Err(ClientError::InvalidMethod)
        } else {
            Ok(())
        };
        assert_eq!(spec.validate(), want, "{method:?}");
    }
}

// ---- The client: response parsing. ----

/// The result of a client that has sent `GET /` and been fed `response` in one piece.
fn client_reads(response: &[u8]) -> Result<httpkit::client::Response, ClientError> {
    let mut connection = ClientConnection::new(ClientLimits::default());
    let spec = RequestSpec {
        method: "GET",
        target: "/",
        host: "example.org",
        headers: &[],
        body: b"",
    };
    connection.send_request(&spec).unwrap();
    while connection.poll_transmit(&mut [0; 256]) > 0 {}
    connection.feed(response)?;
    connection.poll_response().ok_or(ClientError::NoResponse)
}

#[test]
fn client_response_fields_agree_with_the_old_checks() {
    let names = corpus(0x7777_8888_9999_AAAA, 1500);
    let values = corpus(0xBBBB_CCCC_DDDD_EEEE, 1500);
    let mut accepted = 0usize;
    let mut checked = 0usize;
    for (i, name) in names.iter().enumerate() {
        let value = values.get(i % values.len()).unwrap();
        if has_any(name, b"\r\n:") || has_any(value, b"\r\n") || is_meaningful(name) {
            continue;
        }
        if name.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue; // a fold, not a field name
        }
        let response = [
            &b"HTTP/1.1 200 OK\r\n"[..],
            name,
            b":",
            value,
            b"\r\nContent-Length: 0\r\n\r\n",
        ]
        .concat();
        let got = client_reads(&response);
        let ok = old_client_token(name) && value.iter().copied().all(old_client_text);
        match (&got, ok) {
            (Ok(r), true) => {
                accepted += 1;
                let key = String::from_utf8(name.to_ascii_lowercase()).unwrap();
                assert!(r.header(&key).is_some(), "{response:?}");
            }
            (Err(e), false) => assert_eq!(*e, ClientError::BadFieldLine, "{response:?}"),
            _ => panic!("{response:?}: got {got:?}, old checks say ok={ok}"),
        }
        checked += 1;
    }
    assert!(checked > 1500 && accepted > 100, "{checked} {accepted}");
}

#[test]
fn client_reason_phrases_agree_with_the_old_check() {
    for reason in corpus(0x1357_2468_ACE0_BDF1, 800) {
        if has_any(&reason, b"\r\n") {
            continue;
        }
        let response = [
            &b"HTTP/1.1 200 "[..],
            &reason,
            b"\r\nContent-Length: 0\r\n\r\n",
        ]
        .concat();
        let ok = reason.iter().copied().all(old_client_text);
        match client_reads(&response) {
            Ok(_) => assert!(ok, "{reason:?}"),
            Err(e) => {
                assert!(!ok, "{reason:?} {e:?}");
                assert_eq!(e, ClientError::BadStatusLine, "{reason:?}");
            }
        }
    }
}

#[test]
fn client_transfer_coding_names_agree_with_the_old_check() {
    let mut chunked_ok = 0usize;
    let mut codings = corpus(0x2468_ACE0_1357_BDF1, 1500);
    for known in [
        "chunked",
        " CHUNKED ",
        "gzip",
        "chunked\x7f",
        "chunke\u{e9}",
    ] {
        codings.push(known.as_bytes().to_vec());
    }
    for coding in codings {
        if has_any(&coding, b"\r\n,;") {
            continue;
        }
        let trimmed: &[u8] = {
            let start = coding
                .iter()
                .position(|b| *b != b' ' && *b != b'\t')
                .unwrap_or(coding.len());
            let end = coding
                .iter()
                .rposition(|b| *b != b' ' && *b != b'\t')
                .map_or(start, |p| p + 1);
            &coding[start..end]
        };
        if trimmed.is_empty() {
            continue; // no member at all
        }
        let response = [
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding:"[..],
            &coding,
            b"\r\n\r\n0\r\n\r\n",
        ]
        .concat();
        let want = if !coding.iter().copied().all(old_client_text) {
            Err(ClientError::BadFieldLine)
        } else if !old_client_token(trimmed) {
            Err(ClientError::BadTransferEncoding)
        } else if trimmed.eq_ignore_ascii_case(b"chunked") {
            Ok(())
        } else {
            Err(ClientError::UnsupportedTransferCoding)
        };
        let got = client_reads(&response).map(|_| ());
        assert_eq!(got, want, "{coding:?}");
        chunked_ok += usize::from(got.is_ok());
    }
    assert!(chunked_ok >= 1);
}

// ---- The chunked decoder: tchar in extension names and trailer names. ----

fn decode(input: &[u8]) -> Result<(), ChunkedError> {
    let mut decoder = ChunkedDecoder::new(ChunkedLimits::default());
    let mut out = Vec::new();
    decoder.feed(input, &mut out)?;
    decoder.finish()
}

#[test]
fn chunked_names_agree_with_the_old_tchar() {
    for b in 0..=255u8 {
        // A trailer name with the octet at the front, in the middle and at the end.
        for (before, after) in [(&b""[..], &b"Y"[..]), (b"X", b"Y"), (b"X", b"")] {
            if b == b':' || b == b'\r' || b == b'\n' {
                continue;
            }
            let name = [before, &[b], after].concat();
            let input = [&b"0\r\n"[..], &name, b": v\r\n\r\n"].concat();
            let got = decode(&input);
            if old_chunked_tchar(b) {
                assert_eq!(got, Ok(()), "{name:?}");
            } else {
                assert_eq!(got, Err(ChunkedError::TrailerSyntax), "{name:?}");
            }
        }
        // The first octet of an extension name, after `;`; whitespace and `;` have another
        // meaning there.
        if matches!(b, b' ' | b'\t' | b';' | b'\r' | b'\n') {
            continue;
        }
        let input = [&b"1;"[..], &[b], b"\r\nx\r\n0\r\n\r\n"].concat();
        let got = decode(&input);
        if old_chunked_tchar(b) {
            assert_eq!(got, Ok(()), "{b:#x}");
        } else {
            assert_eq!(got, Err(ChunkedError::ExtensionSyntax), "{b:#x}");
        }
        // And inside the name, after one tchar; `=` goes on to a value.
        if b == b'=' {
            continue;
        }
        let input = [&b"1;a"[..], &[b], b"\r\nx\r\n0\r\n\r\n"].concat();
        let got = decode(&input);
        if old_chunked_tchar(b) {
            assert_eq!(got, Ok(()), "{b:#x}");
        } else {
            assert_eq!(got, Err(ChunkedError::ExtensionSyntax), "{b:#x}");
        }
    }
}
