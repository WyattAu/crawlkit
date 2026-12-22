//! The eval-kit edge (ADR-0038 lane B, ADR-0040 consumer): crawl
//! analyzer findings fold into eval-kit verdicts, so site gates run
//! the same predicates clawdius's promote path uses - and a gate
//! failure names the failing pages as its fix line.
//!
//! Shape (REQ: one verdict per crawled page): a page with no findings
//! passes; a page with findings fails once, with the finding codes as
//! the fix evidence. The empty crawl set is not green (a gate with no
//! evidence does not pass), matching eval-kit's own semantics.

use eval_kit::verdict as ek;
use eval_kit::verdict::Verdict;

use crate::types::Finding;

/// Fold crawl findings against the crawled-url set into verdicts
/// (REQ: one verdict per crawled page, deterministic order).
///
/// - Pages with no findings produce a passing verdict (notes empty).
/// - Pages with findings produce a failing verdict whose notes carry
///   the finding codes in encounter order (the fix line).
/// - Findings for URLs outside `crawled_urls` are still reported (a
///   finding is evidence even when the page list is incomplete); they
///   append one failing verdict after the per-page verdicts.
#[must_use]
pub fn verdicts(crawled_urls: &[String], findings: &[Finding]) -> Vec<Verdict> {
    let mut verdicts = Vec::with_capacity(crawled_urls.len() + findings.len());
    for url in crawled_urls {
        let mut codes: Vec<&str> = Vec::new();
        for finding in findings {
            if finding.url == *url {
                codes.push(finding.code.as_str());
            }
        }
        verdicts.push(if codes.is_empty() {
            Verdict {
                case_id: url.clone(),
                passed: true,
                notes: String::new(),
            }
        } else {
            Verdict {
                case_id: url.clone(),
                passed: false,
                notes: codes.join(","),
            }
        });
    }
    let crawled: Vec<&String> = crawled_urls.iter().collect();
    for finding in findings {
        if !crawled.iter().any(|u| **u == finding.url) {
            verdicts.push(Verdict {
                case_id: format!("{}:{}", finding.code, finding.url),
                passed: false,
                notes: format!(
                    "{:?} {} (off-list url): {}",
                    finding.severity, finding.code, finding.recommendation
                ),
            });
        }
    }
    verdicts
}

/// The crawl gate: green only when every crawled page passed and no
/// off-list finding exists. Red carries the failed page ids as the fix
/// line (REQ: the gate failure names pages, not counts).
pub fn gate(verdicts: &[Verdict]) -> Result<ek::RunSummary, Vec<String>> {
    if ek::all_passed(verdicts) {
        Ok(ek::summarize(verdicts))
    } else {
        Err(ek::failed_case_ids(verdicts))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crawlkit_types::Finding;
    use eval_kit::verdict::all_passed;

    fn finding(code: &str, url: &str) -> Finding {
        Finding {
            severity: crawlkit_types::Severity::Error,
            category: crawlkit_types::IssueCategory::Seo,
            code: code.into(),
            title: "issue".into(),
            description: String::new(),
            url: url.into(),
            recommendation: "fix it".into(),
        }
    }

    /// REQ: clean pages pass; pages with findings fail with the codes
    /// as the fix line, in encounter order.
    #[test]
    fn verdicts_split_clean_from_failing_pages() {
        let crawled = vec![
            "https://a.example/".to_string(),
            "https://b.example/".to_string(),
        ];
        let findings = [
            finding("META001", "https://a.example/"),
            finding("SEC001", "https://a.example/"),
        ];
        let page_verdicts = verdicts(&crawled, &findings);
        assert_eq!(page_verdicts.len(), 2);
        let a = &page_verdicts[0];
        assert!(!a.passed);
        assert_eq!(a.notes, "META001,SEC001");
        assert!(page_verdicts[1].passed, "b has no findings");
    }

    /// REQ: the gate is green only when every page passed; red names
    /// the failing pages.
    #[test]
    fn gate_names_failing_pages() {
        let crawled = vec![
            "https://a.example/".to_string(),
            "https://b.example/".to_string(),
        ];
        let findings = [finding("SEC001", "https://a.example/")];
        let page_verdicts = verdicts(&crawled, &findings);
        let summary = gate(&page_verdicts).unwrap_err();
        assert_eq!(summary, ["https://a.example/"]);
        let clean = verdicts(&crawled, &[]);
        assert!(gate(&clean).is_ok());
        assert!(!all_passed(&verdicts(&[], &findings)), "no crawl, no pass");
    }

    /// REQ: off-list findings (evidence outside the crawled set) are
    /// reported, not silently dropped.
    #[test]
    fn off_list_findings_are_reported() {
        let crawled = vec!["https://a.example/".to_string()];
        let findings = [finding("HTTP005", "https://elsewhere.example/")];
        let page_verdicts = verdicts(&crawled, &findings);
        assert_eq!(page_verdicts.len(), 2, "page verdict + off-list verdict");
        assert!(!page_verdicts[1].passed);
        assert!(page_verdicts[1].case_id.contains("HTTP005"));
        assert!(page_verdicts[1].notes.contains("fix it"));
    }
}

/// Render the crawl verdict set as an estate.data v1 envelope
/// (`crawlkit.verdicts.v1`), deterministic given the same inputs.
/// `updated_at` is caller-supplied (the daemon/report owns the clock).
#[must_use]
pub fn envelope_json(
    crawled_urls: &[String],
    findings: &[crawlkit_types::Finding],
    updated_at: &str,
) -> String {
    let verdicts = verdicts(crawled_urls, findings);
    let summary = ek::summarize(&verdicts);
    let cases: Vec<serde_json::Value> = verdicts
        .iter()
        .map(|v| {
            serde_json::json!({
                "case_id": v.case_id,
                "passed": v.passed,
                "notes": v.notes,
            })
        })
        .collect();
    let envelope = serde_json::json!({
        "fmt": "estate.data",
        "ver": 1,
        "kind": VERDICTS_KIND,
        "updated_at": updated_at,
        "data": {
            "summary": {
                "cases": summary.cases,
                "passed": summary.passed,
                "pass_rate_permille": summary.pass_rate_permille,
            },
            "verdicts": cases,
        }
    });
    envelope.to_string()
}

/// The envelope kind for crawl verdict sets.
pub const VERDICTS_KIND: &str = "crawlkit.verdicts.v1";

#[cfg(test)]
mod envelope_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crawlkit_types::{IssueCategory, Severity};

    fn finding(code: &str, url: &str) -> crawlkit_types::Finding {
        crawlkit_types::Finding {
            severity: Severity::Error,
            category: IssueCategory::Seo,
            code: code.into(),
            title: "issue".into(),
            description: String::new(),
            url: url.into(),
            recommendation: "fix it".into(),
        }
    }

    /// The envelope parses as JSON with the estate.data shape and the
    /// crawlkit verdict kind.
    #[test]
    fn envelope_is_estate_data_and_parses() {
        let urls = vec!["https://a.example/".to_string()];
        let findings = [finding("SEC001", "https://a.example/")];
        let envelope = envelope_json(&urls, &findings, "2026-12-22T00:00:00Z");
        let parsed: serde_json::Value = serde_json::from_str(&envelope).expect("valid JSON");
        assert_eq!(parsed["fmt"], "estate.data");
        assert_eq!(parsed["ver"], 1);
        assert_eq!(parsed["kind"], "crawlkit.verdicts.v1");
        assert_eq!(parsed["data"]["summary"]["cases"], 1);
        assert_eq!(parsed["data"]["verdicts"][0]["passed"], false);
    }
}
