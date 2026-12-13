#![forbid(unsafe_code)]
#![recursion_limit = "256"]

//! Public minify API. The harness compares this function's output, byte for
//! byte, with terser 5.46.2.

pub use scope::WeightedIdentifierMangler;
use serde_json::Value;
mod source_map;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: malloc::Mimalloc = malloc::Mimalloc;
use scope::propmangle::{self, KeepQuoted, PropOptions};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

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

/// Rust callbacks for function-valued Terser options.
///
/// Callbacks are invoked only when the corresponding JSON option is a tagged
/// function value. They are shared between the variable and property manglers
/// only when both callback fields are set explicitly.
#[derive(Clone, Default)]
pub struct MinifyCallbacks {
    /// Predicate for a compressor call node passed to `compress.pure_funcs`.
    pub pure_funcs: Option<Arc<dyn Fn(&ast::N) -> bool + Send + Sync>>,
    /// Predicate for a top-level binding name passed to `compress.top_retain`.
    pub top_retain: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    /// Filter for each comment passed to `format.comments`.
    pub comments: Option<Arc<dyn Fn(&ast::Comment) -> bool + Send + Sync>>,
    /// Full comment filter signature. Takes precedence over `comments`.
    pub comments_with_node: Option<Arc<dyn Fn(&ast::N, &ast::Comment) -> bool + Send + Sync>>,
    /// Frequency-aware variable mangling. Takes precedence over `nth_identifier`.
    pub weighted_identifier: Option<Arc<dyn WeightedIdentifierMangler>>,
    /// Custom `nth_identifier.get(n)` for variable and class mangling.
    pub nth_identifier: Option<Arc<dyn Fn(i32) -> String + Send + Sync>>,
    /// Custom `nth_identifier.get(n)` for property mangling.
    pub property_nth_identifier: Option<Arc<dyn Fn(i32) -> String + Send + Sync>>,
}

/// Rust forms corresponding to the input shapes accepted by `terser.minify`.
pub enum MinifyInput<'a> {
    /// One source string, whose source-map key is `"0"`.
    Code(&'a str),
    /// Ordered named source files, optionally appended to an existing top-level AST.
    Files {
        files: Vec<(String, String)>,
        toplevel: Option<ast::N>,
    },
    /// An already parsed top-level AST.
    Ast(ast::N),
}

impl<'a> From<&'a str> for MinifyInput<'a> {
    fn from(source: &'a str) -> Self {
        Self::Code(source)
    }
}

impl<'a> From<&'a String> for MinifyInput<'a> {
    fn from(source: &'a String) -> Self {
        Self::Code(source)
    }
}

impl From<Vec<String>> for MinifyInput<'_> {
    fn from(sources: Vec<String>) -> Self {
        sources
            .into_iter()
            .enumerate()
            .map(|(index, source)| (index.to_string(), source))
            .collect::<Vec<_>>()
            .into()
    }
}

impl From<Vec<(String, String)>> for MinifyInput<'_> {
    fn from(files: Vec<(String, String)>) -> Self {
        Self::Files {
            files,
            toplevel: None,
        }
    }
}

impl From<ast::N> for MinifyInput<'_> {
    fn from(tree: ast::N) -> Self {
        Self::Ast(tree)
    }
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
#[derive(Debug, Clone)]
pub struct Output {
    /// Generated JavaScript, or `None` when `format.code` is false.
    pub code: Option<String>,
    /// The minified AST when `format.ast` is true.
    pub ast: Option<ast::N>,
    /// Generated source map: a JSON string by default, or an object with `asObject`.
    pub map: Option<Value>,
    /// Decoded source-map segments, returned whenever source-map generation is enabled.
    pub decoded_map: Option<Value>,
    /// Updated `nameCache` data; `minify_mut` also writes it back into `Options`.
    pub updated_name_cache: Option<Value>,
    /// Per-phase durations in seconds when `timings` is enabled.
    pub timings: Option<BTreeMap<String, f64>>,
}

/// Failure from [`minify`].
///
/// A syntax error carries what terser's `JS_Parse_Error` does: `name` `SyntaxError`, `line`,
/// `col`, `pos` (an offset in UTF-16 code units) and `filename` (`"0"`, the key terser gives a
/// single string input). The board matches the oracle's canonical error text on `name`,
/// `message`, `line` and `col`. Other failures use name `Error`, or the JavaScript error's
/// name, and have no position.
#[derive(Clone, PartialEq, Eq)]
pub struct MinifyError {
    name: String,
    message: String,
    line: Option<i64>,
    col: Option<i64>,
    pos: Option<i64>,
    filename: Option<String>,
    defs: Option<Value>,
}

impl MinifyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            name: "Error".into(),
            message: message.into(),
            line: None,
            col: None,
            pos: None,
            filename: None,
            defs: None,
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
            defs: None,
        }
    }

    /// terser's `DefaultsError`: the option `key` is not one `parse` takes.
    fn not_supported(key: &str, defs: Value) -> Self {
        Self {
            name: "DefaultsError".into(),
            message: format!("`{key}` is not a supported option"),
            line: None,
            col: None,
            pos: None,
            filename: None,
            defs: Some(defs),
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
            defs: None,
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

    /// Supported options exposed by terser's `DefaultsError`.
    pub fn defs(&self) -> Option<&Value> {
        self.defs.as_ref()
    }

    fn with_filename(mut self, filename: Option<&str>) -> Self {
        if self.name == "SyntaxError" {
            self.filename = filename.map(str::to_owned);
        }
        self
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

/// Minify a source string, a vector of sources (numbered from zero), ordered
/// filename/source pairs, or an AST. All forms also accept explicit [`MinifyInput`].
pub fn minify<'a>(src: impl Into<MinifyInput<'a>>, opts: &Options) -> Result<Output, MinifyError> {
    minify_input(src.into(), opts)
}

/// Synchronous counterpart of upstream Terser's `minify_sync`.
///
/// The Rust implementation is synchronous already, so this is a named API alias.
pub fn minify_sync<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &Options,
) -> Result<Output, MinifyError> {
    minify(src, opts)
}

/// Minify with Rust closures for function-valued Terser options.
pub fn minify_with_callbacks<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &Options,
    callbacks: &MinifyCallbacks,
) -> Result<Output, MinifyError> {
    minify_input_with_callbacks(src.into(), opts, callbacks)
}

/// Minify and write the updated name cache back into the mutable options object.
pub fn minify_mut<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &mut Options,
) -> Result<Output, MinifyError> {
    minify_mut_with_callbacks(src, opts, &MinifyCallbacks::default())
}

/// Minify and write back the name cache, with function-valued options implemented by closures.
pub fn minify_mut_with_callbacks<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &mut Options,
    callbacks: &MinifyCallbacks,
) -> Result<Output, MinifyError> {
    minify_mut_with_callbacks_and_source_map_resolver(src, opts, callbacks, None)
}

/// Resolve external map sections and apply callbacks, committing cache changes only on success.
pub fn minify_mut_with_callbacks_and_source_map_resolver<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &mut Options,
    callbacks: &MinifyCallbacks,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<Output, MinifyError> {
    let output =
        minify_input_with_callbacks_and_source_map_resolver(src.into(), opts, callbacks, resolver)?;
    if let Some(cache) = &output.updated_name_cache {
        opts.value["nameCache"] = cache.clone();
    }
    Ok(output)
}

/// Minify one of the source, named-file, or AST input forms.
pub fn minify_input(input: MinifyInput<'_>, opts: &Options) -> Result<Output, MinifyError> {
    minify_input_inner(input, opts, None)
}

