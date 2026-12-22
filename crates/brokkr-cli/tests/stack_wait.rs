/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! The timeout of `brokkr stack status --wait` and `brokkr stack delete
//! --wait` against a small fake broker: exit 124 and one `error:` line
//! (BROKKR-A-0015, BROKKR-T-0432). The agent of the stack never reports, so
//! each wait runs until its timeout.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::time::Duration;
use std::time::Instant;

const STACK: &str = "5d2e7f10-3a4b-4c5d-8e9f-0a1b2c3d4e5f";
const AGENT: &str = "2b0a1c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const OBJECT: &str = "9a8b7c6d-5e4f-4a3b-9c2d-1e0f9a8b7c6d";
const GENERATOR: &str = "1f2e3d4c-5b6a-4978-8a9b-0c1d2e3f4a5b";

fn stack_json() -> String {
    format!(
        r#"[{{"id":"{STACK}","created_at":"2026-12-21T10:00:00Z","updated_at":"2026-12-21T10:00:00Z",
"name":"web","generator_id":"{GENERATOR}"}}]"#
    )
}

/// An ACTIVE agent with a heartbeat in the future: it is never offline.
fn agents_json() -> String {
    format!(
        r#"[{{"id":"{AGENT}","created_at":"2026-12-21T10:00:00Z","updated_at":"2026-12-21T10:00:00Z",
"name":"prod-1","cluster_name":"prod","status":"ACTIVE","last_heartbeat":"2099-01-01T00:00:00Z"}}]"#
    )
}

fn objects_json() -> String {
    format!(
        r#"[{{"id":"{OBJECT}","created_at":"2026-12-21T10:00:00Z","updated_at":"2026-12-21T10:00:00Z",
"sequence_id":1,"stack_id":"{STACK}","yaml_content":"kind: ConfigMap\n","yaml_checksum":"x",
"submitted_at":"2026-12-21T10:00:00Z","is_deletion_marker":false}}]"#
    )
}

fn health_json() -> String {
    format!(
        r#"{{"stack_id":"{STACK}","overall_status":"unknown","deployment_objects":[],
"pending_agents":[{{"agent_id":"{AGENT}","name":"prod-1","status":"ACTIVE"}}]}}"#
    )
}

fn removal_json() -> String {
    format!(r#"{{"stack_id":"{STACK}","agents":["{AGENT}"],"reports":[]}}"#)
}

/// Start a fake broker on a free port. Returns its URL.
fn fake_broker() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            answer(stream);
        }
    });
    url
}

fn answer(stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    let _ = reader.read_exact(&mut body);

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let stack = format!("/api/v1/stacks/{STACK}");
    let (status, json) = match (method, path) {
        ("GET", "/api/v1/stacks") => (200, stack_json()),
        ("GET", "/api/v1/agents") => (200, agents_json()),
        ("GET", p) if p == format!("{stack}/deployment-objects") => (200, objects_json()),
        ("GET", p) if p == format!("{stack}/health") => (200, health_json()),
        ("GET", p) if p == format!("{stack}/removal") => (200, removal_json()),
        ("DELETE", p) if p == stack => (204, String::new()),
        _ => (
            404,
            r#"{"code":"not_found","message":"no such route"}"#.to_string(),
        ),
    };
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        _ => "Not Found",
    };
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{json}",
        json.len()
    );
}

fn brokkr(url: &str, args: &[&str]) -> (Output, String, String, Duration) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brokkr"));
    cmd.env_remove("BROKKR_BROKER_URL")
        .env_remove("BROKKR_PAK")
        .env("HOME", "/nonexistent-brokkr-home")
        .args(["--broker-url", url, "--pak", "brokkr_test"])
        .args(args);
    let start = Instant::now();
    let output = cmd.output().expect("failed to spawn brokkr");
    let elapsed = start.elapsed();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (output, stdout, stderr, elapsed)
}

#[test]
fn stack_status_wait_exits_124_when_the_timeout_ends_first() {
    let url = fake_broker();
    let (output, stdout, stderr, elapsed) = brokkr(
        &url,
        &[
            "stack",
            "status",
            "web",
            "--wait",
            "--timeout",
            "2",
            "--interval",
            "1",
        ],
    );
    assert_eq!(output.status.code(), Some(124), "{stdout}\n{stderr}");
    assert!(
        stderr.starts_with(
            "error: timed out after 2 seconds: stack \"web\" is not healthy at revision 1."
        ),
        "{stderr}"
    );
    assert_eq!(stderr.matches("error:").count(), 1, "{stderr}");
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}

#[test]
fn stack_delete_wait_exits_124_when_the_timeout_ends_first() {
    let url = fake_broker();
    let (output, stdout, stderr, elapsed) = brokkr(
        &url,
        &[
            "stack",
            "delete",
            "web",
            "--wait",
            "--timeout",
            "2",
            "--interval",
            "1",
        ],
    );
    assert_eq!(output.status.code(), Some(124), "{stdout}\n{stderr}");
    assert!(stdout.contains("waiting for: prod-1"), "{stdout}");
    assert_eq!(
        stderr,
        "error: timed out after 2 s. No removal report from: prod-1\n"
    );
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}
