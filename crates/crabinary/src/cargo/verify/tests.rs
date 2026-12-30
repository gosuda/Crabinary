//! Digest-only inputs and runtime snapshots in Cargo verification.

use super::{Digest, Path, Read, io, read_output};

struct Stream<'a>(&'a [u8]);

impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }

    fn read_to_end(&mut self, _: &mut Vec<u8>) -> io::Result<usize> {
        Err(io::Error::other("unexpected whole-file read"))
    }
}

#[test]
fn non_runtime_outputs_stream_through_the_last_byte() -> io::Result<()> {
    check_streamed_outputs()
}

fn check_streamed_outputs() -> io::Result<()> {
    let mut bytes = vec![0; 64 * 1024];
    bytes.push(1);
    let digest = Digest::of(&bytes);
    for name in ["lib.rlib", "lib.rmeta", "app.d", "app.pdb"] {
        let output = read_output(Path::new(name), Stream(&bytes))?;
        assert_eq!(output, (digest, None));
    }
    Ok(())
}

#[test]
fn runtime_outputs_keep_the_exact_hashed_bytes() -> io::Result<()> {
    check_runtime_outputs()
}

fn check_runtime_outputs() -> io::Result<()> {
    let bytes = b"code\0and data\xff".as_slice();
    for name in ["app", "app.exe", "lib.so", "lib.rlib.backup"] {
        let (digest, retained) = read_output(Path::new(name), bytes)?;
        assert_eq!(digest, Digest::of(bytes));
        assert_eq!(retained.as_deref(), Some(bytes));
    }
    Ok(())
}
