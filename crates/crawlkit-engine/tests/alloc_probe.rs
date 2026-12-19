//! Allocation probe for the per-page pipeline (parse + full analyzer suite).
//!
//! Counts heap allocations through a delegating global allocator; the
//! printed `ALLOCS=` lines are the measured claim, not an assertion.
//! Pattern: dbc-parse `tests/alloc_probe.rs`.
//!
//! Run: `cargo test -p crawlkit-engine --test alloc_probe -- --nocapture`
#![allow(unsafe_code)] // probe-only counting allocator; the library stays unsafe-free
#![allow(clippy::expect_used)] // test assertions (house convention)
#![allow(clippy::unwrap_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use crawlkit_engine::analyzers::AnalyzerRegistry;
use crawlkit_engine::parser::HtmlParser;
use crawlkit_engine::{AnalysisContext, CrawlConfig};
use url::Url;

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn on_alloc(size: usize) {
    ALLOCS.fetch_add(1, Relaxed);
    BYTES.fetch_add(size, Relaxed);
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}

// SAFETY: pure delegation to System with a counter increment.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        on_alloc(layout.size());
        // SAFETY: delegation to the system allocator with the same layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the pointer/layout pair came from System.alloc above.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        on_alloc(layout.size());
        // SAFETY: delegation to the system allocator with the same layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_sub(layout.size(), Relaxed);
        on_alloc(new_size);
        // SAFETY: the pointer/layout pair came from System.alloc above.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn reset() {
    ALLOCS.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    PEAK.store(LIVE.load(Relaxed), Relaxed);
}

fn reading() -> (usize, usize, usize) {
    (
        ALLOCS.load(Relaxed),
        BYTES.load(Relaxed),
        PEAK.load(Relaxed),
    )
}

/// The benchmark page: a realistic 5 KB HTML document.
fn page_html() -> String {
    let mut html = String::from(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>Sample Page for Benchmarking - A Complete HTML Document</title>
    <meta name="description" content="This is a sample HTML page used for benchmarking the parser performance.">
    <link rel="canonical" href="https://example.com/benchmark">
    <meta property="og:title" content="Sample Page">
    <meta property="og:description" content="Benchmark page">
    <meta property="og:image" content="https://example.com/image.jpg">
    <meta name="twitter:card" content="summary_large_image">
    <link rel="stylesheet" href="/styles/main.css">
    <link rel="stylesheet" href="/styles/components.css">
    <script type="application/ld+json">
    {
        "@context": "https://schema.org",
        "@type": "WebPage",
        "name": "Sample Page",
        "description": "A sample page"
    }
    </script>
</head>
<body>
    <header>
        <nav aria-label="Main navigation">
            <ul>
                <li><a href="/">Home</a></li>
                <li><a href="/about">About</a></li>
                <li><a href="/services">Services</a></li>
                <li><a href="/portfolio">Portfolio</a></li>
                <li><a href="/blog">Blog</a></li>
                <li><a href="/contact">Contact</a></li>
            </ul>
        </nav>
    </header>
    <main id="content" role="main">
        <h1>Welcome to Our Sample Website</h1>
        <p class="intro">Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.</p>
        <section>
            <h2>About Our Services</h2>
            <p>Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.</p>
            <img src="/images/team.jpg" alt="Our team working together" width="800" height="400">
            <h3>Web Development</h3>
            <p>Sed ut perspiciatis unde omnis iste natus error sit voluptatem accusantium doloremque laudantium, totam rem aperiam, eaque ipsa quae ab illo inventore veritatis et quasi architecto beatae vitae dicta sunt explicabo.</p>
            <h3>SEO Analysis</h3>
            <p>Nemo enim ipsam voluptatem quia voluptas sit aspernatur aut odit aut fugit, sed quia consequuntur magni dolores eos qui ratione voluptatem sequi nesciunt.</p>
            <h3>Digital Marketing</h3>
            <p>At vero eos et accusamus et iusto odio dignissimos ducimus qui blanditiis praesentium voluptatum deleniti atque corrupti quos dolores et quas molestias excepturi sint occaecati cupiditate non provident.</p>
        </section>
        <section>
            <h2>Our Portfolio</h2>
            <div class="portfolio-grid">
                <article>
                    <h3>Project Alpha</h3>
                    <p>A comprehensive web application built with modern technologies.</p>
                    <a href="/portfolio/alpha">View Project</a>
                </article>
                <article>
                    <h3>Project Beta</h3>
                    <p>An e-commerce platform with advanced analytics integration.</p>
                    <a href="/portfolio/beta">View Project</a>
                </article>
                <article>
                    <h3>Project Gamma</h3>
                    <p>A mobile-first responsive website for a local business.</p>
                    <a href="/portfolio/gamma">View Project</a>
                </article>
            </div>
            <img src="/images/portfolio.jpg" alt="Portfolio showcase" width="1200" height="600">
        </section>
        <section>
            <h2>Contact Us</h2>
            <form action="/contact" method="POST">
                <label for="name">Name</label>
                <input type="text" id="name" name="name" required>
                <label for="email">Email</label>
                <input type="email" id="email" name="email" required>
            </form>
        </section>
    </main>
    <footer>
        <p>&copy; 2026 Sample Website. All rights reserved.</p>
    </footer>
</body>
</html>"#,
    );
    while html.len() < 5120 {
        html.push_str("\n<!-- padding for benchmark -->\n");
        for i in 0..10 {
            html.push_str(&format!(
                "<!-- padding line {i}: Lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod -->\n"
            ));
        }
    }
    html.truncate(5120);
    html
}

