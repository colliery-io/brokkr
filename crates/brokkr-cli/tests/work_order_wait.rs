/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! `brokkr work-order wait` and `create --wait` against a small fake broker
//! (BROKKR-T-0423): the exit status of each end. The fake broker answers the
//! routes that the wait reads; the n-th status request gets the n-th status
//! of a script, and the last status after that.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const ID: &str = "7c1f4a52-9d3e-4b8a-a6f0-2e5d8c9b1a34";
const AGENT: &str = "2b0a1c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

fn work_order_json(status: &str) -> String {
    let claimed = if status == "PENDING" {
        "null".to_string()
    } else {
        format!("\"{AGENT}\"")
    };
    format!(
        r#"{{"id":"{ID}","created_at":"2026-12-21T10:00:00Z","updated_at":"2026-12-21T10:00:00Z",
"work_type":"custom","yaml_content":"kind: Job\n","status":"{status}","claimed_by":{claimed},
"claimed_at":null,"claim_timeout_seconds":3600,"max_retries":3,"retry_count":0,
"backoff_seconds":60,"next_retry_after":null,"last_error":null,"last_error_at":null,
"owner_generator_id":null}}"#
    )
}

fn log_json(success: bool) -> String {
    let message = if success {
        "Job default/load completed successfully."
    } else {
        "Job default/load ran and failed: BackoffLimitExceeded"
    };
    format!(
        r#"{{"id":"{ID}","work_type":"custom","created_at":"2026-12-21T10:00:00Z",
"claimed_at":"2026-12-21T10:00:10Z","completed_at":"2026-12-21T10:05:00Z",
"claimed_by":"{AGENT}","success":{success},"retries_attempted":0,
"result_message":"{message}","yaml_content":"kind: Job\n","owner_generator_id":null}}"#
    )
}

/// Start a fake broker on a free port. Returns its URL.
fn fake_broker(statuses: &'static [&'static str]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let polls = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            answer(stream, statuses, &polls);
        }
    });
    url
}

fn answer(stream: TcpStream, statuses: &[&str], polls: &AtomicUsize) {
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
    let (status, json) = match (method, path) {
        ("GET", "/api/v1/agents") | ("GET", "/api/v1/generators") => (200, "[]".to_string()),
        ("POST", "/api/v1/work-orders") => (201, work_order_json("PENDING")),
        ("GET", p) if p == format!("/api/v1/work-orders/{ID}") => {
            let n = polls.fetch_add(1, Ordering::SeqCst);
            (200, work_order_json(statuses[n.min(statuses.len() - 1)]))
        }
        ("GET", p) if p == format!("/api/v1/work-order-log/{ID}") => {
            let last = statuses[statuses.len() - 1];
            (200, log_json(last == "COMPLETED"))
        }
        _ => (
            404,
            r#"{"code":"not_found","message":"no such route"}"#.to_string(),
        ),
    };
    let reason = match status {
        200 => "OK",
        201 => "Created",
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
fn wait_exits_0_when_the_work_order_completes() {
    let url = fake_broker(&["PENDING", "CLAIMED", "CLAIMED", "COMPLETED"]);
    let (output, stdout, stderr, _) = brokkr(&url, &["work-order", "wait", ID, "--interval", "1"]);
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    for needle in [
        "PENDING: no agent has claimed the work order",
        &format!("CLAIMED: agent {AGENT} runs the work order"),
        "COMPLETED: the work order ended with success",
        "result: success",
        "message: Job default/load completed successfully.",
    ] {
        assert!(stdout.contains(needle), "missing {needle}: {stdout}");
    }
    // One line for CLAIMED, not one for each request.
    assert_eq!(stdout.matches("CLAIMED:").count(), 1, "{stdout}");
}

#[test]
fn wait_exits_1_and_prints_the_message_when_the_work_order_fails() {
    let url = fake_broker(&["CLAIMED", "FAILED"]);
    let (output, stdout, stderr, _) = brokkr(&url, &["work-order", "wait", ID, "--interval", "1"]);
    assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stdout.contains("result: failure"), "{stdout}");
    assert!(
        stderr.contains(&format!(
            "error: work order {ID} ended with a failure: Job default/load ran and failed: \
             BackoffLimitExceeded"
        )),
        "{stderr}"
    );
}

#[test]
fn wait_exits_124_when_the_time_limit_ends_first() {
    let url = fake_broker(&["CLAIMED"]);
    let (output, stdout, stderr, elapsed) = brokkr(
        &url,
        &[
            "work-order",
            "wait",
            ID,
            "--timeout",
            "2",
            "--interval",
            "1",
        ],
    );
    assert_eq!(output.status.code(), Some(124), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the time limit of 2 seconds ended")
            && stderr.contains("Its last status is CLAIMED.")
            && stderr.contains(&format!("To wait again, run: brokkr work-order wait {ID}")),
        "{stderr}"
    );
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}

#[test]
fn create_with_wait_prints_the_id_then_waits() {
    let dir = tempfile::tempdir().unwrap();
    let job = dir.path().join("job.yaml");
    std::fs::write(&job, "kind: Job\n").unwrap();
    let url = fake_broker(&["CLAIMED", "COMPLETED"]);
    let (output, stdout, stderr, _) = brokkr(
        &url,
        &[
            "work-order",
            "create",
            "-f",
            job.to_str().unwrap(),
            "--label",
            "env:test",
            "--wait",
            "--interval",
            "1",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    let created = stdout
        .find(&format!("created work order {ID}"))
        .expect(&stdout);
    let waiting = stdout.find("waiting for work order").expect(&stdout);
    let ended = stdout
        .find("COMPLETED: the work order ended")
        .expect(&stdout);
    assert!(created < waiting && waiting < ended, "{stdout}");
}

#[test]
fn create_takes_the_wait_flags_only_with_wait() {
    for flag in [["--timeout", "60"], ["--interval", "10"]] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_brokkr"));
        cmd.args([
            "work-order",
            "create",
            "-f",
            "job.yaml",
            "--label",
            "env:test",
        ])
        .args(flag);
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{flag:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("--wait"), "{stderr}");
    }
}

#[test]
fn wait_refuses_an_interval_of_zero() {
    let output = Command::new(env!("CARGO_BIN_EXE_brokkr"))
        .args(["work-order", "wait", ID, "--interval", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn wait_help_documents_the_exit_status() {
    let output = Command::new(env!("CARGO_BIN_EXE_brokkr"))
        .args(["work-order", "wait", "--help"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    for needle in ["--timeout", "--interval", "124", "COMPLETED", "FAILED"] {
        assert!(stdout.contains(needle), "missing {needle}: {stdout}");
    }
}
