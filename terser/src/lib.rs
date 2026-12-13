#![forbid(unsafe_code)]

//! Public minify API. The harness compares this function's output, byte for
//! byte, with terser 5.46.2.

use serde_json::Value;
mod source_map;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: malloc::Mimalloc = malloc::Mimalloc;
use scope::propmangle::{self, KeepQuoted, PropOptions};
use std::collections::HashMap;

/// Minify options in the terser 5.46.2 JSON shape.
///
/// Compress fixtures may contain tagged values:
/// `{ "__terser_type": "RegExp", "source", "flags" }` and
/// `{ "__terser_type": "Function", "source" }`.
///
/// A JavaScript function cannot be run here. A function value the port
/// understands carries `"port": "<kind>:<arg>"` next to its source (the
/// harness adds it for the compress tests that pass one, see
/// `harness/src/board.rs` `KNOWN_FUNCTIONS`); any other function is ignored.
#[derive(Debug, Clone)]
pub struct Options {
    value: Value,
    pipeline: Pipeline,
}

/// Which terser entry point the options are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline {
    /// `minify()`.
    Minify,
    /// The sequence `test/compress.js` runs: `rename` runs `expand_names`
    /// before compress (public `minify()` disables it), and annotated
    /// properties are found on the compressed tree.
    CompressTest,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            value: Value::Object(Default::default()),
            pipeline: Pipeline::Minify,
        }
    }
}

impl Options {
    pub fn new(value: Value) -> Self {
        Self {
            value,
            pipeline: Pipeline::Minify,
        }
    }

    /// Options of a `test/compress` case (`{compress, mangle, format, parse, rename}`).
    pub fn compress_test(value: Value) -> Self {
        Self {
            value,
            pipeline: Pipeline::CompressTest,
        }
    }

    pub fn as_value(&self) -> &Value {
        &self.value
    }

    pub fn pipeline(&self) -> Pipeline {
        self.pipeline
    }
}

/// Successful minify output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub code: String,
    /// Generated source map: a JSON string by default, or an object with `asObject`.
    pub map: Option<Value>,
    /// Decoded source-map segments when the top-level `decoded_map` option is enabled.
    pub decoded_map: Option<Value>,
}

/// Failure from [`minify`].
///
/// A syntax error carries what terser's `JS_Parse_Error` does: `name` `SyntaxError`, `line`,
/// `col`, `pos` (an offset in UTF-16 code units) and `filename` (`"0"`, the key terser gives a
/// single string input). The board matches the oracle's canonical error text on `name`,
/// `message`, `line` and `col`. Other failures use name `error`, or the JavaScript error's
/// name, and have no position.
#[derive(Clone, PartialEq, Eq)]
pub struct MinifyError {
    name: String,
    message: String,
    line: Option<i64>,
    col: Option<i64>,
    pos: Option<i64>,
    filename: Option<String>,
}

impl MinifyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            name: "error".into(),
            message: message.into(),
            line: None,
            col: None,
            pos: None,
            filename: None,
        }
    }

    /// An exception thrown by JavaScript in terser (`RangeError`, `TypeError`): no position.
    pub fn thrown(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            message: message.into(),
            line: None,
            col: None,
            pos: None,
            filename: None,
        }
    }

    /// terser's `DefaultsError`: the option `key` is not one `parse` takes.
    fn not_supported(key: &str) -> Self {
        Self {
            name: "DefaultsError".into(),
            message: format!("`{key}` is not a supported option"),
            line: None,
            col: None,
            pos: None,
            filename: None,
        }
    }

    pub fn syntax(message: impl Into<String>, line: u32, col: u32, pos: u32) -> Self {
        Self {
            name: "SyntaxError".into(),
            message: message.into(),
            line: Some(line as i64),
            col: Some(col as i64),
            pos: Some(pos as i64),
            // `minify` parses a string input as the one file `"0"`.
            filename: Some("0".into()),
        }
    }

    /// The error of a parse that has no file (an option's expression): `filename` is null.
    fn without_filename(mut self) -> Self {
        self.filename = None;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn line(&self) -> Option<i64> {
        self.line
    }

    pub fn col(&self) -> Option<i64> {
        self.col
    }

    /// Offset of the error in the input, in UTF-16 code units (`JS_Parse_Error.pos`).
    pub fn pos(&self) -> Option<i64> {
        self.pos
    }

    /// `JS_Parse_Error.filename`: `"0"` for a string input.
    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// `name`, `message`, `line` and `col` only: tools read the text (`tools/rollup-check.py`,
/// `tools/repros.sh`). `pos` and `filename` are read with [`MinifyError::pos`] and
/// [`MinifyError::filename`].
impl std::fmt::Debug for MinifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MinifyError")
            .field("name", &self.name)
            .field("message", &self.message)
            .field("line", &self.line)
            .field("col", &self.col)
            .finish()
    }
}

