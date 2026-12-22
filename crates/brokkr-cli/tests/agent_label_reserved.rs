/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! `brokkr agent label <agent> run:abc` against a small fake broker that
//! refuses the label as the real broker does (BROKKR-T-0430, BROKKR-A-0014):
//! the command exits non-zero and prints the message of the broker.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;

const AGENT: &str = "2b0a1c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const MESSAGE: &str = "label `run:abc` uses the reserved key `run`: stacks and work orders can have it, agents cannot";

fn agents_json() -> String {
    format!(
        r#"[{{"id":"{AGENT}","created_at":"2026-12-22T10:00:00Z","updated_at":"2026-12-22T10:00:00Z",
"deleted_at":null,"name":"edge-1","cluster_name":"edge","last_heartbeat":null,"status":"ACTIVE",
"k8s_reachable":null,"k8s_api_latency_ms":null,"k8s_reported_at":null}}]"#
    )
}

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
    let (status, reason, json) = match (method, path) {
        ("GET", "/api/v1/agents") => (200, "OK", agents_json()),
        ("POST", p) if p == format!("/api/v1/agents/{AGENT}/labels") => (
            400,
            "Bad Request",
            format!(
                r#"{{"code":"reserved_label_key","message":"{MESSAGE}","details":{{"key":"run"}}}}"#
            ),
        ),
        _ => (
            404,
            "Not Found",
            r#"{"code":"not_found","message":"no such route"}"#.to_string(),
        ),
    };
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{json}",
        json.len()
    );
}

#[test]
fn agent_label_with_the_reserved_key_exits_non_zero_with_the_broker_message() {
    let url = fake_broker();
    let output = Command::new(env!("CARGO_BIN_EXE_brokkr"))
        .env_remove("BROKKR_BROKER_URL")
        .env_remove("BROKKR_PAK")
        .env("HOME", "/nonexistent-brokkr-home")
        .args(["--broker-url", &url, "--pak", "brokkr_test"])
        .args(["agent", "label", "edge-1", "run:abc"])
        .output()
        .expect("failed to spawn brokkr");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("400 reserved_label_key"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains(MESSAGE), "stderr: {stderr}");
    assert!(!stdout.contains("added label"), "stdout: {stdout}");
}
