//! Bounded byte ring for live output. Old bytes fall off the front.
//!
//! Author: WeSeol-Ah

use std::collections::VecDeque;

pub struct Ring {
    cap: usize,
    buf: VecDeque<u8>,
    truncated: bool,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            buf: VecDeque::with_capacity(cap),
            truncated: false,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.cap == 0 {
            if !bytes.is_empty() {
                self.truncated = true;
            }
            return;
        }
        for byte in bytes {
            if self.buf.len() == self.cap {
                self.buf.pop_front();
                self.truncated = true;
            }
            self.buf.push_back(*byte);
        }
    }

    pub fn snapshot(&self) -> String {
        let bytes: Vec<u8> = self.buf.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_newest_bytes() {
        let mut ring = Ring::new(4);
        ring.push(b"abcdef");
        assert_eq!(ring.snapshot(), "cdef");
        assert!(ring.truncated());
    }

    #[test]
    fn under_capacity_is_lossless() {
        let mut ring = Ring::new(8);
        ring.push(b"abc");
        assert_eq!(ring.snapshot(), "abc");
        assert!(!ring.truncated());
    }

    #[test]
    fn splits_utf8_safely() {
        // "éé" is 4 bytes; a 3-byte ring drops the leading byte without panicking
        let mut ring = Ring::new(3);
        ring.push("éé".as_bytes());
        assert!(ring.truncated());
        assert_eq!(ring.snapshot(), "\u{FFFD}é");
        ring.push(b"x");
        assert_eq!(ring.snapshot(), "éx");
    }

    #[test]
    fn zero_capacity_never_stores_bytes() {
        let mut ring = Ring::new(0);
        ring.push(b"abc");
        assert!(ring.is_empty());
        assert!(ring.truncated());
    }
}