impl std::fmt::Display for MinifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MinifyError {}

/// Minify `src` with `opts`.
pub fn minify(src: &str, opts: &Options) -> Result<Output, MinifyError> {
    // Node ids are compared within this tree only; number it from zero.
    ast::reset_ids();
    ast::take_early_check();
    // `parse` options are checked with `defaults(.., true)`, which throws on a key it does not
    // know. `experimental_typescript` (terser 5.50) is the one a caller of 5.46.2 might pass.
    if opts
        .as_value()
        .get("parse")
        .and_then(Value::as_object)
        .is_some_and(|p| p.contains_key("experimental_typescript"))
    {
        return Err(MinifyError::not_supported("experimental_typescript"));
    }
    let comments = ast::comments_noted();
    let ast = ast::prof::time("parse", || {
        parser::parse_with(src, &parser::ParseOptions::from_minify(opts.as_value()))
    })
    .map_err(parse_error)?;
    let resolved = resolve_options(opts.as_value());
    // terser's `figure_out_scope` throws on a name declared twice where a scope may not hold it,
    // on an `import` or `export` below the top level, and on a label out of scope. The compressor
    // runs it first, `mangle` otherwise; with neither it does not run at all.
    let compress_on = !matches!(resolved.get("compress"), Some(Value::Bool(false)));
    // The `Compressor` constructor parses the `@` values of `compress.global_defs` as expressions
    // (a parse of its own: no file) and throws what the parser throws.
    if compress_on {
        if let Some(Value::Object(defs)) =
            resolved.get("compress").and_then(|c| c.get("global_defs"))
        {
            for (key, value) in defs.iter().filter(|(k, _)| k.starts_with('@')) {
                let src = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if let Err(err) = parser::parse_expression(&src) {
                    return Err(parse_error(err).without_filename());
                }
            }
        }
    }
    let section_module = |section: &str| {
        resolved
            .get(section)
            .and_then(Value::as_object)
            .is_some_and(|m| m.get("module").is_some_and(truthy))
    };
    if !compress_on && mangle_on(opts) {
        scope::check_early_errors(&ast, section_module("mangle")).map_err(scope_error)?;
    } else if compress_on && ast::take_early_check() {
        // A sign in the parse: the check is made before the compressor reads the tree.
        scope::check_early_errors(&ast, section_module("compress")).map_err(scope_error)?;
    }
    let mut props = if mangle_on(opts) {
        prop_options(&resolved)
    } else {
        None
    };
    if let Some(props) = props.as_mut() {
        if props.keep_quoted == KeepQuoted::On {
            propmangle::reserve_quoted_keys(&ast, &mut props.reserved);
        }
    }
    // `minify` finds annotated properties before compress, test/compress.js after.
    let annotated = match (&props, opts.pipeline()) {
        (Some(_), Pipeline::Minify) => Some(propmangle::find_annotated_props(&ast)),
        _ => None,
    };
    // test/compress.js: `rename` runs `expand_names` before compress. Public
    // `minify()` has it behind `if (0 && options.rename)`.
    let ast = if opts.pipeline() == Pipeline::CompressTest
        && resolved.get("rename").is_some_and(truthy)
    {
        scope::expand_names(&ast, &mangle_options(&resolved)).map_err(scope_error)?
    } else {
        ast
    };
    let ast = {
        let compressed = ast::prof::time("compress", || compress::compress(&ast, &resolved));
        // The check of the compressor's scope pass is made on the tree it was given, when the
        // parse or the compressor saw a sign that it can fail.
        if compress_on && ast::take_early_check() {
            scope::check_early_errors(&ast, section_module("compress")).map_err(scope_error)?;
        }
        // The tree as parsed is not needed again; what compress kept of it lives on in the result.
        ast::prof::time("drop", || drop(ast));
        compressed
    };
    // An exception terser's evaluator throws (`1n % 0n`) leaves `minify`.
    if let Some((name, message)) = compress::take_error() {
        return Err(MinifyError::thrown(name, message));
    }
    let format = codegen::OutputOptions::from_minify(opts.as_value());
    let source_map_value = opts.as_value().get("sourceMap");
    let source_map_enabled = source_map::enabled(source_map_value);
    let source_map_options =
        source_map::SourceMapOptions::from_value(source_map_value.unwrap_or(&Value::Null));
    // The comments read since the parse began (in the source, in a `global_defs` expression)
    // are all that the tree can hold: the prints need not look for more.
    let (all, some) = ast::comments_noted();
    let (mut code, mappings) =
        codegen::with_comment_counts(all - comments.0, some - comments.1, || {
            minify_print(
                opts,
                &resolved,
                ast,
                props,
                annotated,
                &format,
                source_map_enabled,
            )
        })?;
    let (map, decoded_map) = if source_map_enabled {
        let (map_object, decoded_object, map_json) =
            source_map::encode(&mappings, &source_map_options, src).map_err(MinifyError::new)?;
        if let Some(url) = source_map_options.url.as_deref() {
            let url = if url == "inline" {
                source_map::inline_url(&map_json)
            } else {
                url.to_owned()
            };
            code.push_str("\n//# sourceMappingURL=");
            code.push_str(&url);
        }
        let map = if source_map_options.as_object {
            map_object
        } else {
            Value::String(map_json)
        };
        let decoded = opts
            .as_value()
            .get("decoded_map")
            .is_some_and(truthy)
            .then_some(decoded_object);
        (Some(map), decoded)
    } else {
        (None, None)
    };
    Ok(Output {
        code,
        map,
        decoded_map,
    })
}

