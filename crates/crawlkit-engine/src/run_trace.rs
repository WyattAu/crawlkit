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

/// The envelope kind for crawl run traces.
pub const RUN_TRACE_KIND: &str = "crawlkit.run-trace.v1";

/// One completed persistence stage of a crawl run.
#[derive(Debug, Clone, serde::Serialize)]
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
