use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Error, Result};

const STDERR_LIMIT: u64 = 32 * 1024;
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(super) fn run(command: &mut Command, timeout: Duration, output_limit: u64) -> Result<Vec<u8>> {
    let program = PathBuf::from(command.get_program());
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Error::io(&program, error))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let output = thread::spawn(move || read_bounded(stdout, output_limit));
    let diagnostic = thread::spawn(move || read_bounded(stderr, STDERR_LIMIT));

    let status = wait(&mut child, timeout, &program)?;
    let output = join(output, &program)?;
    let diagnostic = join(diagnostic, &program)?;
    if !status.success() {
        let message = String::from_utf8_lossy(&diagnostic);
        let detail = message.lines().next().unwrap_or("no diagnostic output");
        return Err(Error::InvalidInput(format!(
            "{} failed ({status}): {detail}",
            program.display()
        )));
    }
    Ok(output)
}

fn wait(child: &mut Child, timeout: Duration, program: &Path) -> Result<ExitStatus> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() < timeout => thread::sleep(EXIT_POLL_INTERVAL),
            Ok(None) => {
                child.kill().map_err(|error| Error::io(program, error))?;
                child.wait().map_err(|error| Error::io(program, error))?;
                return Err(Error::InvalidInput(format!(
                    "{} exceeded its {}-second execution limit",
                    program.display(),
                    timeout.as_secs()
                )));
            }
            Err(error) => return Err(Error::io(program, error)),
        }
    }
}

fn read_bounded(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    reader.take(limit + 1).read_to_end(&mut output)?;
    if output.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("tool output exceeds {limit} bytes"),
        ));
    }
    Ok(output)
}

fn join(reader: JoinHandle<io::Result<Vec<u8>>>, program: &Path) -> Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| Error::InvalidInput("video tool output reader stopped unexpectedly".into()))?
        .map_err(|error| Error::io(program, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_output_above_the_byte_limit() {
        assert_eq!(read_bounded(&b"1234"[..], 4).unwrap(), b"1234");
        let error = read_bounded(&b"12345"[..], 4).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
