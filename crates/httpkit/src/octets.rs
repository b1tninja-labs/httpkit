//! Slice operations that cannot panic (`hostile.panic`). Each does what the indexing expression in
//! its description does wherever that expression would not panic, and takes what there is where it
//! would. `tests/lint.rs` keeps `drain` and `copy_from_slice` out of every other file.

/// `&data[..n]`.
pub(crate) fn upto(data: &[u8], n: usize) -> &[u8] {
    data.get(..n).unwrap_or(data)
}

/// `&data[n..]`.
pub(crate) fn after(data: &[u8], n: usize) -> &[u8] {
    data.get(n..).unwrap_or_default()
}

/// `buf.drain(..n)`.
pub(crate) fn consume(buf: &mut Vec<u8>, n: usize) {
    buf.drain(..n.min(buf.len()));
}

/// Copies as much of `src` as `dst` holds, from the front of each; returns how much.
pub(crate) fn copy(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    if let (Some(dst), Some(src)) = (dst.get_mut(..n), src.get(..n)) {
        dst.copy_from_slice(src);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_the_end_is_what_there_is() {
        assert_eq!(upto(b"abc", 2), b"ab");
        assert_eq!(upto(b"abc", 4), b"abc");
        assert_eq!(after(b"abc", 2), b"c");
        assert_eq!(after(b"abc", 4), b"");
        let mut v = b"abc".to_vec();
        consume(&mut v, 1);
        assert_eq!(v, b"bc");
        consume(&mut v, 3);
        assert_eq!(v, b"");
        let mut dst = [0; 2];
        assert_eq!(copy(&mut dst, b"xyz"), 2);
        assert_eq!(&dst, b"xy");
        assert_eq!(copy(&mut dst, b"q"), 1);
        assert_eq!(&dst, b"qy");
    }
}
