//! The whole `conn` engine. The first two octets choose the input window and the size of the
//! pieces; the rest is what the peer sends.
#![no_main]

use httpkit::conn::{ConnConfig, Connection, Event, Response, Transport};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let [window, step, input @ ..] = data else {
        return;
    };
    let mut cfg = ConnConfig::default();
    cfg.limits.input_window = usize::from(*window) + 1;
    let mut c = Connection::new(cfg, Transport::Plain);
    let mut rest = input;
    let mut eof = false;
    let mut buf = [0u8; 256];
    loop {
        let n = rest.len().min(usize::from(*step) + 1);
        let taken = c.feed(&rest[..n]);
        rest = &rest[taken..];
        let mut progress = taken > 0;
        loop {
            match c.poll_event() {
                None => break,
                Some(Event::End(_)) => {
                    let _ = c.respond(Response::new(200));
                }
                Some(_) => {}
            }
            progress = true;
            while c.poll_transmit(&mut buf) > 0 {}
        }
        while c.poll_transmit(&mut buf) > 0 {
            progress = true;
        }
        if !progress {
            assert!(rest.is_empty(), "wedged");
            if eof {
                break;
            }
            eof = true;
            c.peer_closed();
        }
    }
});
