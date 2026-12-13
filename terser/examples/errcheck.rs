//! Differential-fuzz driver (`tools/fuzz-errors.mjs`): read one JSON case per line from
//! stdin, `{"src": "...", "opts": {...}}`, and write one JSON result per line:
//! `["ok", code]`, `["err", name, message, line, col, pos, filename]` or `["panic", text]`.
//! Output is flushed after each case, so a caller can tell which case hangs or aborts.
use std::io::{BufRead, Write};

fn main() {
    // A deep program can overflow the default stack; terser has its own limits there.
    let handle = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(run)
        .unwrap();
    handle.join().unwrap();
}

fn run() {
    std::panic::set_hook(Box::new(|_| {}));
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let case: serde_json::Value = serde_json::from_str(&line).expect("case JSON");
        let src = case["src"].as_str().expect("src").to_string();
        let opts = terser::Options::new(
            case.get("opts")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        );
        let res =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| terser::minify(&src, &opts)));
        let v = match res {
            Ok(Ok(o)) => serde_json::json!(["ok", o.code]),
            Ok(Err(e)) => serde_json::json!([
                "err",
                e.name(),
                e.message(),
                e.line(),
                e.col(),
                e.pos(),
                e.filename()
            ]),
            Err(p) => {
                let text = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                serde_json::json!(["panic", text])
            }
        };
        writeln!(out, "{v}").unwrap();
        out.flush().unwrap();
    }
}
