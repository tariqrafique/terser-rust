//! JSON-lines source-map parity driver used by `tools/source-map-diff.mjs`.
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use terser::{MinifyInput, Options};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.expect("read case");
        let case: Value = serde_json::from_str(&line).expect("case JSON");
        let options = Options::new(case.get("opts").cloned().unwrap_or_else(|| json!({})));
        let input = if let Some(files) = case.get("files").and_then(Value::as_array) {
            let files = files
                .iter()
                .map(|pair| {
                    let pair = pair.as_array().expect("file pair");
                    (
                        pair[0].as_str().expect("file name").to_owned(),
                        pair[1].as_str().expect("file contents").to_owned(),
                    )
                })
                .collect();
            MinifyInput::Files {
                files,
                toplevel: None,
            }
        } else if let Some(files) = case.get("array").and_then(Value::as_array) {
            let files = files
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    (
                        index.to_string(),
                        source.as_str().expect("array source").to_owned(),
                    )
                })
                .collect();
            MinifyInput::Files {
                files,
                toplevel: None,
            }
        } else {
            MinifyInput::Code(case["src"].as_str().expect("src"))
        };
        let resolved_maps = case.get("resolved_maps").cloned().unwrap_or(Value::Null);
        let resolver = |url: &str| {
            resolved_maps
                .get(url)
                .cloned()
                .ok_or_else(|| format!("no map fixture for URL {url}"))
        };
        let resolver = case
            .get("resolved_maps")
            .is_some()
            .then_some(&resolver as &dyn Fn(&str) -> Result<Value, String>);
        let result = terser::minify_input_with_source_map_resolver(input, &options, resolver);
        let output = match result {
            Ok(output) => {
                json!({
                    "id": case.get("id"),
                    "ok": true,
                    "code": output.code,
                    "map": output.map,
                    "decoded_map": output.decoded_map
                })
            }
            Err(error) => json!({
                "id": case.get("id"),
                "ok": false,
                "name": error.name(),
                "message": error.message(),
                "line": error.line(),
                "col": error.col(),
                "pos": error.pos(),
                "filename": error.filename()
            }),
        };
        writeln!(stdout, "{output}").expect("write result");
        stdout.flush().expect("flush result");
    }
}
