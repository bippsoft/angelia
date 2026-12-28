//! `angelia-daemon mcp-relay`, which `claude` starts as the MCP server of
//! the daemon's permission prompt tool under ADR 0070. Building this test
//! also builds the binary the adapter's unit tests run as the relay.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

#[test]
fn the_relay_copies_lines_both_ways_until_the_daemon_closes() {
    let dir = std::path::PathBuf::from(format!("/tmp/ad-relay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("relay.sock");
    let listener = UnixListener::bind(&socket).unwrap();

    let mut relay = Command::new(env!("CARGO_BIN_EXE_angelia-daemon"))
        .arg("mcp-relay")
        .arg(&socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = relay.stdin.take().unwrap();
    let mut stdout = BufReader::new(relay.stdout.take().unwrap());
    let (connection, _) = listener.accept().unwrap();
    let mut daemon = BufReader::new(connection.try_clone().unwrap());

    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize"}}"#).unwrap();
    let mut line = String::new();
    daemon.read_line(&mut line).unwrap();
    assert_eq!(
        line,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n"
    );

    let mut writer = connection;
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":1,"result":{{}}}}"#).unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n");

    drop(writer);
    drop(daemon);
    assert!(relay.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_relay_without_a_server_fails() {
    let status = Command::new(env!("CARGO_BIN_EXE_angelia-daemon"))
        .args(["mcp-relay", "/nonexistent/angelia.sock"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
}
