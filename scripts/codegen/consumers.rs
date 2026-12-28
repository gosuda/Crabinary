//! Monomorphic callers for crates that export data or generic code in an rlib.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(unicode_ident)]
#[inline(never)]
pub fn start(ch: char) -> bool {
    unicode_ident::is_xid_start(ch)
}

#[cfg(unicode_ident)]
#[inline(never)]
pub fn continuation(ch: char) -> bool {
    unicode_ident::is_xid_continue(ch)
}

#[cfg(unicode_width)]
#[inline(never)]
pub fn width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

#[cfg(unicode_width)]
#[inline(never)]
pub fn width_cjk(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width_cjk(text)
}

#[cfg(utf8parse)]
#[inline(never)]
pub fn decode(bytes: &[u8]) -> u64 {
    struct Checksum(u64);

    impl utf8parse::Receiver for Checksum {
        fn codepoint(&mut self, ch: char) {
            self.0 += u64::from(ch);
        }

        fn invalid_sequence(&mut self) {
            self.0 += 1;
        }
    }

    let mut sum = Checksum(0);
    let mut parser = utf8parse::Parser::new();
    for &byte in bytes {
        parser.advance(&mut sum, byte);
    }
    parser.advance(&mut sum, 0xff);
    sum.0
}

#[cfg(itoa)]
#[inline(never)]
pub fn digits(value: u64) -> usize {
    let mut buffer = itoa::Buffer::new();
    let text = buffer.format(value);
    text.len() + usize::from(text.as_bytes()[0])
}

#[cfg(fastrand)]
#[inline(never)]
pub fn advance(seed: u64) -> u64 {
    let mut rng = fastrand::Rng::with_seed(seed);
    rng.fork().get_seed()
}