/// Minify any input form with Rust closures for function-valued Terser options.
pub fn minify_input_with_callbacks(
    input: MinifyInput<'_>,
    opts: &Options,
    callbacks: &MinifyCallbacks,
) -> Result<Output, MinifyError> {
    minify_input_inner_with_callbacks(input, opts, None, Some(callbacks))
}

/// Minify any input form with Rust option callbacks and a source-map URL resolver.
pub fn minify_input_with_callbacks_and_source_map_resolver(
    input: MinifyInput<'_>,
    opts: &Options,
    callbacks: &MinifyCallbacks,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<Output, MinifyError> {
    minify_input_inner_with_callbacks(input, opts, resolver, Some(callbacks))
}

/// Minify named source files in the supplied order.
pub fn minify_files(files: Vec<(String, String)>, opts: &Options) -> Result<Output, MinifyError> {
    minify_input(
        MinifyInput::Files {
            files,
            toplevel: None,
        },
        opts,
    )
}

/// Append named source files to an existing top-level AST before minifying.
pub fn minify_files_with_toplevel(
    files: Vec<(String, String)>,
    toplevel: ast::N,
    opts: &Options,
) -> Result<Output, MinifyError> {
    minify_input(
        MinifyInput::Files {
            files,
            toplevel: Some(toplevel),
        },
        opts,
    )
}

/// Minify an already parsed top-level AST.
pub fn minify_ast(tree: ast::N, opts: &Options) -> Result<Output, MinifyError> {
    minify_input(MinifyInput::Ast(tree), opts)
}

/// Minify with a resolver for URL-backed sections in `sourceMap.content`.
///
/// The resolver returns the parsed version-3 source map for the requested URL. Resolver failures
/// are propagated as minification errors; recursive URL sections are rejected.
pub fn minify_with_source_map_resolver<'a>(
    src: impl Into<MinifyInput<'a>>,
    opts: &Options,
    resolver: &impl Fn(&str) -> Result<Value, String>,
) -> Result<Output, MinifyError> {
    minify_input_inner(src.into(), opts, Some(resolver))
}

