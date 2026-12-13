//! `parse_bench [--runs N] FILE...`: parse each file N times (module mode) and print the
//! median and minimum wall time, with the tree drop timed apart.
use std::time::Instant;

/// The allocator of the port's binaries, so that the counts are those of the pipeline.
#[global_allocator]
static GLOBAL: malloc::Mimalloc = malloc::Mimalloc;

fn main() {
    let mut runs = 10usize;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--runs" | "-n" => runs = args.next().and_then(|s| s.parse().ok()).expect("--runs N"),
            _ => files.push(a),
        }
    }
    let opts = parser::ParseOptions {
        module: true,
        ..Default::default()
    };
    for file in &files {
        let src = std::fs::read_to_string(file).expect("read input");
        let mut times = Vec::new();
        let mut drops = Vec::new();
        for _ in 0..runs {
            ast::reset_ids();
            let start = Instant::now();
            let tree = std::hint::black_box(parser::parse_with(&src, &opts));
            times.push(start.elapsed().as_secs_f64() * 1e3);
            let start = Instant::now();
            drop(tree);
            drops.push(start.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        drops.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let ns = times[times.len() / 2] * 1e6 / src.len() as f64;
        println!(
            "{:>8} B  parse median {:8.2} ms  min {:8.2} ms  {:6.1} ns/B  drop {:6.2} ms  {file}",
            src.len(),
            times[times.len() / 2],
            times[0],
            ns,
            drops[drops.len() / 2]
        );
    }
}
