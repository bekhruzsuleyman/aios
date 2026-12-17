//! Times `Broker::decide` end to end, audit write included (file sink).
//! `cargo run --release -p broker --example decide_bench`
#![allow(clippy::unwrap_used, clippy::expect_used)]
use actions::{Context, SearchProvider};
use broker::{ActionRequest, AuditSink, Broker, Decision};
use serde_json::json;

fn main() {
    let base = std::env::temp_dir().join(format!("aios-decide-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("user")).unwrap();
    let ctx = Context {
        notes_dir: base.join("notes"),
        read_roots: vec![base.join("user")],
        launch_socket: base.join("launch.sock"),
        search: SearchProvider::BrowserFallback,
        http: reqwest::Client::new(),
    };
    let b = Broker::new(ctx, AuditSink::File(base.join("audit.log")));
    let n = 20_000;
    let mut t = Vec::with_capacity(n);
    for i in 0..n {
        let req = ActionRequest {
            task_id: format!("t{i}"),
            step_id: "s1".into(),
            action: "web.search".into(),
            args: json!({"query": "rust wayland"}),
        };
        let t0 = std::time::Instant::now();
        let d = b.decide(req);
        t.push(t0.elapsed().as_nanos() as u64);
        assert!(matches!(d, Decision::Allowed(_)));
    }
    t.sort_unstable();
    let p = |q: f64| t[((n as f64 - 1.0) * q) as usize] as f64 / 1000.0;
    println!(
        "decide (file audit) n={n}  p50 {:.1} us  p90 {:.1} us  p99 {:.1} us",
        p(0.5),
        p(0.9),
        p(0.99)
    );
    let _ = std::fs::remove_dir_all(&base);
}
