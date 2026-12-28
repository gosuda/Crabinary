//! Build-phase stdout framing and live runtime stdout streaming over normalized Cargo facts (D21, D51).

use std::io::{self, BufRead, Read, Write};

use crate::cargo_1_101::{DecodedCargoLine, ReportedArtifact, decode_stdout_line};

/// Collected build-phase artifacts and pre-runtime stdout bytes.
pub(crate) struct CargoBuildPhase {
    /// Normalized unit artifacts observed before `build-finished`.
    pub(crate) artifacts: Vec<ReportedArtifact>,
    /// Output bytes buffered during the build phase before `build-finished`.
    pub(crate) buffered_stdout: Vec<u8>,
    /// Whether Cargo reported `build-finished.success = true`.
    pub(crate) build_succeeded: bool,
}

/// Reads Cargo's build-phase stream up to `build-finished`, stopping immediately so runtime stdout streams live.
///
/// # Errors
///
/// Returns an I/O error if reading from the Cargo stdout pipe fails or if a malformed Cargo protocol line is encountered.
pub(crate) fn read_build_phase<R: BufRead>(
    reader: &mut R,
    json_stream: bool,
    user_wants_json_stdout: bool,
) -> io::Result<CargoBuildPhase> {
    let mut phase = CargoBuildPhase {
        artifacts: Vec::new(),
        buffered_stdout: Vec::new(),
        build_succeeded: false,
    };
    if !json_stream {
        return Ok(phase);
    }
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        let finished = consume_decoded_line(&line, user_wants_json_stdout, &mut phase)?;
        line.clear();
        if finished {
            break;
        }
    }
    Ok(phase)
}

/// Streams remaining runtime `stdout` chunks live, flushing after every read so prompts appear immediately.
///
/// # Errors
///
/// Returns an I/O error if reading from `reader` or writing/flushing `out` fails.
pub fn stream_remaining_stdout<R: Read, W: Write>(reader: &mut R, out: &mut W) -> io::Result<()> {
    let mut chunk = [0_u8; 4096];
    loop {
        let count = match reader.read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(());
        }
        out.write_all(&chunk[..count])?;
        out.flush()?;
    }
}

fn consume_decoded_line(
    line: &[u8],
    keep_json: bool,
    phase: &mut CargoBuildPhase,
) -> io::Result<bool> {
    if !line.trim_ascii_start().starts_with(b"{") {
        phase.buffered_stdout.extend_from_slice(line);
        return Ok(false);
    }
    let finished = match decode_stdout_line(line) {
        DecodedCargoLine::Artifact(artifact) => {
            phase.artifacts.push(*artifact);
            false
        }
        DecodedCargoLine::BuildFinished(success) => {
            phase.build_succeeded = success;
            true
        }
        DecodedCargoLine::OtherJson => false,
        DecodedCargoLine::Invalid => return Err(io::Error::from(io::ErrorKind::InvalidData)),
    };
    if keep_json {
        phase.buffered_stdout.extend_from_slice(line);
    }
    Ok(finished)
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};

    use super::{read_build_phase, stream_remaining_stdout};

    fn check_build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed() {
        let input = b"cc -o app\n{\"reason\":\"build-finished\",\"success\":true}\nprompt> ";
        let mut reader = BufReader::new(Cursor::new(&input[..]));
        let phase = read_build_phase(&mut reader, true, false).unwrap();
        assert_eq!(phase.artifacts.len(), 0);
        assert_eq!(phase.buffered_stdout, b"cc -o app\n");
        let mut live_out = Vec::new();
        stream_remaining_stdout(&mut reader, &mut live_out).unwrap();
        assert_eq!(live_out, b"prompt> ");
    }

    #[test]
    fn build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed() {
        check_build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed();
    }
}
