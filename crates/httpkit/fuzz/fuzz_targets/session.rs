//! A `Session` over two small files. The first octet chooses the body policy, the second the size
//! of the pieces; the rest is what the peer sends.
#![no_main]

use httpkit::{BodyPolicy, ChunkedLimits, Config, MemoryFiles, Session};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let [policy, step, input @ ..] = data else {
        return;
    };
    let mut files = MemoryFiles::new();
    files.insert("/x", b"x".to_vec());
    files.insert("/a/b", vec![b'b'; 300]);
    let mut s = Session::new(files, Config::default());
    if policy & 1 == 1 {
        s.set_body_policy(BodyPolicy::Drain(ChunkedLimits::default()));
    }
    let mut rest = input;
    let mut buf = [0u8; 256];
    loop {
        let taken = s.feed(&rest[..rest.len().min(usize::from(*step) + 1)]);
        rest = &rest[taken..];
        let mut progress = taken > 0;
        while s.has_output() {
            progress |= s.poll_transmit(&mut buf).expect("memory provider") > 0;
        }
        if !progress {
            break;
        }
    }
    s.peer_closed();
    while s.has_output() && s.poll_transmit(&mut buf).expect("memory provider") > 0 {}
});
