//! What several targets share.
#![allow(dead_code)] // each user takes its part

use httpkit::{ChunkedLimits, Limits};

/// Limits small enough for short inputs to cross them.
pub fn small_head() -> Limits {
    Limits {
        max_request_line: 64,
        max_header_line: 48,
        max_headers: 6,
        max_head: 160,
    }
}

pub fn small_content() -> ChunkedLimits {
    ChunkedLimits {
        max_body: 24,
        max_size_line: 12,
        max_chunk_ext_total: 8,
        max_trailer_total: 16,
        max_trailer_fields: 2,
        max_chunk_overhead: 40,
    }
}

pub fn head_limits(small: bool) -> Limits {
    if small {
        small_head()
    } else {
        Limits::default()
    }
}

pub fn content_limits(small: bool) -> ChunkedLimits {
    if small {
        small_content()
    } else {
        ChunkedLimits::default()
    }
}

/// Piece sizes from 1 to `step + 1`, varying, the same for the same `step`.
pub struct Pieces {
    state: u32,
    step: usize,
}

impl Pieces {
    pub fn new(step: u8) -> Self {
        Self {
            state: 0x9E37_79B9 ^ u32::from(step),
            step: usize::from(step),
        }
    }

    pub fn next(&mut self) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        // Half of the step values give one size throughout, so that 1 is reached often.
        if self.step % 2 == 0 {
            self.step / 2 + 1
        } else {
            1 + self.state as usize % (self.step + 1)
        }
    }
}
