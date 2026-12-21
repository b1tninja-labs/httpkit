//! The strict URI reference parser and the resolution of RFC 3986 section 5.
#![allow(missing_docs)]

use httpkit::client::RequestSpec;
use httpkit::uri::{HttpUri, Scheme, UriError, resolve};

const BASE: &str = "http://a/b/c/d;p?q";

/// RFC 3986 section 5.4.1.
const NORMAL: &[(&str, &str)] = &[
    ("g:h", "g:h"),
    ("g", "http://a/b/c/g"),
    ("./g", "http://a/b/c/g"),
    ("g/", "http://a/b/c/g/"),
    ("/g", "http://a/g"),
    ("//g", "http://g"),
    ("?y", "http://a/b/c/d;p?y"),
    ("g?y", "http://a/b/c/g?y"),
    ("#s", "http://a/b/c/d;p?q#s"),
    ("g#s", "http://a/b/c/g#s"),
    ("g?y#s", "http://a/b/c/g?y#s"),
    (";x", "http://a/b/c/;x"),
    ("g;x", "http://a/b/c/g;x"),
    ("g;x?y#s", "http://a/b/c/g;x?y#s"),
    ("", "http://a/b/c/d;p?q"),
    (".", "http://a/b/c/"),
    ("./", "http://a/b/c/"),
    ("..", "http://a/b/"),
    ("../", "http://a/b/"),
    ("../g", "http://a/b/g"),
    ("../..", "http://a/"),
    ("../../", "http://a/"),
    ("../../g", "http://a/g"),
];

/// RFC 3986 section 5.4.2, with the strict reading of `http:g`.
const ABNORMAL: &[(&str, &str)] = &[
    ("../../../g", "http://a/g"),
    ("../../../../g", "http://a/g"),
    ("/./g", "http://a/g"),
    ("/../g", "http://a/g"),
    ("g.", "http://a/b/c/g."),
    (".g", "http://a/b/c/.g"),
    ("g..", "http://a/b/c/g.."),
    ("..g", "http://a/b/c/..g"),
    ("./../g", "http://a/b/g"),
    ("./g/.", "http://a/b/c/g/"),
    ("g/./h", "http://a/b/c/g/h"),
    ("g/../h", "http://a/b/c/h"),
    ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
    ("g;x=1/../y", "http://a/b/c/y"),
    ("g?y/./x", "http://a/b/c/g?y/./x"),
    ("g?y/../x", "http://a/b/c/g?y/../x"),
    ("g#s/./x", "http://a/b/c/g#s/./x"),
    ("g#s/../x", "http://a/b/c/g#s/../x"),
    ("http:g", "http:g"),
];

#[test]
fn rfc_3986_section_5_4_examples_resolve_as_printed() {
    assert_eq!((NORMAL.len(), ABNORMAL.len()), (23, 19));
    for &(reference, target) in NORMAL.iter().chain(ABNORMAL) {
        assert_eq!(
            resolve(BASE, reference).as_deref(),
            Ok(target),
            "{reference:?}"
        );
    }
}

#[test]
fn resolution_merges_and_removes_dots_as_section_5_2_says() {
    // Section 5.2.3: an authority and an empty path.
    assert_eq!(resolve("http://a", "g").as_deref(), Ok("http://a/g"));
    // Section 5.2.4, the second worked example.
    assert_eq!(
        resolve("s:x", "mid/content=5/../6").as_deref(),
        Ok("s:mid/6")
    );
    // A path that would be read back as an authority is refused.
    assert_eq!(resolve("s:/a", "..//g"), Err(UriError::Syntax));
    assert_eq!(resolve("/a", "g"), Err(UriError::NotAbsolute));
}

#[test]
fn an_http_uri_is_normalised_as_far_as_its_origin() {
    let uri = HttpUri::parse("HTTPS://Example.COM:0443").unwrap();
    assert_eq!(uri.scheme(), Scheme::Https);
    assert_eq!((uri.host(), uri.port()), ("example.com", 443));
    assert_eq!((uri.path(), uri.query(), uri.fragment()), ("/", None, None));
    assert_eq!(
        (uri.host_header(), uri.request_target()),
        ("example.com", "/")
    );
    assert_eq!(uri.to_string(), "https://example.com/");

    let uri = HttpUri::parse("http://[2001:DB8::1]:8080/a/./b/../c?x=%20#f").unwrap();
    assert_eq!((uri.host(), uri.port()), ("[2001:db8::1]", 8080));
    assert_eq!(
        (uri.path(), uri.query(), uri.fragment()),
        ("/a/c", Some("x=%20"), Some("f"))
    );
    assert_eq!(uri.host_header(), "[2001:db8::1]:8080");
    assert_eq!(uri.request_target(), "/a/c?x=%20");
    assert_eq!(uri.to_string(), "http://[2001:db8::1]:8080/a/c?x=%20#f");
    assert_eq!(
        HttpUri::parse("http://h:/?").unwrap().to_string(),
        "http://h/?"
    );
}

