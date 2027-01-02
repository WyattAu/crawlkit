//! Post-run bus signals (SIGNAL-STANDARD SIG-2..SIG-5, SIG-7).
//!
//! Two envelopes leave a completed crawl:
//! - `crawlkit.run` on `data.crawlkit.run`: the run rollup summary.
//! - `crawlkit.raw.manifest` on `data.crawlkit.batch`: the batch manifest
//!   for the page-level spool (`pages.jsonl` + sibling manifest in the run
//!   output dir). Page records stay on disk; the bus carries the manifest
//!   only (SIG-7 volume tiering).
//!
//! Best-effort by contract: `EVENTBUSD_URL` unset means file-only (the
//! crawl-results.json + run-trace.json + pages spool on disk are the
//! record); a failed POST logs loudly and never fails the crawl (SIG-5).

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

/// Normalize one stored page into the spool record shape (SIG-6).
#[cfg(feature = "full")]
pub(crate) fn page_record(
    crawl_id: &str,
    page: &crawlkit_engine::storage::PageData,
) -> serde_json::Value {
    serde_json::json!({
        "crawl_id": crawl_id,
        "source": "crawlkit",
        "url": page.url.as_str(),
        "final_url": page.final_url.as_str(),
        "status_code": page.status_code,
        "title": page.title,
        "canonical_url": page.canonical_url.as_ref().map(|u| u.as_str()),
        "word_count": page.word_count,
        "load_time_ms": page.load_time_ms,
        "body_size": page.body_size,
        "fetched_at": page.fetched_at.to_rfc3339(),
        "has_structured_data": page.has_structured_data,
        "h1_count": page.h1_count,
        "heading_count": page.heading_count,
        "images_total": page.images_total,
        "images_missing_alt": page.images_missing_alt,
        "cwv_lcp": page.cwv_lcp,
        "cwv_cls": page.cwv_cls,
        "cwv_inp": page.cwv_inp,
    })
}

/// Write the page-level spool + manifest envelope (SIG-2, SIG-3, SIG-7).
/// Returns the manifest envelope to publish on `data.crawlkit.batch`, or
/// `None` when the run stored no pages. A crashed run leaves no manifest.
#[cfg(feature = "full")]
pub(crate) fn write_pages_batch(
    output_dir: &std::path::Path,
    crawl_id: &str,
    pages: &[crawlkit_engine::storage::PageData],
    as_of: &str,
) -> Result<Option<serde_json::Value>, Box<dyn std::error::Error>> {
    if pages.is_empty() {
        return Ok(None);
    }
    let spool = output_dir.join("pages.jsonl");
    let mut body = String::new();
    for page in pages {
        body.push_str(&serde_json::to_string(&page_record(crawl_id, page))?);
        body.push('\n');
    }
    std::fs::write(&spool, body)?;
    let digest = {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(&spool)?;
        let hash = Sha256::digest(&bytes);
        hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let manifest = estate_data_kit::manifest::BatchManifest {
        file: "pages.jsonl".to_string(),
        records: pages.len() as i64,
        sha256: digest,
        as_of: as_of.to_string(),
        producer: "crawlkit".to_string(),
        registry: None,
        notes: format!("crawl {crawl_id}: page records stay in pages.jsonl (SIG-7)"),
    };
    estate_data_kit::manifest::write_manifest(&spool, "crawlkit.raw.manifest", &manifest)?;
    Ok(Some(serde_json::json!({
        "fmt": "estate.data",
        "ver": 1,
        "kind": "crawlkit.raw.manifest",
        "updated_at": as_of,
        "data": manifest,
    })))
}

/// Best-effort POST of one envelope onto `topic` (SIG-4, SIG-5).
#[cfg(feature = "full")]
async fn post(topic: &str, envelope: &serde_json::Value) {
    let url = match std::env::var("EVENTBUSD_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            tracing::debug!("EVENTBUSD_URL unset; {topic} signal stays file-only");
            return;
        }
    };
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
        .post(format!("{}/publish/{topic}", url.trim_end_matches('/')))
        .timeout(std::time::Duration::from_secs(10))
        .json(envelope);
    if let Some(tok) = token {
        req = req.bearer_auth(tok);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::info!("signal published onto {topic}");
        }
        Ok(resp) => tracing::warn!(
            "signal rejected on {topic}: {} (files remain the record)",
            resp.status()
        ),
        Err(e) => {
            tracing::warn!("signal publish failed on {topic}: {e} (files remain the record)")
        }
    }
}

/// Publish the run rollup onto `data.crawlkit.run` (SIG-7: batch-only).
#[cfg(feature = "full")]
pub(crate) async fn emit(summary: serde_json::Value) {
    let envelope = run_envelope(&summary, &chrono::Utc::now().to_rfc3339());
    post("data.crawlkit.run", &envelope).await;
}

/// Publish the page-batch manifest onto `data.crawlkit.batch` (SIG-4/7).
#[cfg(feature = "full")]
pub(crate) async fn emit_batch(envelope: serde_json::Value) {
    post("data.crawlkit.batch", &envelope).await;
}