/// A `ParseError` as terser throws it: a `JS_Parse_Error`, or the JavaScript error its own code raised.
fn parse_error(err: parser::ParseError) -> MinifyError {
    if err.name == parser::SYNTAX {
        MinifyError::syntax(err.message, err.line, err.col, err.pos)
    } else {
        MinifyError::thrown(err.name, err.message)
    }
}

/// A `ScopeError` as terser throws it: a `JS_Parse_Error` or a plain `Error`.
fn scope_error(err: scope::ScopeError) -> MinifyError {
    if err.name == "SyntaxError" {
        MinifyError::syntax(err.message, err.line, err.col, err.pos)
    } else {
        MinifyError::thrown(err.name, err.message)
    }
}

/// The mangle and print steps of [`minify`].
fn minify_print(
    opts: &Options,
    resolved: &Value,
    ast: ast::N,
    props: Option<PropOptions>,
    annotated: Option<std::collections::HashSet<String>>,
    format: &codegen::OutputOptions,
    collect_mappings: bool,
) -> Result<(String, Vec<codegen::Mapping>), MinifyError> {
    let (code, mappings) = if mangle_on(opts) {
        let mut mopts = mangle_options(resolved);
        mopts.properties = props.is_some();
        // Without property mangling the tree printed is the tree mangled, so the mangler's
        // own print can be the output (`Mangled::code`).
        let fused = (props.is_none() && !collect_mappings).then_some(format);
        let mut mangled =
            ast::prof::time("mangle", || scope::mangle_and_print(&ast, &mopts, fused))
                .map_err(scope_error)?;
        let ast = match &props {
            Some(props) => {
                let annotated = annotated.unwrap_or_else(|| propmangle::find_annotated_props(&ast));
                let facts = propmangle::ScopeFacts {
                    undeclared: &mangled.undeclared,
                    mangled: &mangled.names,
                    base54: &mangled.base54,
                };
                ast::prof::time("properties", || {
                    propmangle::mangle_properties(&ast, props, &annotated, facts)
                })
            }
            None => ast,
        };
        let printed = match mangled.code.take() {
            Some(code) => {
                if std::env::var_os("TERSER_CHECK_FREQ").is_some() || cfg!(debug_assertions) {
                    let twice = codegen::print_mangled_with(
                        &ast,
                        &mangled.names,
                        &mangled.privates,
                        format,
                    );
                    assert!(
                        twice == code,
                        "print: the template with the new names differs from the print with them"
                    );
                }
                (code, Vec::new())
            }
            None if collect_mappings => ast::prof::time("print", || {
                codegen::print_mangled_with_mappings(
                    &ast,
                    &mangled.names,
                    &mangled.privates,
                    format,
                )
            }),
            None => (
                ast::prof::time("print", || {
                    codegen::print_mangled_with(&ast, &mangled.names, &mangled.privates, format)
                }),
                Vec::new(),
            ),
        };
        ast::prof::time("drop", || drop((ast, mangled)));
        printed
    } else {
        let printed = if collect_mappings {
            ast::prof::time("print", || codegen::print_with_mappings(&ast, format))
        } else {
            (
                ast::prof::time("print", || codegen::print_with(&ast, format)),
                Vec::new(),
            )
        };
        ast::prof::time("drop", || drop(ast));
        printed
    };
    Ok((code, mappings))
}