#[test]
fn origin_is_scheme_host_and_port() {
    let uri = |s: &str| HttpUri::parse(s).unwrap();
    let base = uri("https://example.org/a");
    assert!(base.same_origin(&uri("https://EXAMPLE.org:443/b?c")));
    for other in [
        "http://example.org/a",
        "https://example.org:444/a",
        "https://www.example.org/a",
        "https://example.org./a",
        "http://example.org:443/a",
    ] {
        assert!(!base.same_origin(&uri(other)), "{other}");
    }
}

#[test]
fn what_is_not_a_strict_http_uri_is_refused() {
    use UriError::{Host, NotAbsolute, Port, Syntax, UnsupportedScheme, Userinfo};
    for (text, error) in [
        ("/a", NotAbsolute),
        ("//h/a", NotAbsolute),
        ("ftp://h/", UnsupportedScheme),
        ("http:g", Host),
        ("http:///a", Host),
        ("http://", Host),
        ("http://:80/", Host),
        ("http://user@h/", Userinfo),
        ("http://@h/", Userinfo),
        ("http://a@b@h/", Syntax),
        ("http://h%41/", Host),
        ("http://[::1/", Syntax),
        ("http://[v1.a]/", Syntax),
        ("http://[::1%25eth0]/", Syntax),
        ("http://[::1]x/", Syntax),
        ("http://h:65536/", Port),
        ("http://h:8a/", Syntax),
        ("http://h:1:2/", Syntax),
        ("http://h /", Syntax),
        ("http://h/a b", Syntax),
        ("http://h/a\r\nX: y", Syntax),
        ("http://h/\\", Syntax),
        ("http://h/%", Syntax),
        ("http://h/%4", Syntax),
        ("http://h/%zz", Syntax),
        ("http://h/?a#b#c", Syntax),
        ("http://h/\u{e9}", Syntax),
        ("http://h/{", Syntax),
        (" http://h/", Syntax),
        ("1http://h/", Syntax),
        (":a", Syntax),
    ] {
        assert_eq!(HttpUri::parse(text), Err(error), "{text:?}");
    }
}

#[test]
fn hostile_uri_no_input_panics_and_what_is_accepted_reads_back() {
    const ALPHABET: &[char] = &[
        'h', 't', 'p', 's', ':', '/', '/', '.', '.', '?', '#', '@', '[', ']', '%', '4', '0', ' ',
        '\u{e9}', '\0', '\\', 'a',
    ];
    let base = HttpUri::parse("http://a/b/c/d;p?q").unwrap();
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % u64::try_from(n).unwrap()).unwrap()
    };
    let prefixes = ["", "http://", "https://h", "//", "../", "http://[", "s:/"];
    let mut accepted = 0;
    for _ in 0..200_000 {
        let mut text = prefixes[next(prefixes.len())].to_owned();
        for _ in 0..next(16) {
            text.push(ALPHABET[next(ALPHABET.len())]);
        }
        let _ = resolve(&text, "../g");
        let _ = resolve(BASE, &text);
        for uri in [HttpUri::parse(&text), base.join(&text)]
            .into_iter()
            .flatten()
        {
            accepted += 1;
            // What is accepted can be sent by the client.
            let spec = RequestSpec {
                method: "GET",
                target: uri.request_target(),
                host: uri.host_header(),
                headers: &[],
                body: b"",
            };
            assert_eq!(spec.validate(), Ok(()), "{text:?}");
            assert_eq!(
                HttpUri::parse(&uri.to_string()).as_ref(),
                Ok(&uri),
                "{text:?}"
            );
        }
    }
    assert!(accepted > 1000, "{accepted}");
}

#[test]
fn hostile_uri_long_inputs_are_read_in_one_pass() {
    let long = "../".repeat(100_000) + &"a/".repeat(100_000) + &"./".repeat(100_000);
    assert!(resolve(BASE, &long).is_ok());
    assert!(resolve(BASE, &"%".repeat(100_000)).is_err());
}
