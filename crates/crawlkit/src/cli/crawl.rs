use anyhow::{Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crawlkit_engine::analyzers::{post_crawl_analyzers, AnalyzerProfile};
use crawlkit_engine::crawl_engine::{CrawlEngine, CrawlEngineConfig};
use crawlkit_engine::playwright::{PlaywrightConfig, PlaywrightDetector, PlaywrightRenderer};
use crawlkit_engine::storage::{Severity, Storage};

use super::CrawlParams;

/// Execute a crawl with the given parameters.
pub async fn run(params: &CrawlParams) -> Result<()> {
    let run_started = std::time::Instant::now();
    let max_pages = params.max_pages.unwrap_or(100);
    let concurrency = params.concurrency.unwrap_or(8);

    let _root_span = tracing::info_span!(
        "crawl",
        target_url = %params.url,
        max_pages = max_pages,
        concurrency = concurrency,
        seed = params.seed.unwrap_or(0),
    )
    .entered();

    tracing::info!(
        "Starting crawl of {} (max_pages={}, delay={}ms, concurrency={}, depth={}, js={}, allow_external={}, incremental={}, force={})",
        params.url,
        max_pages,
        params.delay.unwrap_or(100),
        concurrency,
        params.depth.map_or("none".to_string(), |d| d.to_string()),
        params.javascript,
        params.allow_external,
        params.incremental,
        params.force,
    );

    let pb = ProgressBar::new(max_pages as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{bar:40.cyan/blue}] {pos}/{len} pages ({eta} remaining) - {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("#>-"),
    );
    pb.set_message("Initializing...");

    let output_dir = params.output.clone().unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&output_dir).with_context(|| {
        format!(
            "Failed to create output directory: {}",
            output_dir.display()
        )
    })?;
    let db_path = output_dir.join("crawlkit.db");
    let storage = Storage::new(&db_path)
        .with_context(|| format!("Failed to open storage at {}", db_path.display()))?;

    let encryption = crawlkit_engine::EncryptionManager::new(crawlkit_engine::EncryptionConfig {
        enabled: params.encrypt,
        ..Default::default()
    });
    if params.encrypt {
        encryption
            .initialize()
            .context("Failed to initialize encryption")?;
        tracing::info!("Encryption at rest enabled");
    }

    let audit_trail = crawlkit_engine::AuditTrail::new();
    let audit_enabled = params
        .feature_flags
        .get(crawlkit_engine::feature_flags::FLAG_AUDIT_TRAIL);
    if audit_enabled {
        audit_trail.record(
            crawlkit_engine::AuditEventType::CrawlStarted,
            "cli",
            &format!("Crawl started for {}", params.url),
        );
    }

    tracing::info!(
        "Feature flags: ai_analyzers={}, wasm_analyzers={}, js_rendering={}, audit_trail={}, observability={}, rum_integration={}, backlink_analysis={}",
        params.feature_flags.get(crawlkit_engine::FLAG_AI_ANALYZERS),
        params.feature_flags.get(crawlkit_engine::FLAG_WASM_ANALYZERS),
        params.feature_flags.get(crawlkit_engine::FLAG_JS_RENDERING),
        audit_enabled,
        params.feature_flags.get(crawlkit_engine::feature_flags::FLAG_OBSERVABILITY),
        params.feature_flags.get(crawlkit_engine::feature_flags::FLAG_RUM_INTEGRATION),
        params.feature_flags.get(crawlkit_engine::feature_flags::FLAG_BACKLINK_ANALYSIS),
    );

    let js_renderer: Option<Arc<dyn crawlkit_engine::crawl_engine::JsRenderer>> =
        if params.javascript {
            let playwright_detector = PlaywrightDetector::detect();
            if playwright_detector.is_available() {
                tracing::info!("Playwright detected: JS rendering enabled");
                let renderer = PlaywrightRenderer::new(PlaywrightConfig {
                    enabled: true,
                    timeout: std::time::Duration::from_secs(30),
                    max_memory_per_context: 512 * 1024 * 1024,
                    max_cpu_seconds: 30,
                    max_concurrent: 5,
                    headless: true,
                    ..Default::default()
                });
                Some(Arc::new(PlaywrightJsRenderer(renderer)))
            } else if let Some(chrome) = crawlkit_engine::chrome_cli::ChromeCliRenderer::detect() {
                // Chrome is present but Playwright's `require` does not resolve.
                // A direct Chrome render still produces the post-JS DOM, which is
                // what the raw-versus-rendered analyzer compares. It cannot observe
                // console output or client-side errors, and those analyzers stay
                // silent rather than reporting on a signal nobody collected.
                tracing::info!(
                    "Rendering via Chrome at {} (Playwright module not resolvable, so \
                     console and client-side error capture is unavailable)",
                    chrome.binary().display()
                );
                Some(Arc::new(chrome))
            } else {
                // Reaching here means neither a usable Playwright module nor a
                // Chrome binary was found, so both remedies are named.
                tracing::warn!(
                    "JavaScript rendering unavailable: neither a resolvable `playwright` \
                     module nor a Chrome/Chromium binary was found. Install one of: \
                     `npm install playwright` (then run crawlkit from that directory, or \
                     set NODE_PATH to the global root), or install Chrome/Chromium."
                );
                None
            }
        } else {
            None
        };

    let plugin_dirs = match &params.plugins {
        Some(dirs) => dirs.clone(),
        None => crawlkit_engine::plugin_runtime::default_plugin_dirs(),
    };

    // In monitoring mode, resolve the previous crawl ID from storage before
    // starting the new crawl (storage will overwrite the crawl row).
    let previous_crawl_id_for_monitoring = if params.monitor {
        storage.get_latest_crawl_id().ok().flatten()
    } else {
        None
    };

    let analyzer_profile = AnalyzerProfile::parse(&params.analyzer_profile).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown analyzer profile '{}'; expected full, core, standard, or deep",
            params.analyzer_profile
        )
    })?;
    if analyzer_profile != AnalyzerProfile::default() {
        tracing::info!(
            profile = analyzer_profile.as_str(),
            "Using analyzer profile"
        );
    }

    let crawl_config = crawlkit_engine::CrawlConfig {
        respect_robots_txt: params.respect_robots.unwrap_or(true),
        max_time: params.max_time_secs.map(std::time::Duration::from_secs),
        max_depth: params.depth,
        request_delay: std::time::Duration::from_millis(params.delay.unwrap_or(100)),
        max_pages,
        concurrency,
        llm: crawlkit_engine::llm_analyzer::LlmConfig {
            enabled: params.llm,
            ..Default::default()
        },
        ..Default::default()
    };

    let engine_config = CrawlEngineConfig {
        crawl_config: crawl_config.clone(),
        feature_flags: params.feature_flags.clone(),
        enable_js_rendering: params.javascript,
        js_renderer,
        allow_external: params.allow_external,
        include_patterns: params.include.clone(),
        exclude_patterns: params.exclude.clone(),
        seed: params.seed,
        tenant_id: params.tenant.clone(),
        user_agent: params.user_agent.clone(),
        encryption: if params.encrypt {
            Some(encryption.clone())
        } else {
            None
        },
        timeout_secs: Some(params.timeout.unwrap_or(30)),
        delay_ms: Some(params.delay.unwrap_or(100)),
        concurrency: Some(concurrency),
        incremental: params.incremental,
        force: params.force,
        allow_http: params.allow_private,
        plugin_dirs,
        post_crawl_analyzers: post_crawl_analyzers::build_post_crawl_registry(&crawl_config),
        queue: None,
        crux_api_key: std::env::var("CRUX_API_KEY").ok().filter(|k| !k.is_empty()),
        previous_crawl_id: previous_crawl_id_for_monitoring,
        alert_threshold: params.alert_threshold,
        distributed_mode: false,
        partition_strategy: None,
        instance_id: None,
        instance_count: None,
        analyzer_profile,
        custom_analyzers: None,
        allow_private: params.allow_private,
        render_budget: if params.render_max.is_some() || params.render_timeout.is_some() {
            Some(std::sync::Arc::new(
                crawlkit_engine::render_budget::RenderBudget::new(
                    params.render_max,
                    params.render_timeout.map(std::time::Duration::from_secs),
                ),
            ))
        } else {
            None
        },
    };

    let engine = CrawlEngine::new(engine_config, storage);

    let pb_clone = pb.clone();
    let result = engine
        .run_with_callback(
            &params.url,
            Some(Arc::new(move |_url, _page_id, _findings| {
                pb_clone.inc(1);
            })),
        )
        .await?;

    // Report crawl metrics to Sentry
    sentry::configure_scope(|scope| {
        scope.set_tag("crawl.url", &params.url);
        scope.set_tag("crawl.pages_crawled", result.pages_crawled);
        scope.set_tag("crawl.issues_found", result.issues_found);
        scope.set_tag("crawl.pages_failed", result.metrics.pages_failed);
    });

    if result.metrics.pages_failed > 0 {
        sentry::capture_message(
            &format!(
                "Crawl completed with {} failures out of {} pages: {}",
                result.metrics.pages_failed, result.pages_crawled, params.url
            ),
            sentry::Level::Warning,
        );
    }

    // Before the summary lines: storage is the authoritative source for the
    // defect/measurement split, and post-crawl persistence has not run until
    // this call returns. Reporting `result.issues_found` here instead would
    // undercount by exactly the cross-page findings just persisted.
    let (defects, measurements) = write_output(&engine, &result, params, &output_dir, run_started)?;

    pb.finish_with_message(format!(
        "Crawl complete: {} pages crawled, {} stored, {} issues, {} measurements, {} external skipped, {} blocked by robots.txt, {} duplicate content, {} unchanged, {} modified, {} new",
        result.pages_crawled, result.pages_stored, defects, measurements, result.skipped_external, result.skipped_robots, result.skipped_duplicate, result.pages_unchanged, result.pages_modified, result.pages_new
    ));

    if audit_enabled {
        audit_trail.record(
            crawlkit_engine::AuditEventType::CrawlCompleted,
            "cli",
            &format!(
                "Crawl completed: {} pages crawled, {} stored, {} issues",
                result.pages_crawled, result.pages_stored, defects
            ),
        );
    }

    log_metrics(&result);
    export_metrics(&result, params)?;
    check_alerts(&result, &output_dir)?;

    if let Some(ref monitoring) = result.monitoring {
        report_monitoring(monitoring, &output_dir)?;
    }

    tracing::info!(
        "Crawl complete: {} pages crawled, {} stored, {} issues, {} measurements, {} external skipped, {} blocked by robots.txt. Database: {}",
        result.pages_crawled,
        result.pages_stored,
        defects,
        measurements,
        result.skipped_external,
        result.skipped_robots,
        db_path.display()
    );
    Ok(())
}

