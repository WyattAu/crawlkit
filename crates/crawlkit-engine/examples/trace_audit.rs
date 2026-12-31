//! Trace-audit consumer (track D): read run-trace.json envelopes and
//! print the loop-pathology findings `detect()` produces — the
//! queryable surface for supervisors and humans: findings instead of
//! process lists.
//!
//! Usage: `cargo run -p crawlkit-engine --example trace_audit -- <path> [<path>...]`
//! Exit 0 always — findings are proposals; the exit code is reserved
//! for I/O and parse errors.

fn audit_file(path: &std::path::Path) -> Result<usize, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let stages = crawlkit_engine::run_trace::parse_envelope(&raw)?;
    let findings = crawlkit_engine::run_trace::detect(&stages);
    println!(
        "{}: {} stage(s), {} finding(s)",
        path.display(),
        stages.len(),
        findings.len()
    );
    for f in &findings {
        println!("  {f:?}");
    }
    Ok(findings.len())
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: trace_audit <run-trace.json> [<more>...]");
        std::process::exit(2);
    }
    let mut total = 0usize;
    let mut errors = 0usize;
    for p in &paths {
        match audit_file(std::path::Path::new(p)) {
            Ok(n) => total += n,
            Err(e) => {
                errors += 1;
                eprintln!("ERROR {p}: {e}");
            }
        }
    }
    println!(
        "total findings: {total} across {} file(s); {errors} error(s)",
        paths.len()
    );
}