/// terser `minify.js` `set_shorthand`: a top-level flag is copied into each
/// listed section that is an object or `true` (a missing `compress`, `mangle`,
/// `format` or `parse` is terser's default `{}`), unless the section sets it.
/// `keep_classnames` defaults to `keep_fnames`.
fn resolve_options(value: &Value) -> Value {
    let mut out = value.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    // `options.format = options.format || options.output || {}`
    let format = [obj.get("format"), obj.get("output")]
        .into_iter()
        .flatten()
        .find(|v| truthy(v))
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()));
    obj.insert("format".into(), format);
    if !obj.contains_key("keep_classnames") {
        if let Some(v) = obj.get("keep_fnames").cloned() {
            obj.insert("keep_classnames".into(), v);
        }
    }
    const SHORTHANDS: &[(&str, &[&str])] = &[
        ("ecma", &["parse", "compress", "format"]),
        ("ie8", &["compress", "mangle", "format"]),
        ("keep_classnames", &["compress", "mangle"]),
        ("keep_fnames", &["compress", "mangle"]),
        ("module", &["parse", "compress", "mangle"]),
        ("safari10", &["mangle", "format"]),
        ("toplevel", &["compress", "mangle"]),
    ];
    for (key, sections) in SHORTHANDS {
        let key = *key;
        let Some(flag) = obj.get(key).cloned() else {
            continue;
        };
        if !truthy(&flag) {
            continue;
        }
        for section in sections.iter().copied() {
            match obj.get_mut(section) {
                Some(v) if !truthy(v) => {}
                Some(Value::Object(inner)) => {
                    inner.entry(key.to_string()).or_insert(flag.clone());
                }
                _ => {
                    let mut inner = serde_json::Map::new();
                    inner.insert(key.to_string(), flag.clone());
                    obj.insert(section.to_string(), Value::Object(inner));
                }
            }
        }
    }
    out
}

/// JavaScript truthiness of an option value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `{ "__terser_type": "RegExp", source, flags }` as a regex.
fn regexp_option(v: &Value) -> Option<regex::Regex> {
    let obj = v.as_object()?;
    if obj.get("__terser_type").and_then(Value::as_str) != Some("RegExp") {
        return None;
    }
    let source = obj.get("source").and_then(Value::as_str).unwrap_or("");
    let flags = obj.get("flags").and_then(Value::as_str).unwrap_or("");
    scope::js_regex(source, flags)
}

/// The `port` marker of a function-valued option (see [`Options`]).
fn known_function(v: &Value) -> Option<&str> {
    let obj = v.as_object()?;
    if obj.get("__terser_type").and_then(Value::as_str) != Some("Function") {
        return None;
    }
    obj.get("port").and_then(Value::as_str)
}

/// terser `keep_name`: `true` or a RegExp.
fn keep_name_option(v: Option<&Value>) -> scope::KeepName {
    match v {
        Some(Value::Bool(true)) => scope::KeepName::All,
        Some(v) => regexp_option(v)
            .map(scope::KeepName::Pattern)
            .unwrap_or_default(),
        None => scope::KeepName::Off,
    }
}

/// `nth_identifier: { get(n) { ... } }` for the forms the port knows.
fn nth_identifier_option(v: Option<&Value>) -> scope::NthIdentifier {
    let Some(get) = v.and_then(|v| v.get("get")).and_then(known_function) else {
        return scope::NthIdentifier::Base54;
    };
    if let Some(s) = get.strip_prefix("const:") {
        scope::NthIdentifier::Const(s.to_string())
    } else if let Some(s) = get.strip_prefix("index:") {
        scope::NthIdentifier::Index(s.chars().collect())
    } else {
        scope::NthIdentifier::Base54
    }
}