fn log_metrics(result: &crawlkit_engine::crawl_engine::CrawlOutput) {
    let avg_fetch_ms = if result.metrics.pages_crawled > 0 {
        result.metrics.fetch_time_us as f64 / result.metrics.pages_crawled as f64 / 1000.0
    } else {
        0.0
    };
    let avg_analysis_ms = if result.metrics.pages_crawled > 0 {
        result.metrics.analysis_time_us as f64 / result.metrics.pages_crawled as f64 / 1000.0
    } else {
        0.0
    };
    tracing::info!(
        "Metrics: {:.2} pages/sec, avg fetch {:.2}ms, avg analysis {:.2}ms, {} bytes fetched, {} failures",
        result.metrics.pages_crawled as f64 / result.elapsed.as_secs_f64().max(0.001),
        avg_fetch_ms,
        avg_analysis_ms,
        result.metrics.bytes_fetched,
        result.metrics.pages_failed,
    );
}

fn export_metrics(
    result: &crawlkit_engine::crawl_engine::CrawlOutput,
    params: &CrawlParams,
) -> Result<()> {
    if let Some(metrics_path) = &params.metrics_json {
        std::fs::write(metrics_path, serde_json::to_string_pretty(&result.metrics)?)?;
        tracing::info!("Wrote metrics to {}", metrics_path.display());
    }
    Ok(())
}

