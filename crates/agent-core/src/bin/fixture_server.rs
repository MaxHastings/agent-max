//! Live server for the checked-in recorded provider fixtures in `fixtures/`.
//!
//! It plays the OpenAI-compatible chat-completions endpoint without a model: every
//! request is answered with one recording, verbatim, in file-name order and then
//! looping. Because the body is the recorded bytes, a run against it exercises the
//! same SSE parsing a real endpoint does — and it is what the GUI is launched
//! against to check the window without an API key.
//!
//! ```sh
//! cargo run -p agent-core --bin fixture_server
//! AGENT_BASE_URL=<printed url> AGENT_MODEL=fixture-model cargo run -p gui
//! ```
//!
//! `cargo test -p agent-core` starts the same binary the same way, so the checked-in
//! fixtures drive both the tests and the window.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::Arc;

/// The recorded fixtures shipped with the workspace, relative to this crate.
const DEFAULT_FIXTURE_DIR: &str = "../../fixtures/read_turn";

fn main() {
    let dir = match fixture_dir() {
        Ok(dir) => dir,
        Err(reason) => {
            eprintln!("fixture-server: {reason}");
            exit(1);
        }
    };

    let recordings = match read_recordings(&dir) {
        Ok(recordings) => recordings,
        Err(reason) => {
            eprintln!("fixture-server: {reason}");
            exit(1);
        }
    };

    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("fixture-server: failed to bind a local port: {err}");
            exit(1);
        }
    };
    let base_url = match listener.local_addr() {
        Ok(address) => format!("http://{address}"),
        Err(err) => {
            eprintln!("fixture-server: failed to read the bound address: {err}");
            exit(1);
        }
    };

    // Printed before serving so a caller can read the environment off this process.
    println!("AGENT_BASE_URL={base_url}");
    println!("AGENT_MODEL=fixture-model");
    println!(
        "serving {} recordings from {} (cycling); press Ctrl+C to stop",
        recordings.len(),
        dir.display()
    );
    let _ = std::io::stdout().flush();

    let recordings = Arc::new(recordings);
    for (index, connection) in listener.incoming().enumerate() {
        let mut stream = match connection {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("fixture-server: failed to accept a connection: {err}");
                return;
            }
        };

        if let Err(err) = serve(&mut stream, &recordings[index % recordings.len()]) {
            eprintln!("fixture-server: failed to serve a recording: {err}");
            return;
        }
    }
}

/// The fixture directory to serve: the first argument, or the checked-in fixtures.
fn fixture_dir() -> Result<PathBuf, String> {
    let mut arguments = env::args().skip(1);
    match arguments.next() {
        Some(dir) => {
            if arguments.next().is_some() {
                return Err("takes at most one fixture directory".to_string());
            }
            Ok(PathBuf::from(dir))
        }
        None => {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_FIXTURE_DIR);
            if !root.is_dir() {
                return Err(format!("no fixture directory at {}; pass one as an argument", root.display()));
            }
            Ok(root)
        }
    }
}

/// Every `*.sse` recording in `dir`, in file-name order.
fn read_recordings(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }

    let mut recordings: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|err| format!("failed to read {}: {err}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("sse"))
        .collect();
    recordings.sort();

    if recordings.is_empty() {
        return Err(format!("{} holds no .sse recordings", dir.display()));
    }

    Ok(recordings)
}

/// Drain one chat-completions request and answer it with one recording, verbatim.
fn serve(stream: &mut TcpStream, recording: &Path) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut content_length = 0usize;

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    // The request body is read so the connection is drained, but the recording does
    // not depend on it: the same fixtures answer every prompt.
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;

    let payload = match fs::read(recording) {
        Ok(payload) => payload,
        Err(err) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("failed to read {}: {err}", recording.display())
            ));
        }
    };

    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n")?;
    stream.write_all(format!("Content-Length: {}\r\n\r\n", payload.len()).as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_come_back_in_file_name_order() {
        let dir = std::env::temp_dir().join(format!("fixture-server-recordings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("failed to create the temp fixture directory");
        std::fs::write(dir.join("02-final.sse"), "data: [DONE]\n\n").expect("failed to write a recording");
        std::fs::write(dir.join("01-tool-call.sse"), "data: [DONE]\n\n").expect("failed to write a recording");
        std::fs::write(dir.join("notes.txt"), "not a recording").expect("failed to write a stray file");

        let recordings = read_recordings(&dir).expect("the fixtures should be readable");
        assert_eq!(
            recordings.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(),
            ["01-tool-call.sse", "02-final.sse"]
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_directory_with_no_recordings_is_an_error() {
        let reason = read_recordings(Path::new("/definitely/not/a/fixture/dir")).unwrap_err();
        assert!(reason.contains("not a directory"), "unexpected reason: {reason}");
    }
}
