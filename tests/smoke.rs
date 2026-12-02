//! End-to-end checks for the Rhizome service.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

#[test]
fn serves_the_scala_health_contract() {
  let mut child = Command::new(env!("CARGO_BIN_EXE_rhizome"))
    .env("RHIZOME_DATABASE_URL", ":memory:")
    .env("RHIZOME_HTTP_HOST", "127.0.0.1")
    .env("RHIZOME_HTTP_PORT", "0")
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
  let stdout = child.stdout.take().unwrap();
  let result = std::panic::catch_unwind(|| {
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    let address = line.trim().strip_prefix("Listening on ").unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
      .set_read_timeout(Some(std::time::Duration::from_secs(5)))
      .unwrap();
    stream
      .write_all(
        b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
      )
      .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(
      response
        .to_ascii_lowercase()
        .contains("content-type: application/json\r\n")
    );
    assert!(response.ends_with("\r\n\r\n{\"status\":\"ok\"}"));
  });
  let _ = child.kill();
  child.wait().unwrap();
  if let Err(error) = result {
    std::panic::resume_unwind(error);
  }
}