fn check_alerts(
    result: &crawlkit_engine::crawl_engine::CrawlOutput,
    output_dir: &std::path::Path,
) -> Result<()> {
    use crawlkit_engine::advanced_features::{AlertManager, AlertOperator};

    let alert_manager = AlertManager::new();
    alert_manager.add_alert(crawlkit_engine::advanced_features::Alert {
        id: "high_error_rate".to_string(),
        name: "High Error Rate".to_string(),
        description: "Error rate exceeds 10% threshold".to_string(),
        severity: Severity::Warning,
        metric: "error_rate".to_string(),
        threshold: 0.1,
        operator: AlertOperator::GreaterThan,
        enabled: true,
    });

    let avg_fetch_ms = if result.metrics.pages_crawled > 0 {
        result.metrics.fetch_time_us as f64 / result.metrics.pages_crawled as f64 / 1000.0
    } else {
        0.0
    };

    let mut metrics_map = HashMap::new();
    metrics_map.insert("pages_crawled".to_string(), result.pages_crawled as f64);
    metrics_map.insert(
        "pages_failed".to_string(),
        result.metrics.pages_failed as f64,
    );
    metrics_map.insert(
        "error_rate".to_string(),
        result.metrics.pages_failed as f64 / (result.pages_crawled.max(1) as f64),
    );
    metrics_map.insert("avg_fetch_time_ms".to_string(), avg_fetch_ms);
    let triggered_alerts = alert_manager.check_alerts(&metrics_map);
    if !triggered_alerts.is_empty() {
        for alert in &triggered_alerts {
            tracing::warn!("Alert triggered: {} - {}", alert.name, alert.description);
        }
    }
    let alerts_json_path = output_dir.join("alerts.json");
    std::fs::write(
        &alerts_json_path,
        serde_json::to_string_pretty(&triggered_alerts)?,
    )?;
    tracing::info!("Wrote alerts to {}", alerts_json_path.display());
    Ok(())
}

