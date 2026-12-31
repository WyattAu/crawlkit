//! Run traces (track D, 2026-12-27): every crawl run emits an
//! estate.data envelope recording its persistence stages — when each
//! completed and how long the stage took — so loop pathologies
//! (spinning, vacuous gates, missing completion) are detectable from
//! data instead of anecdotes. Completion is proven by the artifact:
//! a run whose trace names fewer stages than the run performed is
//! itself a defect (inc-setsid-relative-cd class, made structural).
//!
//! Schema: docs/schema/run-trace.schema.json. Kind:
//! [`RUN_TRACE_KIND`].

/// Parse a run-trace envelope's JSON into its stages, validating the
/// kind. The consumer side of [`envelope_json`]: supervisors and
/// humans feed emitted traces back through here, then [`detect`].
///
/// # Errors
///
/// Returns the serde or kind-mismatch message when `raw` is not a
/// valid `RUN_TRACE_KIND` envelope.
pub fn parse_envelope(raw: &str) -> Result<Vec<TraceStage>, String> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        kind: String,
        data: Stages,
    }
    #[derive(serde::Deserialize)]
    struct Stages {
        stages: Vec<TraceStage>,
    }
    let env: Envelope =
        serde_json::from_str(raw).map_err(|e| format!("not a valid run-trace envelope: {e}"))?;
    if env.kind != RUN_TRACE_KIND {
        return Err(format!(
            "kind mismatch: expected {RUN_TRACE_KIND}, got {}",
            env.kind
        ));
    }
    Ok(env.data.stages)
}

/// The envelope kind for crawl run traces.
pub const RUN_TRACE_KIND: &str = "crawlkit.run-trace.v1";

/// The canonical terminal stage: a trace that does not end here did
/// not prove completion.
pub const TERMINAL_STAGE: &str = "summary";

/// A pathology detected in a run trace (track D detectors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceFinding {
    /// The same stage completed more than once — a persistence loop
    /// re-ran (spinning signature).
    RepeatedStage {
        /// The repeated stage name.
        name: String,
        /// How many times it appears.
        occurrences: usize,
    },
    /// A stage completed in 0 ms — clock granularity or a no-op gate.
    ZeroDuration {
        /// The zero-duration stage name.
        name: String,
    },
    /// The terminal stage ([`TERMINAL_STAGE`]) is absent — the run
    /// never proved completion (inc-setsid-relative-cd class).
    MissingTerminal,
    /// Stage durations did not advance monotonically — timestamps went
    /// backwards or a stage recorded a shorter completion than its
    /// predecessor.
    NonMonotonic {
        /// The stage that regressed.
        name: String,
    },
}

/// Detect loop pathologies from a trace's stages, in completion order.
///
/// Detectors (each maps to a known loop-failure class from
/// loop-design-check doctrine):
/// - repeated stage names → spinning (persistence loop re-runs);
/// - zero-duration stages → vacuous gates (nothing was actually done);
/// - missing terminal stage → unproven completion;
/// - non-monotonic durations → clock/order corruption.
pub fn detect(stages: &[TraceStage]) -> Vec<TraceFinding> {
    let mut findings: Vec<TraceFinding> = Vec::new();
    let mut seen: Vec<(&str, usize)> = Vec::new();
    let mut prev_dur: Option<u128> = None;
    for stage in stages {
        if stage.dur_ms == 0 {
            findings.push(TraceFinding::ZeroDuration {
                name: stage.name.clone(),
            });
        }
        if let Some(prev) = prev_dur {
            if stage.dur_ms < prev {
                findings.push(TraceFinding::NonMonotonic {
                    name: stage.name.clone(),
                });
            }
        }
        prev_dur = Some(stage.dur_ms);
        let occurrences = seen
            .iter()
            .find(|(n, _)| *n == stage.name.as_str())
            .map_or(0_usize, |(_, c)| *c)
            + 1;
        if occurrences == 2 {
            findings.push(TraceFinding::RepeatedStage {
                name: stage.name.clone(),
                occurrences,
            });
        } else if let Some(slot) = seen.iter_mut().find(|(n, _)| *n == stage.name.as_str()) {
            slot.1 = occurrences;
        } else {
            seen.push((stage.name.as_str(), occurrences));
        }
    }
    if stages.last().map(|s| s.name.as_str()) != Some(TERMINAL_STAGE) {
        findings.push(TraceFinding::MissingTerminal);
    }
    findings
}

