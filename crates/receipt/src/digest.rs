use sha2::{Digest as Sha256Digest, Sha256};

/// A SHA-256 digest: the one digest type of the tree (D43).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct Digest([u8; 32]);

/// A string that is not 64 lowercase hexadecimal characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigestParseError;

impl std::fmt::Display for DigestParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not 64 lowercase hexadecimal characters")
    }
}

impl std::error::Error for DigestParseError {}

impl TryFrom<String> for Digest {
    type Error = DigestParseError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Digest::from_hex(&text)
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> String {
        digest.to_hex()
    }
}

fn nibble(byte: u8) -> Result<u8, DigestParseError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(DigestParseError),
    }
}

impl Digest {
    /// Parses 64 lowercase hexadecimal characters.
    ///
    /// # Errors
    ///
    /// The text is not 64 lowercase hexadecimal characters.
    pub fn from_hex(text: &str) -> Result<Digest, DigestParseError> {
        let (pairs, rest) = text.as_bytes().as_chunks::<2>();
        if pairs.len() != 32 || !rest.is_empty() {
            return Err(DigestParseError);
        }
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = (nibble(*high)? << 4) | nibble(*low)?;
        }
        Ok(Digest(bytes))
    }

    /// Returns the SHA-256 digest of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Digest {
        Digest(Sha256::digest(bytes).into())
    }

    /// Returns the raw 32-byte SHA-256 value.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Hashes the remaining bytes of a reader with bounded scratch space.
    ///
    /// # Errors
    ///
    /// Retries interrupted reads and returns any other read error.
    pub fn from_reader(mut reader: impl std::io::Read) -> std::io::Result<Digest> {
        let mut hasher = Sha256::new();
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            hasher.update(&buffer[..count]);
        }
        Ok(Digest(hasher.finalize().into()))
    }

    /// Returns the digest as 64 lowercase hexadecimal characters.
    #[must_use]
    pub fn to_hex(&self) -> String {
        let mut hex = String::with_capacity(64);
        for byte in self.0 {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }
}

#[cfg(test)]
mod tests {
    use super::Digest;
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    const HEX: &[u8; 16] = b"0123456789abcdef";

    fn expected_hex(bytes: &[u8]) -> String {
        let mut child = Command::new("sha256sum")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .current_dir(std::env::temp_dir())
            .spawn()
            .expect("sha256sum starts");
        let mut stdin = child.stdin.take().expect("sha256sum stdin");
        stdin.write_all(bytes).expect("sha256sum stdin write");
        drop(stdin);
        let out = child.wait_with_output().expect("sha256sum ends");
        assert!(out.status.success(), "sha256sum failed");
        let line = String::from_utf8(out.stdout).expect("sha256sum output is UTF-8");
        line.get(..64).expect("64 hex digits").to_owned()
    }

    fn splitmix64(seed: u64) -> u8 {
        let mut x = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let low = x ^ (x >> 31);
        u8::try_from(low & 0xff).expect("masked to one byte")
    }

    fn seeded_input(index: usize) -> Vec<u8> {
        let len = index * 1000 / 255;
        let base = u64::try_from(index).expect("index below 256");
        (0..len)
            .map(|step| {
                let step = u64::try_from(step).expect("length below 1001");
                splitmix64(base.wrapping_add(step))
            })
            .collect()
    }

    fn assert_matches_oracle(bytes: &[u8]) {
        let digest = Digest::of(bytes);
        assert_eq!(
            digest.to_hex(),
            expected_hex(bytes),
            "length {}",
            bytes.len()
        );
    }

    #[test]
    fn matches_sha256sum_on_seeded_inputs() {
        check_matches_sha256sum_on_seeded_inputs();
    }

    fn check_matches_sha256sum_on_seeded_inputs() {
        for index in 0..256 {
            assert_matches_oracle(&seeded_input(index));
        }
    }

    #[test]
    fn matches_sha256sum_on_block_boundaries() {
        check_matches_sha256sum_on_block_boundaries();
    }

    fn check_matches_sha256sum_on_block_boundaries() {
        for len in [0usize, 1, 55, 56, 63, 64, 65, 127, 128, 129, 1000] {
            let bytes: Vec<u8> = (0..len).map(|i| HEX[i % 16]).collect();
            assert_matches_oracle(&bytes);
        }
    }

    struct Fragmented<'a> {
        bytes: &'a [u8],
        interrupt: bool,
        fail_at_end: bool,
    }

    impl std::io::Read for Fragmented<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let interrupt = std::mem::take(&mut self.interrupt);
            let fail = self.bytes.is_empty() && self.fail_at_end;
            let limit = buffer.len().min(113);
            match (interrupt, fail) {
                (true, _) => Err(std::io::ErrorKind::Interrupted.into()),
                (false, true) => Err(std::io::ErrorKind::UnexpectedEof.into()),
                (false, false) => std::io::Read::read(&mut self.bytes, &mut buffer[..limit]),
            }
        }
    }

    #[test]
    fn streams_through_interruptions_and_short_reads() {
        check_fragments();
    }

    fn check_fragments() {
        let input = HEX.repeat(2049);
        for len in [0, 1, 16_383, 16_384, 16_385, input.len()] {
            let bytes = &input[..len];
            let reader = Fragmented {
                bytes,
                interrupt: true,
                fail_at_end: false,
            };
            let expected = expected_hex(bytes);
            assert_eq!(
                Digest::from_reader(reader).expect("read").to_hex(),
                expected
            );
            assert_eq!(
                Digest::from_reader(bytes).expect("slice").to_hex(),
                expected
            );
        }
    }

    #[test]
    fn rejects_a_partial_digest_after_read_failure() {
        check_read_failure();
    }

    fn check_read_failure() {
        let reader = Fragmented {
            bytes: b"prefix",
            interrupt: false,
            fail_at_end: true,
        };
        let error = Digest::from_reader(reader).expect_err("read failed after prefix");
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn depends_on_every_byte() {
        check_depends_on_every_byte();
    }

    fn check_depends_on_every_byte() {
        let base = Digest::of(b"crabinary");
        for i in 0..9 {
            let mut bytes = *b"crabinary";
            bytes[i] ^= 1;
            assert_ne!(Digest::of(&bytes), base);
        }
        assert_eq!(Digest::of(b"crabinary"), base);
        assert_eq!(
            Digest::of(&[]).to_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