/// terser `minify.js` `init_cache` / `map_from_object`: the keys of
/// `cache.props` that start with `$`, without it.
fn name_cache(v: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(Value::Object(props)) = v.get("props") {
        for (k, val) in props {
            if let (Some(name), Some(mangled)) = (k.strip_prefix('$'), val.as_str()) {
                out.insert(name.to_string(), mangled.to_string());
            }
        }
    }
    out
}

/// `mangle.properties` (terser `minify.js` and `propmangle.js` defaults);
/// `None` when off.
fn prop_options(value: &Value) -> Option<PropOptions> {
    let Some(Value::Object(m)) = value.get("mangle") else {
        return None;
    };
    let p = m.get("properties").filter(|p| truthy(p))?;
    let empty = serde_json::Map::new();
    let p = p.as_object().unwrap_or(&empty);
    let flag = |k: &str| p.get(k).is_some_and(truthy);
    let mut out = PropOptions {
        builtins: flag("builtins"),
        only_cache: flag("only_cache"),
        undeclared: flag("undeclared"),
        only_annotated: flag("only_annotated"),
        ..Default::default()
    };
    out.keep_quoted = match p.get("keep_quoted") {
        Some(Value::String(s)) if s == "strict" => KeepQuoted::Strict,
        Some(v) if truthy(v) => KeepQuoted::On,
        _ => KeepQuoted::Off,
    };
    out.debug = match p.get("debug") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) => Some("null".into()),
        Some(other) => Some(other.to_string()),
    };
    out.regex = match p.get("regex") {
        Some(Value::String(s)) if !s.is_empty() => scope::js_regex(s, ""),
        Some(v) => regexp_option(v),
        None => None,
    };
    out.reserved = match p.get("reserved") {
        Some(Value::Array(names)) => names
            .iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    let cache = match p.get("cache") {
        Some(c) => Some(c.clone()),
        None => value.get("nameCache").filter(|c| truthy(c)).map(|c| {
            c.get("props")
                .cloned()
                .unwrap_or(Value::Object(Default::default()))
        }),
    };
    out.cache = cache.filter(truthy).map(|c| name_cache(&c));
    // An unknown `nth_identifier` falls back to the mangler's `base54`.
    out.nth_identifier = match nth_identifier_option(p.get("nth_identifier")) {
        scope::NthIdentifier::Base54 => None,
        other => Some(other),
    };
    Some(out)
}

/// terser `minify.js` `options.mangle` defaults and `scope.js`
/// `format_mangler_options`.
fn mangle_options(value: &Value) -> scope::MangleOptions {
    let mut opts = scope::MangleOptions::default();
    let Some(Value::Object(m)) = value.get("mangle") else {
        return opts;
    };
    let flag = |k: &str| m.get(k).is_some_and(truthy);
    opts.toplevel = flag("toplevel") || flag("module");
    opts.module = flag("module");
    opts.eval = flag("eval");
    opts.ie8 = flag("ie8");
    opts.safari10 = flag("safari10");
    opts.keep_fnames = keep_name_option(m.get("keep_fnames"));
    opts.keep_classnames = keep_name_option(m.get("keep_classnames"));
    if let Some(Value::Array(names)) = m.get("reserved") {
        opts.reserved = names
            .iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect();
    }
    let cache = match m.get("cache") {
        Some(c) => Some(c.clone()),
        // `cache: options.nameCache && (options.nameCache.vars || {})`
        None => value.get("nameCache").filter(|c| truthy(c)).map(|c| {
            c.get("vars")
                .cloned()
                .unwrap_or(Value::Object(Default::default()))
        }),
    };
    if let Some(cache) = cache.filter(truthy) {
        opts.cache = Some(name_cache(&cache));
    }
    opts.nth_identifier = nth_identifier_option(m.get("nth_identifier"));
    opts
}

