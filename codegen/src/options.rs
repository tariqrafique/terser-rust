//! terser 5.46.2 `OutputStream` options (`lib/output.js`), read from the `format` JSON.

use serde_json::Value;

/// The `comments` option after `OutputStream` turns it into a filter.
#[derive(Clone)]
pub enum Comments {
    /// A falsy value: `comment_filter` is `return_false` and `append_comments` is a no-op.
    None,
    /// `"some"` (the default): `is_some_comments`.
    Some,
    /// `"all"`, `true` or any other string: `return_true`.
    All,
    /// A RegExp, or a string of the form `/.../flags`; tested against the comment value
    /// of every comment but a shebang.
    Regex(regress::Regex),
    /// Rust counterpart for a function-valued `format.comments` filter.
    Callback(std::sync::Arc<dyn Fn(&ast::Comment) -> bool + Send + Sync>),
    /// Full Terser signature with the node currently being printed.
    NodeCallback(std::sync::Arc<dyn Fn(&ast::N, &ast::Comment) -> bool + Send + Sync>),
}

impl std::fmt::Debug for Comments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Some => f.write_str("Some"),
            Self::All => f.write_str("All"),
            Self::Regex(regex) => f.debug_tuple("Regex").field(regex).finish(),
            Self::Callback(_) | Self::NodeCallback(_) => f.write_str("Callback"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutputOptions {
    pub ascii_only: bool,
    pub beautify: bool,
    pub braces: bool,
    pub comments: Comments,
    pub ecma: f64,
    pub ie8: bool,
    pub indent_level: f64,
    pub indent_start: f64,
    pub inline_script: bool,
    pub keep_numbers: bool,
    pub keep_quoted_props: bool,
    /// `false` (the default) is `None`.
    pub max_line_len: Option<f64>,
    pub preamble: Option<String>,
    pub preserve_annotations: bool,
    pub quote_keys: bool,
    pub quote_style: i64,
    pub safari10: bool,
    pub semicolons: bool,
    pub shebang: bool,
    /// Resolved: `ecma > 5` when the option is not given.
    pub shorthand: bool,
    pub webkit: bool,
    /// `0` turns `should_break` off.
    pub width: f64,
    pub wrap_iife: bool,
    pub wrap_func_args: bool,
}

impl Default for OutputOptions {
    fn default() -> Self {
        Self {
            ascii_only: false,
            beautify: false,
            braces: false,
            comments: Comments::Some,
            ecma: 5.0,
            ie8: false,
            indent_level: 4.0,
            indent_start: 0.0,
            inline_script: true,
            keep_numbers: false,
            keep_quoted_props: false,
            max_line_len: None,
            preamble: None,
            preserve_annotations: false,
            quote_keys: false,
            quote_style: 0,
            safari10: false,
            semicolons: true,
            shebang: true,
            shorthand: false,
            webkit: false,
            width: 80.0,
            wrap_iife: false,
            wrap_func_args: false,
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// JavaScript `Number(v)` for the values an options object holds.
fn number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// A JavaScript RegExp source and flags as a Rust regex. `g` and `y` only change
/// `lastIndex`, which a fresh `test` per comment does not see in the cases ported.
fn js_regex(source: &str, flags: &str) -> Option<regress::Regex> {
    let flags = regress::Flags::new(flags.chars().map(|flag| flag as u32));
    regress::Regex::with_flags(source, flags).ok()
}

impl OutputOptions {
    /// `OutputStream(options)` on an options object (`defaults(options, {...})`).
    pub fn from_json(value: &Value) -> Self {
        let mut o = Self::default();
        let Some(map) = value.as_object() else {
            return o;
        };
        let get = |k: &str| map.get(k);
        let flag = |k: &str, d: bool| get(k).map_or(d, truthy);
        o.ascii_only = flag("ascii_only", o.ascii_only);
        o.beautify = flag("beautify", o.beautify);
        o.braces = flag("braces", o.braces);
        if let Some(c) = get("comments") {
            o.comments = comments_option(c);
        }
        if let Some(v) = get("ecma") {
            o.ecma = number(v);
        }
        o.ie8 = flag("ie8", o.ie8);
        if let Some(v) = get("indent_level") {
            o.indent_level = number(v);
        }
        if let Some(v) = get("indent_start") {
            o.indent_start = number(v);
        }
        o.inline_script = flag("inline_script", o.inline_script);
        o.keep_numbers = flag("keep_numbers", o.keep_numbers);
        o.keep_quoted_props = flag("keep_quoted_props", o.keep_quoted_props);
        if let Some(v) = get("max_line_len") {
            o.max_line_len = if truthy(v) { Some(number(v)) } else { None };
        }
        if let Some(Value::String(s)) = get("preamble") {
            if !s.is_empty() {
                o.preamble = Some(s.clone());
            }
        }
        o.preserve_annotations = flag("preserve_annotations", o.preserve_annotations);
        o.quote_keys = flag("quote_keys", o.quote_keys);
        if let Some(v) = get("quote_style") {
            let n = number(v);
            o.quote_style = if n.is_finite() { n as i64 } else { 0 };
        }
        o.safari10 = flag("safari10", o.safari10);
        o.semicolons = flag("semicolons", o.semicolons);
        o.shebang = flag("shebang", o.shebang);
        o.shorthand = match get("shorthand") {
            Some(v) => truthy(v),
            None => o.ecma > 5.0,
        };
        o.webkit = flag("webkit", o.webkit);
        if let Some(v) = get("width") {
            o.width = number(v);
        }
        o.wrap_iife = flag("wrap_iife", o.wrap_iife);
        o.wrap_func_args = flag("wrap_func_args", o.wrap_func_args);
        o
    }

    /// The format options `minify` builds from its own options: `format` (or the legacy
    /// `output`), then `set_shorthand` for `ecma`, `ie8` and `safari10`.
    pub fn from_minify(options: &Value) -> Self {
        let mut format = match options
            .get("format")
            .filter(|v| truthy(v))
            .or_else(|| options.get("output").filter(|v| truthy(v)))
        {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        for key in ["ecma", "ie8", "safari10"] {
            if let Some(v) = options.get(key).filter(|v| truthy(v)) {
                format.entry(key.to_string()).or_insert_with(|| v.clone());
            }
        }
        Self::from_json(&Value::Object(format))
    }
}

fn comments_option(c: &Value) -> Comments {
    if !truthy(c) {
        return Comments::None;
    }
    match c {
        Value::String(s) => {
            if s.len() >= 2 && s.starts_with('/') {
                if let Some(pos) = s.rfind('/') {
                    let flags = &s[pos + 1..];
                    if pos > 0 && flags.chars().all(|f| f.is_ascii_alphabetic()) {
                        if let Some(re) = js_regex(&s[1..pos], flags) {
                            return Comments::Regex(re);
                        }
                    }
                }
            }
            if s == "some" {
                Comments::Some
            } else {
                Comments::All
            }
        }
        Value::Object(m) if m.get("__terser_type").and_then(Value::as_str) == Some("RegExp") => {
            let source = m.get("source").and_then(Value::as_str).unwrap_or("");
            let flags = m.get("flags").and_then(Value::as_str).unwrap_or("");
            match js_regex(source, flags) {
                Some(re) => Comments::Regex(re),
                None => Comments::Some,
            }
        }
        _ => Comments::All,
    }
}