fn write_output(
    engine: &CrawlEngine,
    result: &crawlkit_engine::crawl_engine::CrawlOutput,
    params: &CrawlParams,
    output_dir: &std::path::Path,
    run_started: std::time::Instant,
) -> Result<(usize, usize)> {
    let mut trace_stages: Vec<(String, std::time::Instant, chrono::DateTime<chrono::Utc>)> =
        Vec::new();
    // The crawl stage closed when the engine returned; everything below
    // is persistence, timed from run start. Each entry keeps its
    // completion Instant (monotonic) for duration math, plus the
    // RFC3339 stamp for the emitted trace.
    trace_stages.push((
        "crawl".into(),
        std::time::Instant::now(),
        chrono::Utc::now(),
    ));
    let mut split = (0, 0);
    if params.format == "json" || params.format == "all" {
        // `crawl-results.json` is written at the end of this block, not here: its
        // issue totals must reflect post-crawl persistence and the
        // defect/measurement split, neither of which has happened yet.

        let metrics_path = output_dir.join("metrics.json");
        std::fs::write(
            &metrics_path,
            serde_json::to_string_pretty(&result.metrics)?,
        )?;
        tracing::info!("Wrote metrics to {}", metrics_path.display());

        tracing::info!("Running post-crawl analysis...");
        let post_analysis = crawlkit_engine::post_crawl::run_post_crawl_analysis(
            engine.storage(),
            &result.crawl_id,
        );
        tracing::info!(
            "Post-crawl analysis: {} pages analyzed, {} canonical issues, {} sitemap issues",
            post_analysis.stats.pages_analyzed,
            post_analysis.stats.canonical_mismatches,
            post_analysis.stats.sitemap_issues,
        );

        // Gated on either source being non-empty, not just this one. The two
        // cross-page systems are independent: the registry's 20 analyzers and
        // `run_post_crawl_analysis`'s canonical/sitemap checks share no code
        // path. Gating on one of them silently discarded the other's results —
        // a crawl where `run_post_crawl_analysis` found nothing lost all 38
        // registry findings, and wrote no `post-crawl-findings.json` at all.
        if !post_analysis.findings.is_empty() || !result.cross_page_findings.is_empty() {
            // Persist cross-page findings alongside the single-page ones.
            //
            // They were previously written only to `post-crawl-findings.json`,
            // which made them invisible to every downstream surface: `report`
            // reported 2,035 issues for a crawl whose real total was 2,092,
            // and `compare`, `insights`, `trend`, `--monitor`, the dashboard
            // and the API could not see them at all. Orphan pages, broken
            // internal link chains and canonicals with no incoming links are
            // among the highest-value cross-page results, so losing them after
            // the crawl finished was a substantive gap.
            let storage = engine.storage();
            let crawl_id = result.crawl_id.clone();
            let tenant_id = params.tenant.clone();
            // Borrowed rather than cloned: `PostCrawlFinding` is not `Clone`.
            let post_findings = &post_analysis.findings;

            // Some codes are emitted by both a single-page analyzer and a
            // cross-page one. SITEMAP006 is the clearest case: the per-page
            // analyzer says "Non-canonical page with canonical tag" and the
            // cross-page analyzer says "Non-canonical page may be in sitemap",
            // so comparing titles alone does not catch the overlap. Matching on
            // the code as well does. Persisting both would double-count one
            // defect in every downstream total. Cross-page-only codes
            // (CANON005 and friends) are unaffected.
            // `IssueKindFilter::All`, not the defects-only default: this guard asks
            // "has this (page_id, code) already been recorded", which is a
            // question about storage, not about what the report should show.
            // Filtering to defects here would let a cross-page finding whose code
            // is a metric code be inserted a second time and counted twice.
            let mut existing: std::collections::HashSet<(String, String)> = storage
                .get_issues(
                    &crawl_id,
                    &crawlkit_engine::IssueFilter {
                        kind: crawlkit_engine::IssueKindFilter::All,
                        ..Default::default()
                    },
                )
                .unwrap_or_default()
                .into_iter()
                .map(|i| (i.page_id, i.code))
                .collect();

            let mut skipped_duplicates = 0usize;
            let mut issues: Vec<crawlkit_engine::Issue> = post_findings
                .iter()
                .filter_map(|f| {
                    // A cross-page finding may reference a URL outside the crawl
                    // (an external orphan, a sitemap URL never fetched). Those
                    // have no page row to attach to, so they stay file-only.
                    let page = storage
                        .get_page_equivalent(&crawl_id, &f.page_url)
                        .ok()
                        .flatten()?;
                    if existing.contains(&(page.id.clone(), f.code.clone())) {
                        skipped_duplicates += 1;
                        return None;
                    }
                    let key = (page.id.clone(), f.code.clone());
                    existing.insert(key);
                    Some(crawlkit_engine::Issue {
                        id: uuid::Uuid::new_v4().to_string(),
                        page_id: page.id,
                        category: f.category.clone(),
                        severity: f.severity,
                        code: f.code.clone(),
                        title: f.title.clone(),
                        description: f.description.clone(),
                        element: None,
                        recommendation: f.recommendation.clone(),
                        tenant_id: tenant_id.clone(),
                    })
                })
                .collect();

            // The registry's cross-page findings, which the engine computed and
            // previously discarded (only `.len()` was read). Twenty analyzers run
            // here — orphan pages, keyword cannibalization, link equity, redirect
            // chains, internal link balance, crawl quality, schema coverage,
            // heading structure, canonical consistency, overall health — and every
            // one of their results was thrown away at the end of the crawl.
            //
            // Same `(page_id, code)` guard as above, and `existing` has just been
            // updated with what was just accepted, so a code that both systems
            // emit for the same page is stored once rather than twice.
            let registry_total = result.cross_page_findings.len();
            let mut skipped_registry = 0usize;
            let mut skipped_registry_no_page = 0usize;
            for f in &result.cross_page_findings {
                let Some(page) = storage
                    .get_page_equivalent(&crawl_id, &f.url)
                    .ok()
                    .flatten()
                else {
                    skipped_registry_no_page += 1;
                    continue;
                };
                if !existing.insert((page.id.clone(), f.code.clone())) {
                    skipped_registry += 1;
                    continue;
                }
                issues.push(crawlkit_engine::Issue {
                    id: uuid::Uuid::new_v4().to_string(),
                    page_id: page.id,
                    category: f.category.clone(),
                    severity: f.severity,
                    code: f.code.clone(),
                    title: f.title.clone(),
                    description: f.description.clone(),
                    element: None,
                    recommendation: f.recommendation.clone(),
                    tenant_id: tenant_id.clone(),
                });
            }

            if !issues.is_empty() {
                match storage.insert_issues_batch(&issues) {
                    Ok(()) => tracing::info!(
                        "Persisted {} of {} cross-page findings ({} duplicates, {} duplicates of cross-page codes)",
                        issues.len(),
                        post_findings.len() + registry_total,
                        skipped_duplicates,
                        skipped_registry
                    ),
                    Err(e) => tracing::warn!("Failed to persist cross-page findings: {e}"),
                }
            }
            if skipped_registry_no_page > 0 {
                tracing::info!(
                    "{} cross-page findings referenced a URL with no stored page and were not persisted",
                    skipped_registry_no_page
                );
            }

            let post_findings_path = output_dir.join("post-crawl-findings.json"); // Both cross-page sources, one file. The registry's findings used to
                                                                                  // appear in neither this file nor the database.
            let findings_json: Vec<serde_json::Value> = post_findings
                .iter()
                .map(|f| {
                    // Canonical wire shape per docs/schema/findings.schema.json.
                    super::findings::post_crawl_finding_json(f)
                })
                .chain(
                    result
                        .cross_page_findings
                        .iter()
                        .map(|f| super::findings::finding_json(&f.url, f)),
                )
                .collect();
            std::fs::write(
                &post_findings_path,
                serde_json::to_string_pretty(&findings_json)?,
            )?;
            tracing::info!(
                "Wrote {} cross-page findings to {}",
                findings_json.len(),
                post_findings_path.display()
            );
            trace_stages.push((
                "post-findings".into(),
                std::time::Instant::now(),
                chrono::Utc::now(),
            ));

            // The eval-kit verdict set rides beside the findings: one
            // verdict per findings URL, gated, as an estate.data
            // envelope (docs/schema/verdicts.schema.json).
            let crawled: Vec<String> = result
                .cross_page_findings
                .iter()
                .map(|f| f.url.clone())
                .collect();
            let verdicts_envelope = crawlkit_engine::eval_edge::envelope_json(
                &crawled,
                &result.cross_page_findings,
                &chrono::Utc::now().to_rfc3339(),
            );
            let verdicts_path = output_dir.join("verdicts.json");
            std::fs::write(&verdicts_path, verdicts_envelope + "\n")?;
            tracing::info!("Wrote verdict envelope to {}", verdicts_path.display());
            trace_stages.push((
                "verdicts".into(),
                std::time::Instant::now(),
                chrono::Utc::now(),
            ));
        }

        // Measurements are excluded from `crawl-results.json`, the console
        // summary and every aggregate (that exclusion is the point of the split:
        // an issue count has to mean defects only). Writing them here, after
        // post-crawl persistence, is what keeps them from being lost — they are
        // still recorded, just under a name that says what they are.
        //
        // `crawl-results.json` deliberately stays a summary object; this is the
        // per-measurement record.
        let storage = engine.storage();
        let (defects, measurements) = storage.get_metric_split(&result.crawl_id)?;
        let page_metrics = storage.get_page_metrics(&result.crawl_id)?;
        let metrics_path = output_dir.join("page-metrics.json");
        std::fs::write(&metrics_path, serde_json::to_string_pretty(&page_metrics)?)?;
        trace_stages.push((
            "metrics".into(),
            std::time::Instant::now(),
            chrono::Utc::now(),
        ));
        tracing::info!(
            "Issues: {} defects. Measurements: {} (excluded from totals; in {})",
            defects,
            measurements,
            metrics_path.display()
        );

        // `--include-metrics` folds the counts back together for anyone who
        // wants the pre-split number. It changes reported counts only — the rows
        // were stored either way, so the flag cannot change what was analyzed.
        let json_path = output_dir.join("crawl-results.json");
        let mut summary = serde_json::json!({
            "crawl_id": result.crawl_id,
            "target_url": params.url,
            "max_pages": params.max_pages.unwrap_or(100),
            "pages_crawled": result.pages_crawled,
            "pages_stored": result.pages_stored,
            "total_issues": defects,
            "status": "completed",
            "seed": params.seed,
            "total_measurements": measurements,
            "measurements_excluded_from_totals": !params.include_metrics,
        });
        if params.include_metrics {
            summary["total_issues"] = serde_json::json!(defects + measurements);
        }
        std::fs::write(&json_path, serde_json::to_string_pretty(&summary)?)?;
        trace_stages.push((
            "summary".into(),
            std::time::Instant::now(),
            chrono::Utc::now(),
        ));

        // The run trace is the completion artifact (track D): written
        // last, it names every persistence stage the run performed
        // with wall-clock offsets — loop detectors read it instead of
        // inferring liveness from process lists.
        let stages = trace_stages
            .iter()
            .map(
                |(name, instant, at)| crawlkit_engine::run_trace::TraceStage {
                    name: name.clone(),
                    at: at.to_rfc3339(),
                    dur_ms: instant.duration_since(run_started).as_millis(),
                },
            )
            .collect::<Vec<_>>();
        let trace_path = output_dir.join("run-trace.json");
        std::fs::write(
            &trace_path,
            crawlkit_engine::run_trace::envelope_json(
                &result.crawl_id,
                &params.url,
                &stages,
                &chrono::Utc::now().to_rfc3339(),
            ) + "\n",
        )?;
        tracing::info!("Wrote run trace to {}", trace_path.display());
        // Page-level records: spool + manifest on disk, manifest-only batch
        // event on the bus (SIG-2, SIG-3, SIG-7). Best-effort: a spool
        // failure logs and never fails the crawl.
        #[cfg(feature = "full")]
        {
            let pages = storage
                .get_pages(&result.crawl_id, result.pages_stored.max(1))
                .unwrap_or_default();
            match super::run_signal::write_pages_batch(
                output_dir,
                &result.crawl_id,
                &pages,
                &chrono::Utc::now().to_rfc3339(),
            ) {
                Ok(Some(env)) => {
                    tracing::info!(
                        "Wrote {} page records to pages.jsonl (+ manifest)",
                        pages.len()
                    );
                    tokio::spawn(super::run_signal::emit_batch(env));
                }
                Ok(None) => {}
                Err(e) => tracing::warn!("pages batch not written: {e}"),
            }
        }
        // Fire-and-forget: write_output is sync; the runtime is live on
        // the crawl path, so the signal sends from a spawned task and
        // never blocks or fails the crawl (SIG-5).
        #[cfg(feature = "full")]
        tokio::spawn(super::run_signal::emit(summary.clone()));
        split = (defects, measurements);
    }
    Ok(split)
}

