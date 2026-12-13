//! `parse_dump [--ts] [--script] [--full] FILE...`: one line per file with a hash of the parsed
//! tree's `Debug` form (every node, its tokens and their comments) or of the parse error, to
//! compare two builds of the parser. Comment-list ids are renumbered in order of appearance:
//! only their identity matters. `--full` prints the form itself.
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

fn renumber(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut rest = s;
    loop {
        let next = ["comments_id: ", "comments_after_id: "]
            .iter()
            .filter_map(|k| rest.find(k).map(|i| i + k.len()))
            .min();
        let Some(at) = next else { break };
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let len = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let n = ids.len();
        let id = *ids.entry(&rest[..len]).or_insert(n);
        out.push_str(&id.to_string());
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

fn main() {
    let mut opts = parser::ParseOptions {
        module: true,
        ..Default::default()
    };
    let mut full = false;
    for file in std::env::args().skip(1) {
        match file.as_str() {
            "--script" => opts.module = false,
            "--full" => full = true,
            _ => {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                ast::reset_ids();
                let form = match parser::parse_with(&src, &opts) {
                    Ok(tree) => renumber(&format!("{tree:?}")),
                    Err(e) => format!("error {}:{} {}", e.line, e.col, e.message),
                };
                if full {
                    println!("{form}");
                }
                #[allow(deprecated)]
                let mut h = std::hash::SipHasher::new();
                form.hash(&mut h);
                println!("{:016x} {} {file}", h.finish(), form.len());
            }
        }
    }
}
