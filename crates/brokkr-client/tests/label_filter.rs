/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! The label filter of the list calls goes to the broker as a repeated
//! `label` query parameter (BROKKR-T-0426). A one-shot HTTP server records
//! the request line and answers an empty list; no broker runs.

use brokkr_client::BrokkrClient;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

/// Serve one request: give back its request line, answer `[]`.
fn one_request() -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut request_line = String::new();
        reader.read_line(&mut request_line).expect("read");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("header");
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        let mut stream = stream;
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n[]",
            )
            .expect("write");
        request_line
    });
    (url, handle)
}

fn client(url: &str) -> BrokkrClient {
    BrokkrClient::builder(url)
        .token("test")
        .max_retries(0)
        .build()
        .expect("client")
}

fn labels() -> Vec<String> {
    vec!["run:abc".to_string(), "env:ci".to_string()]
}

#[tokio::test]
async fn list_stacks_labeled_sends_each_label() {
    let (url, server) = one_request();
    let stacks = client(&url).list_stacks_labeled(&labels()).await.unwrap();
    assert!(stacks.is_empty());
    let line = server.join().unwrap();
    assert!(
        line.starts_with("GET /api/v1/stacks?label=run%3Aabc&label=env%3Aci "),
        "{line}"
    );
}

#[tokio::test]
async fn list_work_orders_labeled_sends_each_label() {
    let (url, server) = one_request();
    let orders = client(&url)
        .list_work_orders_labeled(&labels())
        .await
        .unwrap();
    assert!(orders.is_empty());
    let line = server.join().unwrap();
    assert!(
        line.starts_with("GET /api/v1/work-orders?label=run%3Aabc&label=env%3Aci "),
        "{line}"
    );
}

#[tokio::test]
async fn no_label_sends_no_query() {
    let (url, server) = one_request();
    client(&url).list_stacks_labeled(&[]).await.unwrap();
    let line = server.join().unwrap();
    assert!(line.starts_with("GET /api/v1/stacks HTTP/1.1"), "{line}");
}