fn report_monitoring(
    result: &crawlkit_engine::monitoring::MonitoringResult,
    output_dir: &std::path::Path,
) -> Result<()> {
    let json_path = output_dir.join("monitoring.json");
    std::fs::write(&json_path, serde_json::to_string_pretty(result)?)?;

    if result.alert_triggered {
        tracing::warn!(
            "MONITORING ALERT: new={}, removed={}, changed={}, cwv_regressions={}",
            result.new_pages,
            result.removed_pages,
            result.changed_pages,
            result.cwv_regressions,
        );
    } else {
        tracing::info!(
            "Monitoring: new={}, removed={}, changed={}, cwv_regressions={} (below threshold)",
            result.new_pages,
            result.removed_pages,
            result.changed_pages,
            result.cwv_regressions,
        );
    }
    tracing::info!("Wrote monitoring results to {}", json_path.display());
    Ok(())
}

/// Wrapper to adapt `PlaywrightRenderer` to the `JsRenderer` trait.
struct PlaywrightJsRenderer(PlaywrightRenderer);

#[async_trait::async_trait]
impl crawlkit_engine::crawl_engine::JsRenderer for PlaywrightJsRenderer {
    fn is_available(&self) -> bool {
        self.0.is_available()
    }

    async fn render(&self, url: &str) -> Result<String, String> {
        self.0
            .render(url)
            .await
            .map(|r| r.html)
            .map_err(|e| e.to_string())
    }
}