/// Missing `mangle` is terser's default, which turns mangling on.
/// `false` leaves names alone. An object is a mangler config.
fn mangle_on(opts: &Options) -> bool {
    match opts.as_value().get("mangle") {
        Some(Value::Bool(false)) => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keeps_a_toplevel_binding() {
        let out = minify("var a = 1;", &Options::default()).unwrap();
        assert_eq!(out.code, "var a=1;");
        assert_eq!(out.map, None);
        assert_eq!(out.decoded_map, None);
    }

    #[test]
    fn source_map_true_returns_terser_shaped_json() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": true
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(out.code, "x();");
        assert_eq!(
            out.map,
            Some(Value::String(
                r#"{"version":3,"names":["x"],"sources":["0"],"mappings":"AAAAA"}"#.into()
            ))
        );
    }

    #[test]
    fn source_map_options_include_sources_urls_objects_and_decoded_segments() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "decoded_map": true,
            "sourceMap": {
                "filename": "bundle.js",
                "root": "/src",
                "includeSources": true,
                "asObject": true,
                "url": "bundle.js.map"
            }
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(out.code, "x();\n//# sourceMappingURL=bundle.js.map");
        let map = out.map.unwrap();
        assert_eq!(map["file"], "bundle.js");
        assert_eq!(map["sourceRoot"], "/src");
        assert_eq!(map["sourcesContent"], serde_json::json!(["x()"]));
        assert_eq!(
            out.decoded_map.unwrap()["mappings"],
            serde_json::json!([[[0, 0, 0, 0, 0]]])
        );
    }

    #[test]
    fn source_map_content_composes_upstream_positions_and_sources() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {
                "asObject": true,
                "includeSources": true,
                "content": {
                    "version": 3,
                    "sources": ["src/original.js"],
                    "names": ["upstreamName"],
                    "mappings": "AAAAA",
                    "sourcesContent": ["original source"]
                }
            }
        }));
        let out = minify("x()", &opts).unwrap();
        let map = out.map.unwrap();
        assert_eq!(map["sources"], serde_json::json!(["src/original.js"]));
        assert_eq!(map["names"], serde_json::json!(["upstreamName"]));
        assert_eq!(
            map["sourcesContent"],
            serde_json::json!(["original source"])
        );
    }

    #[test]
    fn source_map_composes_nested_indexed_input_maps_through_minify() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {
                "asObject": true,
                "includeSources": true,
                "content": {
                    "version": 3,
                    "sections": [{
                        "offset": {"line": 0, "column": 0},
                        "map": {
                            "version": 3,
                            "sections": [{
                                "offset": {"line": 0, "column": 0},
                                "map": {
                                    "version": 3,
                                    "sourceRoot": "src",
                                    "sources": ["original.js"],
                                    "names": ["originalName"],
                                    "mappings": "AAAAA",
                                    "sourcesContent": ["original source"]
                                }
                            }]
                        }
                    }]
                }
            }
        }));
        let out = minify("x()", &opts).unwrap();
        let map = out.map.unwrap();
        assert_eq!(map["sources"], serde_json::json!(["src/original.js"]));
        assert_eq!(map["names"], serde_json::json!(["originalName"]));
        assert_eq!(
            map["sourcesContent"],
            serde_json::json!(["original source"])
        );
    }

    #[test]
    fn source_map_inline_url_embeds_generated_map() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {"url": "inline"}
        }));
        let out = minify("x()", &opts).unwrap();
        assert!(out
            .code
            .starts_with("x();\n//# sourceMappingURL=data:application/json;charset=utf-8;base64,"));
        assert!(out.map.is_some());
    }

    #[test]
    fn source_map_false_keeps_map_disabled() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": false,
            "decoded_map": true
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(out.code, "x();");
        assert_eq!(out.map, None);
        assert_eq!(out.decoded_map, None);
    }

    #[test]
    fn source_map_tracks_multiline_original_positions_and_utf16_columns() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "decoded_map": true,
            "sourceMap": true
        }));
        let out = minify("x=\"😀\";\ny();", &opts).unwrap();
        assert_eq!(out.code, "x=\"😀\";y();");
        let decoded_map = out.decoded_map.unwrap();
        let segments = decoded_map["mappings"].as_array().unwrap()[0]
            .as_array()
            .unwrap();
        let positions = segments
            .iter()
            .map(|segment| {
                let segment = segment.as_array().unwrap();
                (
                    segment[0].as_u64().unwrap(),
                    segment[2].as_u64().unwrap(),
                    segment[3].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(positions, vec![(0, 0, 0), (2, 0, 2), (7, 1, 0)]);
    }
}
