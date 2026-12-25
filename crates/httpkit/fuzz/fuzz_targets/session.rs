//! A `Session` over two small files. The first octet chooses the body policy and the limits, the
//! second the size of the pieces; the rest is what the peer sends.
//!
//! The same output and closing must come however the input is cut.
#![no_main]

mod common;

use common::{Pieces, content_limits, head_limits};
use httpkit::{BodyPolicy, Config, MemoryFiles, Session};
use libfuzzer_sys::fuzz_target;

fn drive(
    policy: u8,
    input: &[u8],
    sizes: &mut dyn FnMut() -> usize,
    outbuf: usize,
) -> (Vec<u8>, bool) {
    let small = policy & 2 != 0;
    let mut files = MemoryFiles::new();
    files.insert("/x", b"x".to_vec());
    files.insert("/a/b", vec![b'b'; 300]);
    let mut cfg = Config::default();
    cfg.limits = head_limits(small);
    let mut s = Session::new(files, cfg);
    if policy & 1 == 1 {
        s.set_body_policy(BodyPolicy::Drain(content_limits(small)));
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; outbuf];
    let (mut pos, mut eof) = (0, false);
    loop {
        let mut progress = false;
        if pos < input.len() {
            let end = pos.saturating_add(sizes().max(1)).min(input.len());
            let n = s.feed(&input[pos..end]);
            assert!(n <= end - pos);
            pos += n;
            progress = n > 0;
        }
        while s.has_output() {
            let n = s.poll_transmit(&mut buf).expect("memory provider");
            out.extend_from_slice(&buf[..n]);
            progress |= n > 0;
            if n == 0 {
                break;
            }
        }
        if !progress {
            assert_eq!(pos, input.len(), "wedged");
            if eof {
                break;
            }
            eof = true;
            s.peer_closed();
        }
    }
    assert!(out.is_empty() || out.starts_with(b"HTTP/1.1 "));
    (out, s.should_close())
}

fuzz_target!(|data: &[u8]| {
    let [policy, step, input @ ..] = data else {
        return;
    };
    let whole = drive(*policy, input, &mut || usize::MAX, 4096);
    let mut pieces = Pieces::new(*step);
    let outbuf = usize::from(*step) + 1;
    let cut = drive(*policy, input, &mut || pieces.next(), outbuf);
    assert_eq!(cut, whole);
});
