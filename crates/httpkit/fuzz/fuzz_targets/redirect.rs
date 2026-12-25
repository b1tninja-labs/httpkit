//! `redirect`: chains of responses, and what each decision may change.
#![no_main]

#[path = "../../tests/hostile_shared_redirect/mod.rs"]
mod claims;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| claims::redirect(data));
