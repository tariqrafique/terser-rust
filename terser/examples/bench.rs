//! `bench [--runs N] [--opts JSON] [--min] [--excl] FILE...`: run `terser::minify` on each file N times
//! in-process (after one warm-up run) and print the median wall time and the median of each
//! phase (`ast::prof`); `--min` prints the minimum instead, which a loaded machine distorts
//! less; `--excl` adds the per-node exclusive sections (`x.*`), which inflate the totals by
//! about a tenth. Options default to the object `@rollup/plugin-terser` passes for an es bundle (with
//! `module: true`; the board set `lwc-rollup` has no `module`). `tools/bench.mjs` does the same
//! with the terser oracle; `tools/bench.sh` prints both side by side.
//!
//! Build with `cargo build --release -p terser --example bench`.
use std::time::Instant;

const LWC_ROLLUP: &str = r#"{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}"#;

static MIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    if n > 0 && MIN.load(std::sync::atomic::Ordering::Relaxed) {
        return v[0];
    }
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn main() {
    let mut runs = 10usize;
    let mut opts = LWC_ROLLUP.to_string();
    let mut json = false;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--runs" | "-n" => runs = args.next().and_then(|s| s.parse().ok()).expect("--runs N"),
            "--opts" => opts = args.next().expect("--opts JSON"),
            "--json" => json = true,
            "--excl" => ast::prof::enable_excl(true),
            "--min" => MIN.store(true, std::sync::atomic::Ordering::Relaxed),
            _ => files.push(a),
        }
    }
    let opts = terser::Options::new(serde_json::from_str(&opts).expect("options JSON"));
    ast::prof::enable(true);
    for file in &files {
        let src = std::fs::read_to_string(file).expect("read input");
        // Warm-up; also the output size.
        let out_len = terser::minify(&src, &opts)
            .map(|o| o.code.as_deref().map_or(0, str::len))
            .unwrap_or(0);
        ast::prof::take();
        let mut totals = Vec::new();
        let mut phases: Vec<(&'static str, Vec<f64>)> = Vec::new();
        for _ in 0..runs {
            let start = Instant::now();
            let _ = std::hint::black_box(terser::minify(&src, &opts));
            totals.push(start.elapsed().as_secs_f64() * 1e3);
            for (name, d, _) in ast::prof::take() {
                let ms = d.as_secs_f64() * 1e3;
                match phases.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, v)) => v.push(ms),
                    None => phases.push((name, vec![ms])),
                }
            }
        }
        let total = median(&mut totals);
        let phases: Vec<(&str, f64)> = phases
            .into_iter()
            .map(|(n, mut v)| (n, median(&mut v)))
            .collect();
        if json {
            let ph: serde_json::Map<String, serde_json::Value> = phases
                .iter()
                .map(|(n, ms)| (n.to_string(), (*ms).into()))
                .collect();
            println!(
                "{}",
                serde_json::json!({ "file": file, "bytes": src.len(), "out": out_len, "runs": runs, "ms": total, "phases": ph })
            );
        } else {
            let ph: Vec<String> = phases
                .iter()
                .map(|(n, ms)| format!("{n}={ms:.1}"))
                .collect();
            println!(
                "{total:9.1} ms  {:>8} B  {file}\n             {}",
                src.len(),
                ph.join(" ")
            );
        }
    }
}
