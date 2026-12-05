//! Response head serialisation: values can never split a response.
use httpkit::{Status, encode_head};

#[test]
fn encodes_and_refuses_injection() {
    let h = encode_head(Status::Ok, &[("Content-Length", "5"), ("X-A", "a b\tc")]).unwrap();
    assert_eq!(
        h,
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: a b\tc\r\n\r\n"
    );
    for bad in [
        "a\r\nSet-Cookie: x",
        "a\nb",
        "a\rb",
        "a\0b",
        "a\u{7f}",
        "caf\u{e9}",
    ] {
        assert!(encode_head(Status::Ok, &[("X-A", bad)]).is_err(), "{bad:?}");
    }
    for bad in ["", "A B", "A:B", "A\r\nB", "A\u{e9}"] {
        assert!(encode_head(Status::Ok, &[(bad, "v")]).is_err(), "{bad:?}");
    }
}

#[test]
fn status_table() {
    for (s, code, reason) in [
        (Status::Ok, 200, "OK"),
        (Status::PartialContent, 206, "Partial Content"),
        (Status::BadRequest, 400, "Bad Request"),
        (Status::NotFound, 404, "Not Found"),
        (Status::MethodNotAllowed, 405, "Method Not Allowed"),
        (Status::UriTooLong, 414, "URI Too Long"),
        (Status::RangeNotSatisfiable, 416, "Range Not Satisfiable"),
        (
            Status::HeaderFieldsTooLarge,
            431,
            "Request Header Fields Too Large",
        ),
        (Status::InternalServerError, 500, "Internal Server Error"),
        (Status::NotImplemented, 501, "Not Implemented"),
        (
            Status::VersionNotSupported,
            505,
            "HTTP Version Not Supported",
        ),
    ] {
        assert_eq!((s.code(), s.reason()), (code, reason));
        if code >= 400 && code != 404 && code != 416 && code != 500 {
            assert_eq!(Status::from_error_code(code), s);
        }
    }
}
