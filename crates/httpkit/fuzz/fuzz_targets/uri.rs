//! `uri`: parsing and reference resolution. The claims are those the test run makes.
#![no_main]

#[path = "../../tests/hostile_shared_redirect/mod.rs"]
mod claims;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| claims::uri(data));
