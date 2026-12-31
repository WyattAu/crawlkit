//! Post-run bus signal (SIGNAL-STANDARD SIG-4, SIG-5, SIG-7): one
//! `data.crawlkit.run` event per completed crawl, payload = the run
//! summary wrapped in the estate.data envelope.
//!
//! Best-effort by contract: `EVENTBUSD_URL` unset means file-only (the
//! crawl-results.json + run-trace.json on disk are the record); a failed
//! POST logs loudly and never fails the crawl. Page-level records stay
//! in the spool/database - the bus carries the rollup only (SIG-7).

/// Build the estate.data envelope for one completed run.
#[cfg(feature = "full")]
pub(crate) fn run_envelope(summary: &serde_json::Value, updated_at: &str) -> serde_json::Value {
    serde_json::json!({
        "fmt": "estate.data",
        "ver": 1,
        "kind": "crawlkit.run",
        "updated_at": updated_at,
        "data": summary,
    })
}

/// Publish the run rollup onto `data.crawlkit.run` (SIG-7: batch-only).
#[cfg(feature = "full")]
pub(crate) async fn emit(summary: serde_json::Value) {
    let url = match std::env::var("EVENTBUSD_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            tracing::debug!("EVENTBUSD_URL unset; run signal stays file-only");
            return;
        }
    };
    let envelope = run_envelope(&summary, &chrono::Utc::now().to_rfc3339());
    // estate-keys pattern: raw token file (0600) preferred, inline env
    // as fallback. The token is never logged.
    let token = std::env::var("EVENTBUS_TOKEN_FILE")
        .ok()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("EVENTBUS_TOKEN")
                .ok()
                .filter(|s| !s.is_empty())
        });

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!(
            "{}/publish/data.crawlkit.run",
            url.trim_end_matches('/')
        ))
        .timeout(std::time::Duration::from_secs(10))
        .json(&envelope);
    if let Some(tok) = token {
        req = req.bearer_auth(tok);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::info!("run signal published onto data.crawlkit.run");
        }
        Ok(resp) => tracing::warn!(
            "run signal rejected: {} (summary file remains the record)",
            resp.status()
        ),
        Err(e) => {
            tracing::warn!("run signal publish failed: {e} (summary file remains the record)")
        }
    }
}

#[cfg(all(test, feature = "full"))]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Raw HTTP stub: one request, captured, 200 answered. No HTTP
    /// server dependency needed for one assert.
    fn stub_once() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured2 = captured.clone();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let mut raw = String::new();
                if let Ok(n) = sock.read(&mut buf) {
                    raw = String::from_utf8_lossy(&buf[..n]).to_string();
                }
                captured2.lock().expect("lock").push(raw);
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                let _ = sock.flush();
            }
        });
        (format!("http://{addr}"), captured)
    }

    #[tokio::test]
    async fn publishes_envelope_onto_topic_with_token() {
        let (url, captured) = stub_once();
        // SAFETY of env in tests: single-threaded test binary ordering is
        // not guaranteed; use distinct keys where possible. These keys are
        // only read inside emit().
        std::env::set_var("EVENTBUSD_URL", &url);
        std::env::set_var("EVENTBUS_TOKEN", "test-token-123");

        let summary = serde_json::json!({
            "crawl_id": "c-42", "pages_crawled": 10, "total_issues": 2,
        });
        emit(summary).await;

        let raw = captured.lock().expect("lock").pop().expect("one request");
        assert!(raw.starts_with("POST /publish/data.crawlkit.run"), "{raw}");
        assert!(raw.contains("Bearer test-token-123"), "token header");
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
        let env: serde_json::Value = serde_json::from_str(body.trim())
            .unwrap_or_else(|e| panic!("body not json: {e}: {body}"));
        assert_eq!(env["fmt"], "estate.data");
        assert_eq!(env["kind"], "crawlkit.run");
        assert_eq!(env["data"]["crawl_id"], "c-42");
    }

    #[test]
    fn envelope_shape() {
        let env = run_envelope(&serde_json::json!({"a": 1}), "2026-12-31T00:00:00Z");
        assert_eq!(env["fmt"], "estate.data");
        assert_eq!(env["ver"], 1);
        assert_eq!(env["kind"], "crawlkit.run");
        assert!(env["data"]["a"] == 1);
    }
}