#[test]
fn per_page_pipeline_allocations() {
    // One rayon worker: the suite's allocation total is otherwise sensitive to
    // work-stealing order (Vec growth per thread), which makes the budget
    // non-deterministic by a few percent.
    std::env::set_var("RAYON_NUM_THREADS", "1");
    let html = page_html();
    let url = Url::parse("https://example.com/benchmark").unwrap();
    let config = CrawlConfig::default();
    let registry = AnalyzerRegistry::new(&config);
    let page = HtmlParser::parse(&html, &url);

    let ctx = AnalysisContext {
        page: &page,
        body: None,
        status_code: Some(200),
        headers: &[],
        response_time: Some(Duration::from_millis(100)),
        redirect_chain: &[],
        robots_txt: None,
        user_agent: None,
        body_size: None,
        compressed_size: None,
        content_encoding: None,
        server: None,
        content_type: None,
        rendered: None,
    };

    // Warm up lazy statics and the rayon pool before the first reading.
    let _ = registry.analyze(&ctx);
    let _ = HtmlParser::parse(&html, &url);

    reset();
    let parsed = HtmlParser::parse(&html, &url);
    let (parse_allocs, parse_bytes, _) = reading();
    println!(
        "ALLOCS=parse:{parse_allocs} bytes:{parse_bytes} html_bytes:{} links:{} headings:{}",
        html.len(),
        parsed.links.len(),
        parsed.headings.len()
    );

    let ctx = AnalysisContext {
        page: &parsed,
        ..ctx
    };
    reset();
    let findings = registry.analyze(&ctx);
    let (analyze_allocs, analyze_bytes, analyze_peak) = reading();
    println!(
        "ALLOCS=analyze:{analyze_allocs} bytes:{analyze_bytes} live_peak:{analyze_peak} analyzers:{} findings:{}",
        registry.len(),
        findings.len()
    );

    reset();
    let parsed2 = HtmlParser::parse(&html, &url);
    let ctx2 = AnalysisContext {
        page: &parsed2,
        ..ctx
    };
    let findings2 = registry.analyze(&ctx2);
    let (page_allocs, page_bytes, _) = reading();
    println!(
        "ALLOCS=page_total:{page_allocs} bytes:{page_bytes} findings:{}",
        findings2.len()
    );
}
