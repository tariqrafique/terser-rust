//! Read JS from stdin, print `minify` output with `{}` or the JSON options in argv[1].
use std::io::Read;

fn main() {
    let mut src = String::new();
    std::io::stdin().read_to_string(&mut src).unwrap();
    let opts = std::env::args()
        .nth(1)
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_str(&s).expect("options JSON"))
        .unwrap_or_else(|| serde_json::json!({}));
    // `TERSER_COMPRESS_TEST=1`: the options are a compress test's `fixture`.
    let opts = if std::env::var_os("TERSER_COMPRESS_TEST").is_some() {
        terser::Options::compress_test(opts)
    } else {
        terser::Options::new(opts)
    };
    match terser::minify(&src, &opts) {
        Ok(out) => {
            if let Some(code) = out.code {
                println!("{code}");
            }
        }
        // `TERSER_ERROR_FULL=1`: the error with `pos` and `filename` too (`tools/repros.sh`).
        Err(e) if std::env::var_os("TERSER_ERROR_FULL").is_some() => {
            println!("ERROR {e:?} pos={:?} filename={:?}", e.pos(), e.filename())
        }
        Err(e) => println!("ERROR {e:?}"),
    }
    // `TERSER_PROF=1`: the phase times (`ast::prof`) on stderr.
    if ast::prof::enabled() {
        for (name, d, calls) in ast::prof::take() {
            eprintln!("{name:24} {:9.1} ms {calls:6}x", d.as_secs_f64() * 1e3);
        }
    }
}
