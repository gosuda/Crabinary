//! Cargo protocol stream decoding and forwarding (S1 task 16).

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ExitStatus};

use super::message;

pub(super) struct StreamResult {
    pub(super) artifacts: Vec<message::Artifact>,
    pub(super) finished: Option<bool>,
    pub(super) invalid: bool,
}

enum OutputMode {
    Forward,
    Silent,
}

enum LineOutcome {
    Continue,
    Finished,
    Invalid,
}

fn forward_line(out: &mut impl Write, line: &[u8]) -> io::Result<()> {
    out.write_all(line)?;
    out.flush()
}

fn consume_line(result: &mut StreamResult, line: &[u8]) -> LineOutcome {
    match message::decode_line(line) {
        Some(message::Event::Artifact(artifact)) => {
            result.artifacts.push(artifact);
            LineOutcome::Continue
        }
        Some(message::Event::Finished(success)) => {
            result.finished = Some(success);
            LineOutcome::Finished
        }
        Some(message::Event::Other) => LineOutcome::Continue,
        None => {
            result.invalid = true;
            LineOutcome::Invalid
        }
    }
}

/// Copies with `read` and `write` only. `io::copy` splices here, and `splice`
/// fails after a partial copy once a Cargo descendant (GNU make) sets
/// `O_APPEND` on the standard output that it shares.
fn copy_after_boundary(reader: &mut impl BufRead, out: &mut impl Write) -> io::Result<()> {
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => return Ok(()),
            Ok(chunk) => chunk,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let read = chunk.len();
        forward_line(out, chunk)?;
        reader.consume(read);
    }
}

fn finish_after_boundary(
    result: &StreamResult,
    reader: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<()> {
    if result.finished.is_some() {
        copy_after_boundary(reader, out)?;
    }
    Ok(())
}

fn emit_protocol_line(out: &mut impl Write, line: &[u8], mode: &OutputMode) -> io::Result<()> {
    match mode {
        OutputMode::Forward => forward_line(out, line),
        OutputMode::Silent => Ok(()),
    }
}

fn read_protocol(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    mode: &OutputMode,
) -> io::Result<StreamResult> {
    let mut result = StreamResult {
        artifacts: Vec::new(),
        finished: None,
        invalid: false,
    };
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        emit_protocol_line(out, &line, mode)?;
        match consume_line(&mut result, &line) {
            LineOutcome::Continue => {}
            LineOutcome::Finished => break,
            LineOutcome::Invalid => return Ok(result),
        }
        line.clear();
    }
    finish_after_boundary(&result, reader, out)?;
    Ok(result)
}

fn stream_child_mode(child: &mut Child, mode: &OutputMode) -> io::Result<StreamResult> {
    let Some(stdout) = child.stdout.take() else {
        return Ok(StreamResult {
            artifacts: Vec::new(),
            finished: None,
            invalid: true,
        });
    };
    let mut reader = BufReader::new(stdout);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    read_protocol(&mut reader, &mut out, mode)
}

pub(super) fn stream_child_forwarding(child: &mut Child) -> io::Result<StreamResult> {
    stream_child_mode(child, &OutputMode::Forward)
}

pub(super) fn stream_child_silent(child: &mut Child) -> io::Result<StreamResult> {
    stream_child_mode(child, &OutputMode::Silent)
}

pub(super) fn status_code(status: ExitStatus) -> u8 {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(101)
}