#[cfg(all(test, feature = "full"))]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Raw HTTP stub: `n` requests captured, 200 answered. No HTTP
    /// server dependency needed for these asserts.
    fn stub_n(n: usize) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured2 = captured.clone();
        std::thread::spawn(move || {
            for _ in 0..n {
                if let Ok((mut sock, _)) = listener.accept() {
                    let mut buf = [0u8; 8192];
                    let mut raw = String::new();
                    if let Ok(read) = sock.read(&mut buf) {
                        raw = String::from_utf8_lossy(&buf[..read]).to_string();
                    }
                    captured2.lock().expect("lock").push(raw);
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    let _ = sock.flush();
                }
            }
        });
        (format!("http://{addr}"), captured)
    }

    #[tokio::test]
    async fn publishes_envelope_onto_topic_with_token() {
        let (url, captured) = stub_n(2);
        // SAFETY of env in tests: single-threaded test binary ordering is
        // not guaranteed; use distinct keys where possible. These keys are
        // only read inside emit().
        std::env::set_var("EVENTBUSD_URL", &url);
        std::env::set_var("EVENTBUS_TOKEN", "test-token-123");

        let summary = serde_json::json!({
            "crawl_id": "c-42", "pages_crawled": 10, "total_issues": 2,
        });
        emit(summary).await;
        emit_batch(serde_json::json!({
            "fmt": "estate.data", "ver": 1, "kind": "crawlkit.raw.manifest",
            "updated_at": "2027-01-02T00:00:00Z",
            "data": {"file": "pages.jsonl", "records": 2},
        }))
        .await;

        let reqs = captured.lock().expect("lock").clone();
        assert_eq!(reqs.len(), 2, "run + batch requests");
        let raw = &reqs[0];
        assert!(raw.starts_with("POST /publish/data.crawlkit.run"), "{raw}");
        assert!(raw.contains("Bearer test-token-123"), "token header");
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
        let env: serde_json::Value = serde_json::from_str(body.trim())
            .unwrap_or_else(|e| panic!("body not json: {e}: {body}"));
        assert_eq!(env["fmt"], "estate.data");
        assert_eq!(env["kind"], "crawlkit.run");
        assert_eq!(env["data"]["crawl_id"], "c-42");
        let batch = &reqs[1];
        assert!(
            batch.starts_with("POST /publish/data.crawlkit.batch"),
            "{batch}"
        );
        assert!(batch.contains("Bearer test-token-123"), "token header");
    }

    #[test]
    fn envelope_shape() {
        let env = run_envelope(&serde_json::json!({"a": 1}), "2026-12-31T00:00:00Z");
        assert_eq!(env["fmt"], "estate.data");
        assert_eq!(env["ver"], 1);
        assert_eq!(env["kind"], "crawlkit.run");
        assert!(env["data"]["a"] == 1);
    }

    #[test]
    fn pages_batch_spools_records_and_manifest_envelope() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut a = crawlkit_engine::storage::PageData::default();
        a.url = url::Url::parse("https://example.com/a").expect("url");
        a.final_url = a.url.clone();
        a.title = Some("A".into());
        a.h1_count = Some(1);
        let mut b = crawlkit_engine::storage::PageData::default();
        b.url = url::Url::parse("https://example.com/b").expect("url");
        b.final_url = b.url.clone();
        b.status_code = 404;
        let env = write_pages_batch(dir.path(), "c-9", &[a, b], "2027-01-02T00:00:00Z")
            .expect("write")
            .expect("some pages");
        assert_eq!(env["fmt"], "estate.data");
        assert_eq!(env["ver"], 1);
        assert_eq!(env["kind"], "crawlkit.raw.manifest");
        assert_eq!(env["data"]["file"], "pages.jsonl");
        assert_eq!(env["data"]["records"], 2);
        assert_eq!(env["data"]["producer"], "crawlkit");
        // page payloads stay on disk: the envelope carries the manifest only
        assert!(env["data"].get("url").is_none());
        let spool = dir.path().join("pages.jsonl");
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&spool)
            .expect("read spool")
            .lines()
            .map(|l| serde_json::from_str(l).expect("json line"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["url"], "https://example.com/a");
        assert_eq!(lines[0]["source"], "crawlkit");
        assert_eq!(lines[0]["crawl_id"], "c-9");
        assert_eq!(lines[1]["status_code"], 404);
        let m = estate_data_kit::manifest::verify_manifest(&spool).expect("verify");
        assert_eq!(m.records, 2);
        assert_eq!(m.sha256, env["data"]["sha256"].as_str().expect("sha"));
    }

    #[test]
    fn empty_pages_writes_nothing() {
        let dir = tempfile::tempdir().expect("tmp");
        let env = write_pages_batch(dir.path(), "c-0", &[], "2027-01-02T00:00:00Z").expect("ok");
        assert!(env.is_none());
        assert!(!dir.path().join("pages.jsonl").exists());
        assert!(!dir.path().join("pages.jsonl.manifest.json").exists());
    }
}