/// Minify with a resolver for URL-backed sections in `sourceMap.content`.
pub fn minify_input_with_source_map_resolver(
    input: MinifyInput<'_>,
    opts: &Options,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<Output, MinifyError> {
    minify_input_inner(input, opts, resolver)
}

fn minify_input_inner(
    input: MinifyInput<'_>,
    opts: &Options,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
) -> Result<Output, MinifyError> {
    minify_input_inner_with_callbacks(input, opts, resolver, None)
}

fn minify_input_inner_with_callbacks(
    input: MinifyInput<'_>,
    opts: &Options,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
    callbacks: Option<&MinifyCallbacks>,
) -> Result<Output, MinifyError> {
    if !opts.as_value().get("timings").is_some_and(truthy) {
        return minify_input_inner_impl(input, opts, resolver, callbacks);
    }

    let profile_was_enabled = ast::prof::enabled();
    let previous_profile = ast::prof::take();
    ast::prof::enable(true);
    let start = std::time::Instant::now();
    let result = minify_input_inner_impl(input, opts, resolver, callbacks);
    let total_seconds = start.elapsed().as_secs_f64();
    let measured = ast::prof::take();
    ast::prof::enable(profile_was_enabled);
    for (name, elapsed, calls) in previous_profile {
        ast::prof::add_many(name, elapsed, calls);
    }

    result.map(|mut output| {
        let phase_seconds = |name: &str| {
            measured
                .iter()
                .filter(|(phase, _, _)| *phase == name)
                .map(|(_, elapsed, _)| elapsed.as_secs_f64())
                .sum::<f64>()
        };
        let scope_seconds = phase_seconds("mangle.walk") + phase_seconds("mangle.resolve");
        let mut timings = BTreeMap::new();
        timings.insert("parse".into(), phase_seconds("parse"));
        timings.insert("rename".into(), phase_seconds("rename"));
        timings.insert("compress".into(), phase_seconds("compress"));
        timings.insert("scope".into(), scope_seconds);
        timings.insert(
            "mangle".into(),
            (phase_seconds("mangle") - scope_seconds).max(0.0),
        );
        timings.insert("properties".into(), phase_seconds("properties"));
        timings.insert("format".into(), phase_seconds("print"));
        timings.insert("total".into(), total_seconds);
        output.timings = Some(timings);
        output
    })
}

fn minify_input_inner_impl(
    input: MinifyInput<'_>,
    opts: &Options,
    resolver: Option<&dyn Fn(&str) -> Result<Value, String>>,
    callbacks: Option<&MinifyCallbacks>,
) -> Result<Output, MinifyError> {
    // Keep an appended or supplied tree's ids distinct from nodes minted during this call.
    let supplied_ast = matches!(&input, MinifyInput::Ast(_));
    let existing_tree = match &input {
        MinifyInput::Ast(tree) => Some(tree),
        MinifyInput::Files {
            toplevel: Some(tree),
            ..
        } => Some(tree),
        _ => None,
    };
    let has_existing_tree = existing_tree.is_some();
    if let Some(tree) = existing_tree {
        ast::reserve_ids(tree);
    } else {
        ast::reset_ids();
    }
    ast::take_early_check();
    validate_options(opts.as_value())?;
    let comments = ast::comments_noted();
    let (mut ast, source_files) = ast::prof::time("parse", || parse_input(input, opts.as_value()))?;
    let resolved = resolve_options(opts.as_value());
    ast = ast::prof::time("rename", || apply_wrappers(ast, opts.as_value()))?;
    // terser's `figure_out_scope` throws on a name declared twice where a scope may not hold it,
    // on an `import` or `export` below the top level, and on a label out of scope. The compressor
    // runs it first, `mangle` otherwise; with neither it does not run at all.
    let compress_on = !matches!(resolved.get("compress"), Some(Value::Bool(false)));
    if compress_on {
        validate_section(resolved.get("compress"), "compress")?;
    }
    // The `Compressor` constructor parses the `@` values of `compress.global_defs` as expressions
    // (a parse of its own: no file) and throws what the parser throws.
    if compress_on {
        if let Some(Value::Object(defs)) =
            resolved.get("compress").and_then(|c| c.get("global_defs"))
        {
            for (_, value) in defs.iter().filter(|(k, _)| k.starts_with('@')) {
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
    if !matches!(ast.data, ast::Data::Toplevel { .. }) {
        if compress_on {
            return Err(MinifyError::thrown(
                "TypeError",
                "toplevel.resolve_defines is not a function",
            ));
        }
        if mangle_on(opts) {
            return Err(MinifyError::thrown(
                "TypeError",
                "toplevel.figure_out_scope is not a function",
            ));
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
    } else if compress_on && (has_existing_tree || ast::take_early_check()) {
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
    let pure_funcs_callback = is_tagged_function(
        resolved
            .get("compress")
            .and_then(|compress| compress.get("pure_funcs")),
    )
    .then(|| callbacks.and_then(|callbacks| callbacks.pure_funcs.clone()))
    .flatten();
    let top_retain_callback = is_tagged_function(
        resolved
            .get("compress")
            .and_then(|compress| compress.get("top_retain")),
    )
    .then(|| callbacks.and_then(|callbacks| callbacks.top_retain.clone()))
    .flatten();
    let ast = {
        let compressed = ast::prof::time("compress", || {
            compress::compress_with_callbacks(
                &ast,
                &resolved,
                pure_funcs_callback,
                top_retain_callback,
            )
        });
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
    let mut format = codegen::OutputOptions::from_minify(opts.as_value());
    if is_tagged_function(
        resolved
            .get("format")
            .and_then(|format| format.get("comments")),
    ) {
        if let Some(callback) = callbacks.and_then(|c| c.comments_with_node.clone()) {
            format.comments = codegen::Comments::NodeCallback(callback);
        } else if let Some(callback) = callbacks.and_then(|callbacks| callbacks.comments.clone()) {
            format.comments = codegen::Comments::Callback(callback);
        }
    }
    let code_enabled = !resolved
        .get("format")
        .and_then(|format| format.get("code"))
        .is_some_and(|code| !truthy(code));
    let ast_requested = resolved
        .get("format")
        .and_then(|format| format.get("ast"))
        .is_some_and(truthy);
    let source_map_value = opts.as_value().get("sourceMap");
    let source_map_enabled = code_enabled && source_map::enabled(source_map_value);
    let source_map_options =
        source_map::SourceMapOptions::from_value(source_map_value.unwrap_or(&Value::Null));
    if supplied_ast && source_map_enabled && source_map_options.include_sources {
        return Err(MinifyError::new("original source content unavailable"));
    }
    let print = || {
        minify_print(
            opts,
            &resolved,
            ast,
            props,
            annotated,
            &format,
            source_map_enabled,
            code_enabled,
            ast_requested,
            callbacks,
        )
    };
    // A supplied AST can contain comments parsed before this call.
    let (mut code, mappings, output_ast, cache_update) = if has_existing_tree {
        print()
    } else {
        let (all, some) = ast::comments_noted();
        codegen::with_comment_counts(all - comments.0, some - comments.1, print)
    }?;
    let (map, decoded_map) = if source_map_enabled {
        let (map_object, decoded_object, map_json) = source_map::encode(
            &mappings,
            &source_map_options,
            source_files
                .first()
                .map_or("", |(_, source)| source.as_str()),
            &source_files,
            resolver,
        )
        .map_err(MinifyError::new)?;
        let code = code
            .as_mut()
            .expect("source-map generation requires printed code");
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
        (Some(map), Some(decoded_object))
    } else {
        (None, None)
    };
    let updated_name_cache = update_name_cache(opts.as_value(), cache_update);
    Ok(Output {
        code,
        ast: output_ast,
        map,
        decoded_map,
        updated_name_cache,
        timings: None,
    })
}

fn parse_input(
    input: MinifyInput<'_>,
    options: &Value,
) -> Result<(ast::N, Vec<(String, String)>), MinifyError> {
    let (files, toplevel) = match input {
        MinifyInput::Ast(tree) => {
            if !matches!(tree.data, ast::Data::Toplevel { .. }) {
                return Err(MinifyError::thrown(
                    "TypeError",
                    "minify input AST must be an AST_Toplevel",
                ));
            }
            return Ok((tree, Vec::new()));
        }
        MinifyInput::Code(source) => (vec![("0".into(), std::borrow::Cow::Borrowed(source))], None),
        MinifyInput::Files { files, toplevel } => (
            files
                .into_iter()
                .map(|(name, source)| (name, std::borrow::Cow::Owned(source)))
                .collect(),
            toplevel,
        ),
    };
    if files.is_empty() {
        return Err(MinifyError::new("no source file given"));
    }
    validate_section(options.get("parse"), "parse")?;
    let mut settings = parser::ParseOptions::from_minify(options);
    let expression = options["parse"]["expression"].as_bool() == Some(true);
    let inline = options["sourceMap"]["content"] == "inline";
    let retain = inline || truthy(&options["sourceMap"]["includeSources"]);
    let multiple = files.len() > 1;
    let mut sources = Vec::new();
    let mut result = toplevel;
    let mut body = Vec::new();
    let mut start = None;
    if let Some(tree) = &result {
        let ast::Data::Toplevel { body: existing } = &tree.data else {
            return Err(MinifyError::thrown(
                "TypeError",
                "parse.toplevel must be an AST_Toplevel",
            ));
        };
        body.extend(existing.iter().cloned());
        start = tree.start.clone();
    }
    let append = multiple || result.is_some();
    for (filename, source) in files {
        settings.source_file = Some(filename.clone());
        let tree = if expression {
            parser::parse_expression_with(&source, &settings)
        } else {
            parser::parse_with(&source, &settings)
        }
        .map_err(|error| parse_error(error).with_filename(Some(&filename)))?;
        if inline && multiple {
            return Err(MinifyError::new(
                "inline source map only works with singular input",
            ));
        }
        if retain {
            sources.push((filename, source.into_owned()));
        }
        if append && !expression {
            let ast::Data::Toplevel { body: statements } = &tree.data else {
                unreachable!()
            };
            if start.is_none() {
                start = tree.start.clone();
            }
            body.extend(statements.iter().cloned());
        }
        result = Some(tree);
    }
    let mut tree = result.expect("nonempty input");
    if append && !expression {
        tree = ast::Node::spanned(start, tree.end.clone(), ast::Data::Toplevel { body });
    }
    Ok((tree, sources))
}

fn apply_wrappers(mut tree: ast::N, options: &Value) -> Result<ast::N, MinifyError> {
    if let Some(wrap) = options.get("wrap").filter(|value| truthy(value)) {
        let name = wrap
            .as_str()
            .map_or_else(|| wrap.to_string(), str::to_owned);
        let source = format!(
            "(function(exports){{__TERSER_PORT_ORIGINAL__();}})(typeof {name}==\"undefined\"?{name}={{}}:{name});"
        );
        tree = wrap_tree(tree, &source)?;
    }

    if let Some(enclose) = options.get("enclose").filter(|value| truthy(value)) {
        let spec = enclose.as_str().unwrap_or("");
        let (args, values) = spec.split_once(':').unwrap_or((spec, ""));
        let source = format!("(function({args}){{__TERSER_PORT_ORIGINAL__();}})({values});");
        tree = wrap_tree(tree, &source)?;
    }
    Ok(tree)
}

fn wrap_tree(tree: ast::N, source: &str) -> Result<ast::N, MinifyError> {
    let mut parse_options = parser::ParseOptions::default();
    parse_options.source_file = Some(String::new());
    let wrapper = parser::parse_with(source, &parse_options)
        .map_err(parse_error)
        .map_err(MinifyError::without_filename)?;
    let ast::Data::Toplevel { body: wrapper_body } = &wrapper.data else {
        return Err(MinifyError::new(
            "wrapper parser returned a non-toplevel AST",
        ));
    };
    let Some(statement) = wrapper_body.first() else {
        return Err(MinifyError::new("wrapper parser returned an empty AST"));
    };
    let ast::Data::Simple { body: expression } = &statement.data else {
        return Err(MinifyError::new(
            "wrapper parser returned an invalid statement",
        ));
    };
    let ast::Data::Call {
        expr: callee,
        args: call_args,
        optional,
        is_new,
    } = &expression.data
    else {
        return Err(MinifyError::new("wrapper parser returned an invalid call"));
    };
    let ast::Data::Func {
        kind,
        name,
        args: function_args,
        async_,
        generator,
        ..
    } = &callee.data
    else {
        return Err(MinifyError::new(
            "wrapper parser returned an invalid function",
        ));
    };
    let ast::Data::Toplevel { body } = &tree.data else {
        return Err(MinifyError::thrown(
            "TypeError",
            "minify input AST must be an AST_Toplevel",
        ));
    };

    let function = callee.rebuild(ast::Data::Func {
        kind: *kind,
        name: name.clone(),
        args: function_args.clone(),
        body: body.clone(),
        async_: *async_,
        generator: *generator,
    });
    let call = expression.rebuild(ast::Data::Call {
        expr: function,
        args: call_args.clone(),
        optional: *optional,
        is_new: *is_new,
    });
    let statement = statement.rebuild(ast::Data::Simple { body: call });
    Ok(wrapper.rebuild(ast::Data::Toplevel {
        body: vec![statement],
    }))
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
        let error = MinifyError::syntax(err.message, err.line, err.col, err.pos);
        err.filename.as_deref().map_or(error.clone(), |filename| {
            error.with_filename(Some(filename))
        })
    } else {
        MinifyError::thrown(err.name, err.message)
    }
}

/// The mangle and print steps of [`minify`].
fn minify_print(
    opts: &Options,
    resolved: &Value,
    ast: ast::N,
    mut props: Option<PropOptions>,
    annotated: Option<std::collections::HashSet<String>>,
    format: &codegen::OutputOptions,
    collect_mappings: bool,
    code_enabled: bool,
    ast_requested: bool,
    callbacks: Option<&MinifyCallbacks>,
) -> Result<
    (
        Option<String>,
        Vec<codegen::Mapping>,
        Option<ast::N>,
        CacheUpdate,
    ),
    MinifyError,
> {
    let validate_format = || {
        if !code_enabled {
            return Ok(());
        }
        validate_section(resolved.get("format"), "format")?;
        if !collect_mappings
            && resolved
                .get("format")
                .and_then(|format| format.get("source_map"))
                .is_some_and(truthy)
        {
            return Err(MinifyError::thrown(
                "TypeError",
                "format_options.source_map.destroy is not a function",
            ));
        }
        Ok(())
    };
    let custom_identifier = is_tagged_function(
        resolved
            .get("mangle")
            .and_then(|mangle| mangle.get("nth_identifier"))
            .and_then(|value| value.get("get")),
    );
    let property_identifier_callback = is_tagged_function(
        resolved
            .get("mangle")
            .and_then(|mangle| mangle.get("properties"))
            .and_then(|properties| properties.get("nth_identifier"))
            .and_then(|value| value.get("get")),
    )
    .then(|| callbacks.and_then(|callbacks| callbacks.property_nth_identifier.clone()))
    .flatten();
    if mangle_on(opts) {
        let mut mopts = mangle_options(resolved);
        if let Some(callbacks) = callbacks.filter(|_| custom_identifier) {
            if let Some(weighted) = &callbacks.weighted_identifier {
                mopts.nth_identifier = scope::NthIdentifier::Weighted(weighted.clone());
            } else if let Some(callback) = &callbacks.nth_identifier {
                mopts.nth_identifier = scope::NthIdentifier::Callback(callback.clone());
            }
        }
        mopts.properties = props.is_some();
        // Without property mangling the tree printed is the tree mangled, so the mangler's
        // own print can be the output (`Mangled::code`).
        // A speculative template print must not invoke a user filter twice.
        let custom_comments = matches!(
            format.comments,
            codegen::Comments::Callback(_) | codegen::Comments::NodeCallback(_)
        );
        let fused = (props.is_none() && !collect_mappings && code_enabled && !custom_comments)
            .then_some(format);
        if let (Some(props), Some(callback)) = (props.as_mut(), property_identifier_callback) {
            props.nth_identifier = Some(scope::NthIdentifier::Callback(callback));
        }
        let mut mangled =
            ast::prof::time("mangle", || scope::mangle_and_print(&ast, &mopts, fused))
                .map_err(scope_error)?;
        let mut cache_update = CacheUpdate::default();
        if opts.as_value().get("nameCache").is_some_and(truthy) {
            cache_update.vars = Some(std::mem::take(&mut mangled.cache));
        }
        let property_ast = match &props {
            Some(props) => {
                let annotated = annotated.unwrap_or_else(|| propmangle::find_annotated_props(&ast));
                let facts = propmangle::ScopeFacts {
                    undeclared: &mangled.undeclared,
                    mangled: &mangled.names,
                    base54: &mangled.base54,
                };
                let (tree, cache) = ast::prof::time("properties", || {
                    propmangle::mangle_properties_with_cache(&ast, props, &annotated, facts)
                });
                if opts.as_value().get("nameCache").is_some_and(truthy) {
                    cache_update.props = Some(cache);
                }
                tree
            }
            None => ast.clone(),
        };
        let output_ast = ast_requested
            .then(|| apply_symbol_mangles(&property_ast, &mangled.names, &mangled.privates));
        validate_format()?;
        let printed = if !code_enabled {
            (None, Vec::new())
        } else {
            match mangled.code.take() {
                Some(code) => {
                    if std::env::var_os("TERSER_CHECK_FREQ").is_some() || cfg!(debug_assertions) {
                        let twice = codegen::print_mangled_with(
                            &property_ast,
                            &mangled.names,
                            &mangled.privates,
                            format,
                        );
                        assert!(
                            twice == code,
                            "print: the template with the new names differs from the print with them"
                        );
                    }
                    (Some(code), Vec::new())
                }
                None if collect_mappings => {
                    let (code, mappings) = ast::prof::time("print", || {
                        codegen::print_mangled_with_mappings(
                            &property_ast,
                            &mangled.names,
                            &mangled.privates,
                            format,
                        )
                    });
                    (Some(code), mappings)
                }
                None => (
                    Some(ast::prof::time("print", || {
                        codegen::print_mangled_with(
                            &property_ast,
                            &mangled.names,
                            &mangled.privates,
                            format,
                        )
                    })),
                    Vec::new(),
                ),
            }
        };
        ast::prof::time("drop", || drop((ast, property_ast, mangled)));
        Ok((printed.0, printed.1, output_ast, cache_update))
    } else {
        validate_format()?;
        let printed = if !code_enabled {
            (None, Vec::new())
        } else if collect_mappings {
            let (code, mappings) =
                ast::prof::time("print", || codegen::print_with_mappings(&ast, format));
            (Some(code), mappings)
        } else {
            (
                Some(ast::prof::time("print", || {
                    codegen::print_with(&ast, format)
                })),
                Vec::new(),
            )
        };
        let output_ast = ast_requested.then(|| ast.clone());
        ast::prof::time("drop", || drop(ast));
        Ok((printed.0, printed.1, output_ast, CacheUpdate::default()))
    }
}

#[derive(Default)]
struct CacheUpdate {
    vars: Option<HashMap<String, String>>,
    props: Option<HashMap<String, String>>,
}

fn apply_symbol_mangles(
    root: &ast::N,
    names: &codegen::Names,
    privates: &HashMap<String, String>,
) -> ast::N {
    fn walk(node: &ast::N, names: &codegen::Names, privates: &HashMap<String, String>) -> ast::N {
        let mut mapped = ast::map_children_same(node, &mut |child| walk(child, names, privates));
        let (original, replacement) = match &mapped.data {
            ast::Data::Symbol {
                name,
                kind: ast::SymKind::Private,
                ..
            }
            | ast::Data::Dot {
                prop: name,
                private: true,
                ..
            }
            | ast::Data::Prop {
                key: ast::Key::Private(name),
                ..
            }
            | ast::Data::Field {
                key: ast::Key::Private(name),
                ..
            } => (name, privates.get(name).map(String::as_str)),
            ast::Data::Symbol { name, .. } => (name, names.get(std::rc::Rc::as_ptr(node) as usize)),
            _ => return mapped,
        };
        if let Some(renamed) = replacement.filter(|name| *name != original) {
            let mut data = mapped.data.clone();
            match &mut data {
                ast::Data::Symbol { name, .. }
                | ast::Data::Dot { prop: name, .. }
                | ast::Data::Prop {
                    key: ast::Key::Private(name),
                    ..
                }
                | ast::Data::Field {
                    key: ast::Key::Private(name),
                    ..
                } => *name = renamed.to_owned(),
                _ => unreachable!(),
            }
            mapped = mapped.rebuild(data);
        }
        mapped
    }
    walk(root, names, privates)
}

fn update_name_cache(options: &Value, update: CacheUpdate) -> Option<Value> {
    if !options.get("nameCache").is_some_and(truthy) {
        return None;
    }
    let mut cache = options
        .get("nameCache")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(vars) = update.vars {
        cache.insert("vars".into(), cache_to_json(vars));
    }
    if let Some(props) = update.props {
        cache.insert("props".into(), cache_to_json(props));
    }
    Some(Value::Object(cache))
}

fn cache_to_json(cache: HashMap<String, String>) -> Value {
    let props: serde_json::Map<String, Value> = cache
        .into_iter()
        .map(|(name, mangled)| (format!("${name}"), Value::String(mangled)))
        .collect();
    serde_json::json!({"props": Value::Object(props)})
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

fn validate_options(value: &Value) -> Result<(), MinifyError> {
    let Some(options) = value.as_object() else {
        return Ok(());
    };
    let top = option_defaults("top");
    check_keys(options, &top, &[])?;
    if options.get("format").is_some_and(truthy) && options.get("output").is_some_and(truthy) {
        return Err(MinifyError::new(
            "Please only specify either output or format option, preferrably format.",
        ));
    }

    validate_section(options.get("mangle"), "mangle")?;
    if let Some(Value::Object(mangle)) = options.get("mangle") {
        if let Some(Value::Object(properties)) = mangle.get("properties") {
            if properties.is_empty() || properties.values().any(truthy) {
                let defaults = option_defaults("properties");
                check_keys(properties, &defaults, &[])?;
            }
        }
    }
    validate_section(options.get("sourceMap"), "sourceMap")?;
    Ok(())
}

fn validate_section(value: Option<&Value>, section: &str) -> Result<(), MinifyError> {
    let Some(Value::Object(options)) = value else {
        return Ok(());
    };
    let defaults = option_defaults(section);
    let extras = if section == "format" || section == "output" {
        &["ast", "code"][..]
    } else {
        &[][..]
    };
    check_keys(options, &defaults, extras)
}

fn check_keys(
    options: &serde_json::Map<String, Value>,
    defaults: &Value,
    extras: &[&str],
) -> Result<(), MinifyError> {
    let supported = defaults
        .as_object()
        .expect("option defaults must be an object");
    if let Some(key) = options
        .keys()
        .find(|key| !supported.contains_key(*key) && !extras.contains(&key.as_str()))
    {
        return Err(MinifyError::not_supported(key, defaults.clone()));
    }
    Ok(())
}

fn option_defaults(section: &str) -> Value {
    use serde_json::json;
    match section {
        "top" => json!({
            "compress": {}, "ecma": null, "enclose": false, "ie8": false,
            "keep_classnames": null, "keep_fnames": false,
            "mangle": {}, "module": false, "nameCache": null, "output": null,
            "format": null, "parse": {}, "rename": null, "safari10": false, "sourceMap": false,
            "spidermonkey": false, "timings": false, "toplevel": false,
            "warnings": false, "wrap": false
        }),
        "parse" => json!({
            "bare_returns": false, "ecma": null, "expression": false,
            "filename": null, "html5_comments": true, "module": false,
            "shebang": true, "strict": false, "toplevel": null
        }),
        "compress" => json!({
            "arguments": false, "arrows": true, "booleans": true,
            "booleans_as_integers": false, "collapse_vars": true, "comparisons": true,
            "computed_props": true, "conditionals": true, "dead_code": true,
            "defaults": true, "directives": true, "drop_console": false,
            "drop_debugger": true, "ecma": 5, "evaluate": true, "expression": false,
            "global_defs": false, "hoist_funs": false, "hoist_props": true,
            "hoist_vars": false, "ie8": false, "if_return": true, "inline": true,
            "join_vars": true, "keep_classnames": false, "keep_fargs": true,
            "keep_fnames": false, "keep_infinity": false, "lhs_constants": true,
            "loops": true, "module": false, "negate_iife": true, "passes": 1,
            "properties": true, "pure_getters": "strict", "pure_funcs": null,
            "pure_new": false, "reduce_funcs": true, "reduce_vars": true,
            "sequences": true, "side_effects": true, "switches": true,
            "top_retain": null, "toplevel": false, "typeofs": true, "unsafe": false,
            "unsafe_arrows": false, "unsafe_comps": false, "unsafe_Function": false,
            "unsafe_math": false, "unsafe_symbols": false, "unsafe_methods": false,
            "unsafe_proto": false, "unsafe_regexp": false, "unsafe_undefined": false,
            "unused": true, "warnings": false
        }),
        "mangle" => json!({
            "cache": null, "eval": false, "ie8": false, "keep_classnames": false,
            "keep_fnames": false, "module": false, "nth_identifier": {},
            "properties": false, "reserved": [], "safari10": false, "toplevel": false
        }),
        "properties" => json!({
            "builtins": false, "cache": null, "debug": false, "keep_quoted": false,
            "nth_identifier": {}, "only_cache": false, "regex": null, "reserved": null,
            "undeclared": false, "only_annotated": false
        }),
        "format" | "output" => json!({
            "ascii_only": false, "beautify": false, "braces": false, "comments": "some",
            "ecma": 5, "ie8": false, "indent_level": 4, "indent_start": 0,
            "inline_script": true, "keep_numbers": false, "keep_quoted_props": false,
            "max_line_len": false, "preamble": null, "preserve_annotations": false,
            "quote_keys": false, "quote_style": 0, "safari10": false,
            "semicolons": true, "shebang": true, "shorthand": null, "source_map": null, "webkit": false,
            "width": 80, "wrap_iife": false, "wrap_func_args": false, "_destroy_ast": false
        }),
        "sourceMap" => json!({
            "asObject": false, "content": null, "filename": null,
            "includeSources": false, "root": null, "url": null
        }),
        _ => unreachable!("unknown option section"),
    }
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
fn regexp_option(v: &Value) -> Option<regress::Regex> {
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

fn is_tagged_function(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .and_then(|object| object.get("__terser_type"))
        .and_then(Value::as_str)
        == Some("Function")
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
    fn unknown_options_return_terser_defaults_error_data() {
        let error = minify(
            "x()",
            &Options::new(serde_json::json!({
                "compress": {"unknown_option": true}
            })),
        )
        .unwrap_err();
        assert_eq!(error.name(), "DefaultsError");
        assert_eq!(
            error.message(),
            "`unknown_option` is not a supported option"
        );
        assert_eq!(error.defs().unwrap()["pure_getters"], "strict");
        assert_eq!(error.defs().unwrap()["unsafe"], false);
    }

    #[test]
    fn top_level_terser_shorthands_are_accepted_and_non_options_rejected() {
        let out = minify(
            "function LongName(){}",
            &Options::new(serde_json::json!({
                "ecma": 2020,
                "keep_classnames": true,
                "rename": true,
                "compress": false,
                "mangle": false
            })),
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("function LongName(){}"));

        let error = minify(
            "x()",
            &Options::new(serde_json::json!({"decoded_map": true})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "DefaultsError");
        assert_eq!(error.message(), "`decoded_map` is not a supported option");
    }

    #[test]
    fn conflicting_output_and_format_options_match_terser_error() {
        let error = minify(
            "x()",
            &Options::new(serde_json::json!({
                "format": {},
                "output": {}
            })),
        )
        .unwrap_err();
        assert_eq!(error.name(), "Error");
        assert_eq!(
            error.message(),
            "Please only specify either output or format option, preferrably format."
        );
    }

    #[test]
    fn option_errors_follow_terser_validation_phase_order() {
        let error = minify(
            "x()",
            &Options::new(serde_json::json!({
                "unknown": true,
                "format": {},
                "output": {}
            })),
        )
        .unwrap_err();
        assert_eq!(error.name(), "DefaultsError");
        assert_eq!(error.message(), "`unknown` is not a supported option");

        let error = minify(
            "let =;",
            &Options::new(serde_json::json!({"compress": {"bad": true}})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "SyntaxError");
        assert_eq!(error.message(), "Name expected");

        let error = minify(
            "let =;",
            &Options::new(serde_json::json!({"mangle": {"bad": true}})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "DefaultsError");
        assert_eq!(error.message(), "`bad` is not a supported option");

        let error = minify(
            "let =;",
            &Options::new(serde_json::json!({"format": {"bad": true}})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "SyntaxError");
        assert_eq!(error.message(), "Name expected");

        let out = minify(
            "x()",
            &Options::new(serde_json::json!({
                "compress": false,
                "format": {"code": false, "source_map": true, "also_bad": true}
            })),
        )
        .unwrap();
        assert!(out.code.is_none());
        assert!(out.map.is_none());
    }

    #[test]
    fn parse_expression_matches_minify_error_behavior() {
        let error = minify(
            "x+1",
            &Options::new(serde_json::json!({"parse": {"expression": true}})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "TypeError");
        assert_eq!(
            error.message(),
            "toplevel.resolve_defines is not a function"
        );

        let error = minify(
            "var x=1;",
            &Options::new(serde_json::json!({"parse": {"expression": true}})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "SyntaxError");
    }

    #[test]
    fn format_source_map_uses_terser_error_instead_of_silently_ignoring_it() {
        let error = minify(
            "x()",
            &Options::new(serde_json::json!({
                "format": {"source_map": true}
            })),
        )
        .unwrap_err();
        assert_eq!(error.name(), "TypeError");
        assert_eq!(
            error.message(),
            "format_options.source_map.destroy is not a function"
        );
    }

    #[test]
    fn default_keeps_a_toplevel_binding() {
        let out = minify("var a = 1;", &Options::default()).unwrap();
        assert_eq!(out.code.as_deref(), Some("var a=1;"));
        assert_eq!(out.map, None);
        assert_eq!(out.decoded_map, None);
        assert_eq!(
            minify_sync("var a = 1;", &Options::default()).unwrap().code,
            out.code
        );
    }

    #[test]
    fn format_can_return_ast_without_generated_code() {
        let out = minify(
            "var a = 1;",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "format": {"ast": true, "code": false},
                "sourceMap": true
            })),
        )
        .unwrap();
        assert!(out.code.is_none());
        assert!(out.ast.is_some());
        assert!(out.map.is_none());
        assert!(out.decoded_map.is_none());
    }

    #[test]
    fn timings_include_the_minify_phase_keys() {
        let out = minify(
            "function square(x){return x*x}",
            &Options::new(serde_json::json!({"timings": true})),
        )
        .unwrap();
        let timings = out.timings.unwrap();
        assert_eq!(
            timings.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "compress",
                "format",
                "mangle",
                "parse",
                "properties",
                "rename",
                "scope",
                "total"
            ]
        );
        assert!(timings.values().all(|value| *value >= 0.0));
    }

    #[test]
    fn wrap_and_enclose_transform_the_tree_before_printing() {
        let wrap = minify(
            "var a=1;console.log(a);",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "wrap": "foo"
            })),
        )
        .unwrap();
        assert_eq!(
            wrap.code.as_deref(),
            Some("(function(exports){var a=1;console.log(a)})(typeof foo==\"undefined\"?foo={}:foo);")
        );

        let enclose = minify(
            "foo();",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "enclose": "x:y"
            })),
        )
        .unwrap();
        assert_eq!(enclose.code.as_deref(), Some("(function(x){foo()})(y);"));

        let compressed = minify(
            "var a=1;console.log(a);",
            &Options::new(serde_json::json!({"wrap": "foo"})),
        )
        .unwrap();
        assert_eq!(
            compressed.code.as_deref(),
            Some("\"undefined\"==typeof foo?foo={}:foo,console.log(1);")
        );
    }

    #[test]
    fn wrapped_source_maps_keep_original_files_only() {
        let out = minify(
            "x();",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "wrap": "pkg",
                "sourceMap": {"asObject": true}
            })),
        )
        .unwrap();
        assert_eq!(out.map.unwrap()["sources"], serde_json::json!(["0"]));
    }

    #[test]
    fn rust_callbacks_cover_pure_functions_and_comment_filters() {
        let pure_calls = MinifyCallbacks {
            pure_funcs: Some(Arc::new(|node| {
                let ast::Data::Call { expr, .. } = &node.data else {
                    return false;
                };
                matches!(&expr.data, ast::Data::Symbol { name, .. } if name == "unused")
            })),
            ..Default::default()
        };
        let out = minify_with_callbacks(
            "unused();effect();",
            &Options::new(serde_json::json!({
                "compress": {"pure_funcs": {"__terser_type": "Function"}},
                "mangle": false
            })),
            &pure_calls,
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("effect();"));

        let comment_filter = MinifyCallbacks {
            comments: Some(Arc::new(|comment| comment.value.contains("keep"))),
            ..Default::default()
        };
        let out = minify_with_callbacks(
            "/*! keep */var a=1;/* drop */",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "format": {"comments": {"__terser_type": "Function"}}
            })),
            &comment_filter,
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("/*! keep */var a=1;"));
    }

    #[test]
    fn rust_top_retain_callback_keeps_selected_global_names() {
        let callbacks = MinifyCallbacks {
            top_retain: Some(Arc::new(|name| name == "keep")),
            ..Default::default()
        };
        let out = minify_with_callbacks(
            "function keep(){}function drop(){}",
            &Options::new(serde_json::json!({
                "compress": {"top_retain": {"__terser_type": "Function"}},
                "mangle": false
            })),
            &callbacks,
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("function keep(){}"));
    }

    #[test]
    fn regexp_options_accept_ecmascript_lookaround_and_backreferences() {
        let out = minify(
            "/*! keep this */var a=1;/* foofoo */",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "format": {
                    "comments": {
                        "__terser_type": "RegExp",
                        "source": "(?<=keep) this|\\b(foo)\\1\\b",
                        "flags": ""
                    }
                }
            })),
        )
        .unwrap();
        assert_eq!(
            out.code.as_deref(),
            Some("/*! keep this */var a=1;/* foofoo */")
        );
    }

    #[test]
    fn rust_nth_identifier_callbacks_drive_variable_and_property_mangling() {
        let callbacks = MinifyCallbacks {
            nth_identifier: Some(Arc::new(|_| "z".into())),
            property_nth_identifier: Some(Arc::new(|_| "q".into())),
            ..Default::default()
        };
        let out = minify_with_callbacks(
            "function longName(longArg){return longArg}var object={longProperty:1};",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": {
                    "nth_identifier": {"get": {"__terser_type": "Function"}},
                    "properties": {
                        "nth_identifier": {"get": {"__terser_type": "Function"}}
                    }
                }
            })),
            &callbacks,
        )
        .unwrap();
        assert_eq!(
            out.code.as_deref(),
            Some("function longName(z){return z}var object={q:1};")
        );
    }

    #[test]
    fn named_files_preserve_order_source_keys_and_source_contents() {
        let out = minify_files(
            vec![
                ("a.js".into(), "const x=1;".into()),
                ("b.js".into(), "console.log(x);".into()),
            ],
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "sourceMap": {"asObject": true, "includeSources": true}
            })),
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("const x=1;console.log(x);"));
        let map = out.map.unwrap();
        assert_eq!(map["sources"], serde_json::json!(["a.js", "b.js"]));
        assert_eq!(
            map["sourcesContent"],
            serde_json::json!(["const x=1;", "console.log(x);"])
        );
        assert_eq!(map["mappings"], "AAAA,MAAMA,EAAE,ECARC,QAAQC,IAAIF");
    }

    #[test]
    fn named_file_parse_errors_report_the_file_key() {
        let error = minify_files(
            vec![
                ("a.js".into(), "x;".into()),
                ("b.js".into(), "let =;".into()),
            ],
            &Options::new(serde_json::json!({"compress": false, "mangle": false})),
        )
        .unwrap_err();
        assert_eq!(error.name(), "SyntaxError");
        assert_eq!(error.message(), "Name expected");
        assert_eq!(error.filename(), Some("b.js"));
        assert_eq!(error.line(), Some(1));
        assert_eq!(error.col(), Some(4));
    }

    #[test]
    fn parse_filename_uses_the_minify_file_key() {
        let error = minify(
            "let =;",
            &Options::new(serde_json::json!({
                "parse": {"filename": "requested.js"}
            })),
        )
        .unwrap_err();
        assert_eq!(error.filename(), Some("0"));

        let error = minify_files(
            vec![("actual.js".into(), "let =;".into())],
            &Options::new(serde_json::json!({
                "parse": {"filename": "requested.js"}
            })),
        )
        .unwrap_err();
        assert_eq!(error.filename(), Some("actual.js"));
    }

    #[test]
    fn inline_input_maps_require_a_single_named_file_after_parsing_it() {
        let options = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {"content": "inline"}
        }));
        let error = minify_files(
            vec![
                ("a.js".into(), "x();".into()),
                ("b.js".into(), "y();".into()),
            ],
            &options,
        )
        .unwrap_err();
        assert_eq!(error.name(), "Error");
        assert_eq!(
            error.message(),
            "inline source map only works with singular input"
        );

        let error = minify_files(
            vec![
                ("a.js".into(), "let =;".into()),
                ("b.js".into(), "y();".into()),
            ],
            &options,
        )
        .unwrap_err();
        assert_eq!(error.name(), "SyntaxError");
        assert_eq!(error.filename(), Some("a.js"));
    }

    #[test]
    fn empty_file_inputs_and_ast_source_content_errors_are_explicit() {
        let empty = minify_files(Vec::new(), &Options::default()).unwrap_err();
        assert_eq!(empty.message(), "no source file given");

        let tree = parser::parse("x();").unwrap();
        let error = minify_ast(
            tree,
            &Options::new(serde_json::json!({
                "sourceMap": {"includeSources": true}
            })),
        )
        .unwrap_err();
        assert_eq!(error.name(), "Error");
        assert_eq!(error.message(), "original source content unavailable");
    }

    #[test]
    fn ast_and_existing_toplevel_inputs_are_supported() {
        let tree = parser::parse("var a=1;").unwrap();
        let out = minify_ast(
            tree.clone(),
            &Options::new(serde_json::json!({"compress": false, "mangle": false})),
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("var a=1;"));

        let out = minify_files_with_toplevel(
            vec![("next.js".into(), "use(a);".into())],
            tree,
            &Options::new(serde_json::json!({"compress": false, "mangle": false})),
        )
        .unwrap();
        assert_eq!(out.code.as_deref(), Some("var a=1;use(a);"));
    }

    #[test]
    fn ast_input_reserves_ids_after_another_minify_reset() {
        let tree = parser::parse(
            "function longName(longArgument){var unused=longArgument+1;return unused}console.log(longName(2));",
        )
        .unwrap();
        assert!(ast::check_ids(&tree).is_empty());

        minify("x()", &Options::default()).unwrap();

        let options = Options::new(serde_json::json!({
            "compress": true,
            "mangle": true,
            "format": {"ast": true}
        }));
        let output = minify_ast(tree.clone(), &options).unwrap();
        let output_ast = output
            .ast
            .expect("format.ast should return the transformed tree");
        assert!(
            ast::check_ids(&output_ast).is_empty(),
            "minification minted duplicate node ids"
        );

        minify("x()", &Options::default()).unwrap();

        let output = minify_files_with_toplevel(
            vec![("extra.js".into(), "console.log(longName(3));".into())],
            tree,
            &options,
        )
        .unwrap();
        let output_ast = output
            .ast
            .expect("format.ast should return the transformed tree");
        assert!(
            ast::check_ids(&output_ast).is_empty(),
            "appended-file minification minted duplicate node ids"
        );
    }

    #[test]
    fn name_cache_is_returned_and_mutable_api_writes_it_back() {
        let mut options = Options::new(serde_json::json!({
            "compress": false,
            "mangle": {"toplevel": true, "properties": true},
            "nameCache": {}
        }));
        let output = minify_mut(
            "function longName(longArgument){return longArgument}var object={longProperty:1};",
            &mut options,
        )
        .unwrap();
        let cache = output.updated_name_cache.unwrap();
        assert!(cache["vars"]["props"]["$longName"].is_string());
        assert!(cache["props"]["props"]["$longProperty"].is_string());
        assert_eq!(options.as_value()["nameCache"], cache);
    }

    #[test]
    fn source_map_true_returns_terser_shaped_json() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": true
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(out.code.as_deref(), Some("x();"));
        assert_eq!(
            out.map,
            Some(Value::String(
                r#"{"version":3,"names":["x"],"sources":["0"],"mappings":"AAAAA","ignoreList":[]}"#
                    .into()
            ))
        );
    }

    #[test]
    fn source_map_options_include_sources_urls_objects_and_decoded_segments() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {
                "filename": "bundle.js",
                "root": "/src",
                "includeSources": true,
                "asObject": true,
                "url": "bundle.js.map"
            }
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(
            out.code.as_deref(),
            Some("x();\n//# sourceMappingURL=bundle.js.map")
        );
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
    fn source_map_url_sections_resolve_through_the_public_api() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": {
                "asObject": true,
                "content": {
                    "version": 3,
                    "sections": [{
                        "offset": {"line": 0, "column": 0},
                        "url": "piece.map"
                    }]
                }
            }
        }));
        let resolver = |url: &str| {
            assert_eq!(url, "piece.map");
            Ok(serde_json::json!({
                "version": 3,
                "sources": ["original.js"],
                "names": [],
                "mappings": "AAAA"
            }))
        };
        let out = minify_with_source_map_resolver("x()", &opts, &resolver).unwrap();
        assert_eq!(
            out.map.unwrap()["sources"],
            serde_json::json!(["original.js"])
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
            .as_deref()
            .unwrap()
            .starts_with("x();\n//# sourceMappingURL=data:application/json;charset=utf-8;base64,"));
        assert!(out.map.is_some());
    }

    #[test]
    fn source_map_false_keeps_map_disabled() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": false,
        }));
        let out = minify("x()", &opts).unwrap();
        assert_eq!(out.code.as_deref(), Some("x();"));
        assert_eq!(out.map, None);
        assert_eq!(out.decoded_map, None);
    }

    #[test]
    fn source_map_tracks_multiline_original_positions_and_utf16_columns() {
        let opts = Options::new(serde_json::json!({
            "compress": false,
            "mangle": false,
            "sourceMap": true
        }));
        let out = minify("x=\"😀\";\ny();", &opts).unwrap();
        assert_eq!(out.code.as_deref(), Some("x=\"😀\";y();"));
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

    #[test]
    fn source_map_matches_terser_node_points_for_properties_and_methods() {
        let out = minify(
            "const x={foo:1,bar(){return 2}};",
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "sourceMap": {"asObject": true}
            })),
        )
        .unwrap();
        let map = out.decoded_map.unwrap();
        assert_eq!(map["names"], serde_json::json!(["x", "foo", "bar"]));
        assert_eq!(
            map["mappings"],
            serde_json::json!([[
                [0, 0, 0, 0],
                [6, 0, 0, 6, 0],
                [8, 0, 0, 8],
                [9, 0, 0, 9, 1],
                [13, 0, 0, 13],
                [15, 0, 0, 15],
                [18, 0, 0, 15, 2],
                [21, 0, 0, 21],
                [28, 0, 0, 28],
                [29, 0, 0, 29]
            ]])
        );
    }

    #[test]
    fn source_map_matches_terser_after_compression_and_mangling() {
        let out = minify(
            "function add(first,second){ const result=first+second; return result; }",
            &Options::new(serde_json::json!({"sourceMap": {"asObject": true}})),
        )
        .unwrap();
        let map = out.decoded_map.unwrap();
        assert_eq!(map["names"], serde_json::json!(["add", "first", "second"]));
        assert_eq!(
            map["mappings"],
            serde_json::json!([[
                [0, 0, 0, 0],
                [9, 0, 0, 9, 0],
                [13, 0, 0, 13, 1],
                [15, 0, 0, 19, 2],
                [18, 0, 0, 55],
                [25, 0, 0, 41, 1],
                [27, 0, 0, 47, 2],
                [28, 0, 0, 70]
            ]])
        );
    }

    #[test]
    fn source_map_matches_terser_for_compressed_nested_node_kinds() {
        let source = "const value = 2;\nfunction f(arg){\n  const list=[arg,value];\n  const obj={value:list[0],get(){return this.value}};\n  return obj.get();\n}\nconsole.log(f(3));";
        let out = minify(
            source,
            &Options::new(serde_json::json!({"sourceMap": {"asObject": true}})),
        )
        .unwrap();
        let map = out.decoded_map.unwrap();
        assert_eq!(
            out.code.as_deref(),
            Some("const value=2;function f(e){return{value:[e,2][0],get(){return this.value}}.get()}console.log(f(3));")
        );
        assert_eq!(
            map["names"],
            serde_json::json!(["value", "f", "arg", "get", "this", "console", "log"])
        );
        assert_eq!(
            map["mappings"],
            serde_json::json!([[
                [0, 0, 0, 0],
                [6, 0, 0, 6, 0],
                [12, 0, 0, 14],
                [14, 0, 1, 0],
                [23, 0, 1, 9, 1],
                [25, 0, 1, 11, 2],
                [28, 0, 4, 2],
                [34, 0, 3, 12],
                [35, 0, 3, 13, 0],
                [41, 0, 2, 13],
                [42, 0, 2, 14, 2],
                [44, 0, 0, 14],
                [47, 0, 3, 24],
                [50, 0, 3, 27],
                [53, 0, 3, 27, 3],
                [56, 0, 3, 33],
                [63, 0, 3, 40, 4],
                [68, 0, 3, 45, 0],
                [73, 0, 3, 50],
                [76, 0, 4, 13, 3],
                [81, 0, 5, 0],
                [82, 0, 6, 0, 5],
                [90, 0, 6, 8, 6],
                [94, 0, 6, 12, 1],
                [96, 0, 6, 14]
            ]])
        );
    }

    #[test]
    fn source_map_maps_iife_calls_after_the_function_expression() {
        let source = "\n        (function({d}) {\n            console.log(a = \"foo\", arguments[0].d);\n        })({ d: \"Bar\" });\n    ";
        let output = minify(
            source,
            &Options::new(serde_json::json!({"sourceMap": {"asObject": true}})),
        )
        .unwrap();
        assert_eq!(
            output.code.as_deref(),
            Some("!function({d:o}){console.log(a=\"foo\",arguments[0].d)}({d:\"Bar\"});")
        );
        let segments = output.decoded_map.unwrap()["mappings"][0]
            .as_array()
            .unwrap()
            .clone();
        assert!(
            segments
                .iter()
                .any(|segment| segment == &serde_json::json!([53, 0, 1, 8])),
            "expected IIFE-call mapping at generated column 53 to source line 1, column 8: {segments:?}"
        );
    }

    #[test]
    fn source_map_preserves_source_token_names_for_computed_arguments_properties() {
        let source = "\"use strict\";(function(){console.log(arguments[1],arguments[\"1\"],arguments[\"foo\"])})(\"bar\",42);(function(a,b){console.log(arguments[1],arguments[\"1\"],arguments[\"foo\"])})(\"bar\",42);";
        let out = minify(
            source,
            &Options::new(serde_json::json!({
                "compress": {
                    "arguments": true,
                    "evaluate": true,
                    "keep_fargs": false,
                    "properties": true,
                    "reduce_vars": true,
                    "defaults": false
                },
                "mangle": false,
                "sourceMap": {"asObject": true}
            })),
        )
        .unwrap();
        let map = out.decoded_map.unwrap();
        assert!(
            !map["names"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("foo")),
            "a computed string property must not become a source-map name: {}",
            map["names"]
        );
    }

    #[test]
    fn source_map_generated_positions_follow_max_line_length_newlines() {
        let source = "const value = 2;\nfunction f(arg){\n  const list=[arg,value];\n  const obj={value:list[0],get(){return this.value}};\n  return obj.get();\n}\nconsole.log(f(3));";
        let out = minify(
            source,
            &Options::new(serde_json::json!({
                "compress": false,
                "mangle": false,
                "format": {"max_line_len": 12},
                "sourceMap": {"asObject": true}
            })),
        )
        .unwrap();
        assert_eq!(
            out.code.as_deref(),
            Some("const value=2\n\n;function f(arg){\nconst list=[arg,value]\n;const obj={\nvalue:list[0],\nget(){\nreturn this.value\n}}\n;return obj.get()\n}\nconsole.log(f(3));")
        );
        let map = out.decoded_map.unwrap();
        assert_eq!(
            map["mappings"],
            serde_json::json!([
                [[0, 0, 0, 0], [6, 0, 0, 6, 0], [12, 0, 0, 14]],
                [],
                [[1, 0, 1, 0], [10, 0, 1, 9, 1], [12, 0, 1, 11, 2]],
                [
                    [0, 0, 2, 2],
                    [6, 0, 2, 8, 3],
                    [11, 0, 2, 13],
                    [12, 0, 2, 14, 2],
                    [16, 0, 2, 18, 0]
                ],
                [[1, 0, 3, 2], [7, 0, 3, 8, 4], [11, 0, 3, 12]],
                [[0, 0, 3, 13, 0], [6, 0, 3, 19, 3], [11, 0, 3, 24]],
                [[0, 0, 3, 27], [3, 0, 3, 27, 5]],
                [[0, 0, 3, 33], [7, 0, 3, 40, 6], [12, 0, 3, 45, 0]],
                [[0, 0, 3, 50]],
                [[1, 0, 4, 2], [8, 0, 4, 9, 4], [12, 0, 4, 13, 5]],
                [[0, 0, 5, 0]],
                [
                    [0, 0, 6, 0, 7],
                    [8, 0, 6, 8, 8],
                    [12, 0, 6, 12, 1],
                    [14, 0, 6, 14]
                ]
            ])
        );
    }
}