#[cfg(test)]
mod detector_tests {
    use super::*;

    fn stage(name: &str, dur_ms: u128) -> TraceStage {
        TraceStage {
            name: name.into(),
            at: "2026-12-27T00:00:00Z".into(),
            dur_ms,
        }
    }

    #[test]
    fn clean_trace_has_no_findings() {
        let stages = vec![
            stage("crawl", 1200),
            stage("metrics", 1250),
            stage("summary", 1300),
        ];
        assert!(detect(&stages).is_empty());
    }

    #[test]
    fn repeated_stage_is_spinning() {
        let stages = vec![
            stage("verdicts", 100),
            stage("verdicts", 200),
            stage("summary", 300),
        ];
        assert_eq!(
            detect(&stages),
            vec![TraceFinding::RepeatedStage {
                name: "verdicts".into(),
                occurrences: 2
            }]
        );
    }

    #[test]
    fn zero_duration_is_vacuous_gate() {
        let stages = vec![stage("crawl", 0), stage("summary", 10)];
        assert_eq!(
            detect(&stages),
            vec![TraceFinding::ZeroDuration {
                name: "crawl".into()
            }]
        );
    }

    #[test]
    fn missing_summary_is_unproven_completion() {
        let stages = vec![stage("crawl", 100), stage("metrics", 150)];
        assert_eq!(detect(&stages), vec![TraceFinding::MissingTerminal]);
    }

    #[test]
    fn regressing_durations_are_non_monotonic() {
        let stages = vec![
            stage("crawl", 500),
            stage("metrics", 100),
            stage("summary", 900),
        ];
        assert_eq!(
            detect(&stages),
            vec![TraceFinding::NonMonotonic {
                name: "metrics".into()
            }]
        );
    }
}

/// One completed persistence stage of a crawl run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TraceStage {
    /// Stage name (`crawl`, `post-findings`, `verdicts`, `metrics`,
    /// `summary`).
    pub name: String,
    /// RFC3339 UTC timestamp of the stage's completion.
    pub at: String,
    /// Milliseconds from run start to this stage's completion.
    pub dur_ms: u128,
}

/// Build the estate.data run-trace envelope.
///
/// `stages` must be in completion order; durations are measured from
/// run start. An empty stage list is refused: a trace with no stages
/// proves nothing (the envelope exists to be the completion artifact).
pub fn envelope_json(
    crawl_id: &str,
    target_url: &str,
    stages: &[TraceStage],
    updated_at: &str,
) -> String {
    assert!(
        !stages.is_empty(),
        "run-trace with no stages proves nothing; refused"
    );
    let stage_json: Vec<serde_json::Value> = stages
        .iter()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "at": s.at,
                "dur_ms": s.dur_ms,
            })
        })
        .collect();
    let envelope = serde_json::json!({
        "fmt": "estate.data",
        "ver": 1,
        "kind": RUN_TRACE_KIND,
        "updated_at": updated_at,
        "data": {
            "crawl_id": crawl_id,
            "target_url": target_url,
            "stages": stage_json,
        }
    });
    envelope.to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn envelope_carries_kind_and_stages() {
        let stages = vec![
            TraceStage {
                name: "crawl".into(),
                at: "2026-12-27T00:00:00Z".into(),
                dur_ms: 1200,
            },
            TraceStage {
                name: "summary".into(),
                at: "2026-12-27T00:00:01Z".into(),
                dur_ms: 1300,
            },
        ];
        let doc: serde_json::Value =
            serde_json::from_str(&envelope_json("c1", "https://x", &stages, "t")).unwrap();
        assert_eq!(doc["fmt"], "estate.data");
        assert_eq!(doc["kind"], RUN_TRACE_KIND);
        assert_eq!(doc["data"]["stages"].as_array().unwrap().len(), 2);
        assert_eq!(doc["data"]["stages"][0]["name"], "crawl");
    }

    #[test]
    #[should_panic(expected = "refused")]
    fn empty_stage_list_is_refused() {
        envelope_json("c1", "https://x", &[], "t");
    }
}
