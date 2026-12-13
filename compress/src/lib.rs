#![forbid(unsafe_code)]

//! Terser 5.46.2 compressor. Passes land one option at a time.
//!
//! Unchanged subtrees stay the same `Rc`, so a pass that does not fire
//! prints exactly like the input tree.

mod assign;
mod body;
mod call;
mod conditional;
mod drop_unused;
mod eval;
mod global_defs;
mod hoist;
mod loops;
mod names;
mod natives;
mod object;
mod reduce_vars;
mod regexp;
mod sequence;
mod size;
mod summary;
mod syms;
mod tighten;
mod trace;
mod unary;

use ast::fx::{FxHashMap as HashMap, FxHashSet as HashSet};
use ast::{Data, Key, Node, Seg, N};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// Marks the crate as linked into the minify pipeline.
pub fn touch() {
    ast::touch();
    scope::touch();
}

#[derive(Clone, Debug)]
struct Opts {
    drop_debugger: bool,
    directives: bool,
    evaluate: bool,
    side_effects: bool,
    booleans: bool,
    conditionals: bool,
    dead_code: bool,
    ie8: bool,
    sequences_limit: i32,
    join_vars: bool,
    negate_iife: bool,
    properties: bool,
    loops: bool,
    computed_props: bool,
    comparisons: bool,
    lhs_constants: bool,
    typeofs: bool,
    if_return: bool,
    inline: i32,
    switches: bool,
    reduce_vars: bool,
    /// terser `reduce_funcs`. On unless the fixture turns it off.
    reduce_funcs: bool,
    collapse_vars: bool,
    unused: bool,
    toplevel_vars: bool,
    toplevel_funcs: bool,
    /// terser `hoist_props`, on by default.
    hoist_props: bool,
    /// terser `hoist_vars` / `hoist_funs`, off unless the fixture sets them.
    hoist_vars: bool,
    hoist_funs: bool,
    /// terser `top_retain` (`this.top_retain`), `None` when the option is falsy.
    top_retain: Option<TopRetain>,
    /// terser `unused` matching `/keep_assign/` (drop-unused.js `assign_as_unused`).
    keep_assign: bool,
    /// terser `lib/compress/index.js` `pure_getters`. `"strict"` by default.
    pure_getters: PureGetters,
    /// terser `unsafe` / `unsafe_math`. Off unless the fixture sets them.
    unsafe_opt: bool,
    unsafe_math: bool,
    /// terser `lib/compress/index.js` `compress()` `passes`.
    passes: u32,
    /// terser `unsafe_comps`. Off unless the fixture sets it.
    unsafe_comps: bool,
    /// terser `ecma`. `5` unless set. `utils/index.js` `defaults`: `args.ecma | 0`, and
    /// values from 6 through 2014 become `year + 2009`.
    ecma: i32,
    /// terser `expression`. Off unless set. Wraps the completion value in `return`
    /// for the duration of the compress passes (`process_expression`).
    expression: bool,
    /// terser `unsafe_methods`. Off unless set. A regexp only rewrites matching keys.
    unsafe_methods: UnsafeMethods,
    /// terser `module`: implies `toplevel` and an enclosing `"use strict"`.
    module: bool,
    /// terser `arrows`: an object method that only returns becomes an arrow.
    arrows: bool,
    /// terser `arguments`, `unsafe_arrows`, `unsafe_Function`, `unsafe_undefined`,
    /// `unsafe_proto`, `unsafe_regexp`, `unsafe_symbols`,
    /// `keep_infinity`, `pure_new`: off unless set.
    arguments: bool,
    unsafe_arrows: bool,
    unsafe_function: bool,
    unsafe_undefined: bool,
    unsafe_proto: bool,
    unsafe_regexp: bool,
    unsafe_symbols: bool,
    keep_infinity: bool,
    pure_new: bool,
    /// terser `keep_fargs`, on by default (also with `defaults: false`).
    keep_fargs: bool,
    /// terser `keep_fnames` / `keep_classnames`: `false`, `true`, or a `RegExp`.
    keep_fnames: KeepName,
    keep_classnames: KeepName,
}

/// terser `utils/index.js` `keep_name(keep_setting, name)`.
#[derive(Clone, Debug)]
pub(crate) enum KeepName {
    Off,
    All,
    Pattern(Option<regress::Regex>),
}

impl KeepName {
    fn of(v: &Value) -> Self {
        match v {
            Value::Bool(true) => KeepName::All,
            Value::Object(obj)
                if obj.get("__terser_type").and_then(Value::as_str) == Some("RegExp") =>
            {
                match TopRetain::of(v) {
                    Some(TopRetain::Pattern(re)) => KeepName::Pattern(re),
                    _ => KeepName::Off,
                }
            }
            _ => KeepName::Off,
        }
    }

    /// `keep_name(setting, name)`.
    pub(crate) fn keeps(&self, name: &str) -> bool {
        match self {
            KeepName::Off => false,
            KeepName::All => true,
            KeepName::Pattern(re) => re.as_ref().is_some_and(|re| re.find(name).is_some()),
        }
    }
}

/// terser `unsafe_methods`: `false`, `true`, or a `RegExp`.
#[derive(Clone, Debug)]
enum UnsafeMethods {
    Off,
    All,
    Pattern { source: String, flags: String },
}

/// terser `lib/compress/index.js` `pure_getters`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PureGetters {
    Off,
    /// `true`: only null and undefined receivers throw.
    On,
    /// `"strict"`: receivers that might be nullish or a getter throw.
    Strict,
}

impl Opts {
    fn defaults() -> Self {
        Self {
            drop_debugger: true,
            directives: true,
            evaluate: true,
            side_effects: true,
            booleans: true,
            conditionals: true,
            dead_code: true,
            ie8: false,
            sequences_limit: 800,
            join_vars: true,
            negate_iife: true,
            properties: true,
            loops: true,
            computed_props: true,
            comparisons: true,
            lhs_constants: true,
            typeofs: true,
            if_return: true,
            inline: 3,
            switches: true,
            reduce_vars: true,
            reduce_funcs: true,
            collapse_vars: true,
            unused: true,
            toplevel_vars: false,
            toplevel_funcs: false,
            hoist_props: true,
            hoist_vars: false,
            hoist_funs: false,
            top_retain: None,
            keep_assign: false,
            pure_getters: PureGetters::Strict,
            unsafe_opt: false,
            unsafe_math: false,
            passes: 1,
            unsafe_comps: false,
            ecma: 5,
            expression: false,
            unsafe_methods: UnsafeMethods::Off,
            module: false,
            arrows: true,
            arguments: false,
            unsafe_arrows: false,
            unsafe_function: false,
            unsafe_undefined: false,
            unsafe_proto: false,
            unsafe_regexp: false,
            unsafe_symbols: false,
            keep_infinity: false,
            pure_new: false,
            keep_fargs: true,
            keep_fnames: KeepName::Off,
            keep_classnames: KeepName::Off,
        }
    }

    fn all_off() -> Self {
        Self {
            drop_debugger: false,
            directives: false,
            evaluate: false,
            side_effects: false,
            booleans: false,
            conditionals: false,
            dead_code: false,
            ie8: false,
            sequences_limit: 0,
            join_vars: false,
            negate_iife: false,
            properties: false,
            loops: false,
            computed_props: false,
            comparisons: false,
            lhs_constants: false,
            typeofs: false,
            if_return: false,
            inline: 0,
            switches: false,
            reduce_vars: false,
            reduce_funcs: false,
            collapse_vars: false,
            unused: false,
            toplevel_vars: false,
            toplevel_funcs: false,
            hoist_props: false,
            hoist_vars: false,
            hoist_funs: false,
            top_retain: None,
            keep_assign: false,
            pure_getters: PureGetters::Off,
            unsafe_opt: false,
            unsafe_math: false,
            passes: 1,
            unsafe_comps: false,
            ecma: 5,
            expression: false,
            unsafe_methods: UnsafeMethods::Off,
            module: false,
            arrows: false,
            arguments: false,
            unsafe_arrows: false,
            unsafe_function: false,
            unsafe_undefined: false,
            unsafe_proto: false,
            unsafe_regexp: false,
            unsafe_symbols: false,
            keep_infinity: false,
            pure_new: false,
            keep_fargs: true,
            keep_fnames: KeepName::Off,
            keep_classnames: KeepName::Off,
        }
    }

    fn from_compress(value: &Value) -> Self {
        let Some(obj) = value.as_object() else {
            return Self::defaults();
        };
        let off = obj.get("defaults").and_then(Value::as_bool) == Some(false);
        let mut opts = if off {
            Self::all_off()
        } else {
            Self::defaults()
        };
        if let Some(v) = bool_key(obj, "drop_debugger") {
            opts.drop_debugger = v;
        }
        if let Some(v) = bool_key(obj, "directives") {
            opts.directives = v;
        }
        if let Some(v) = bool_key(obj, "evaluate") {
            opts.evaluate = v;
        }
        if let Some(v) = bool_key(obj, "side_effects") {
            opts.side_effects = v;
        }
        if let Some(v) = bool_key(obj, "booleans") {
            opts.booleans = v;
        }
        if let Some(v) = bool_key(obj, "conditionals") {
            opts.conditionals = v;
        }
        if let Some(v) = bool_key(obj, "dead_code") {
            opts.dead_code = v;
        }
        if let Some(v) = bool_key(obj, "ie8") {
            opts.ie8 = v;
        }
        if let Some(v) = obj.get("sequences") {
            opts.sequences_limit = sequences_limit(v);
        }
        if let Some(v) = bool_key(obj, "join_vars") {
            opts.join_vars = v;
        }
        if let Some(v) = bool_key(obj, "negate_iife") {
            opts.negate_iife = v;
        }
        if let Some(v) = bool_key(obj, "properties") {
            opts.properties = v;
        }
        if let Some(v) = bool_key(obj, "loops") {
            opts.loops = v;
        }
        if let Some(v) = bool_key(obj, "computed_props") {
            opts.computed_props = v;
        }
        if let Some(v) = bool_key(obj, "comparisons") {
            opts.comparisons = v;
        }
        if let Some(v) = bool_key(obj, "lhs_constants") {
            opts.lhs_constants = v;
        }
        if let Some(v) = bool_key(obj, "typeofs") {
            opts.typeofs = v;
        }
        if let Some(v) = bool_key(obj, "unsafe_comps") {
            opts.unsafe_comps = v;
        }
        if let Some(v) = bool_key(obj, "if_return") {
            opts.if_return = v;
        }
        if let Some(v) = bool_key(obj, "switches") {
            opts.switches = v;
        }
        if let Some(v) = bool_key(obj, "reduce_vars") {
            opts.reduce_vars = v;
        }
        if let Some(v) = bool_key(obj, "reduce_funcs") {
            opts.reduce_funcs = v;
        }
        if let Some(v) = bool_key(obj, "collapse_vars") {
            opts.collapse_vars = v;
        }
        if let Some(v) = obj.get("unused") {
            // drop-unused.js: `if (!compressor.option("unused")) return;`, and
            // `r_keep_assign.test(compressor.option("unused"))`.
            opts.unused = truthy(v);
            opts.keep_assign = matches!(v, Value::String(s) if s.contains("keep_assign"));
        }
        // terser `toplevel: !!(options && options["top_retain"])` when not given.
        let top_retain = obj.get("top_retain").filter(|v| truthy(v));
        if top_retain.is_some() && !obj.contains_key("toplevel") {
            opts.toplevel_vars = true;
            opts.toplevel_funcs = true;
        }
        opts.top_retain = top_retain.and_then(TopRetain::of);
        if let Some(v) = obj.get("toplevel") {
            match v {
                Value::Bool(on) => {
                    opts.toplevel_vars = *on;
                    opts.toplevel_funcs = *on;
                }
                Value::String(s) => {
                    opts.toplevel_vars = s.contains("vars");
                    opts.toplevel_funcs = s.contains("funcs");
                }
                _ => {}
            }
        }
        if let Some(v) = obj.get("passes") {
            if let Some(n) = v.as_u64() {
                opts.passes = n.max(1) as u32;
            }
        }
        if let Some(v) = obj.get("keep_fargs") {
            opts.keep_fargs = truthy(v);
        }
        if let Some(v) = obj.get("keep_fnames") {
            opts.keep_fnames = KeepName::of(v);
        }
        if let Some(v) = obj.get("keep_classnames") {
            opts.keep_classnames = KeepName::of(v);
        }
        if let Some(v) = bool_key(obj, "hoist_props") {
            opts.hoist_props = v;
        }
        if let Some(v) = bool_key(obj, "hoist_vars") {
            opts.hoist_vars = v;
        }
        if let Some(v) = bool_key(obj, "hoist_funs") {
            opts.hoist_funs = v;
        }
        if let Some(v) = obj.get("pure_getters") {
            opts.pure_getters = pure_getters_of(v);
        }
        if let Some(v) = obj.get("inline") {
            opts.inline = match v {
                Value::Bool(true) => 3,
                Value::Bool(false) => 0,
                Value::Number(n) => n.as_i64().unwrap_or(0) as i32,
                _ => opts.inline,
            };
        }
        if let Some(v) = bool_key(obj, "unsafe") {
            opts.unsafe_opt = v;
        }
        if let Some(v) = bool_key(obj, "unsafe_math") {
            opts.unsafe_math = v;
        }
        if let Some(v) = obj.get("ecma") {
            // `let ecma = args[i] | 0; if (ecma > 5 && ecma < 2015) ecma += 2009;`
            let n = match v {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::String(t) => t.trim().parse::<f64>().unwrap_or(0.0),
                Value::Bool(b) => f64::from(u8::from(*b)),
                _ => 0.0,
            };
            let n = eval::to_int32(n);
            opts.ecma = if n > 5 && n < 2015 { n + 2009 } else { n };
        }
        if let Some(v) = bool_key(obj, "expression") {
            opts.expression = v;
        }
        if let Some(v) = obj.get("unsafe_methods") {
            opts.unsafe_methods = unsafe_methods_of(v);
        }
        if let Some(v) = bool_key(obj, "module") {
            opts.module = v;
        }
        if let Some(v) = bool_key(obj, "arrows") {
            opts.arrows = v;
        }
        for (key, slot) in [
            ("arguments", &mut opts.arguments),
            ("unsafe_arrows", &mut opts.unsafe_arrows),
            ("unsafe_Function", &mut opts.unsafe_function),
            ("unsafe_undefined", &mut opts.unsafe_undefined),
            ("unsafe_proto", &mut opts.unsafe_proto),
            ("unsafe_regexp", &mut opts.unsafe_regexp),
            ("unsafe_symbols", &mut opts.unsafe_symbols),
            ("keep_infinity", &mut opts.keep_infinity),
            ("pure_new", &mut opts.pure_new),
        ] {
            if let Some(v) = obj.get(key) {
                *slot = truthy(v);
            }
        }
        if opts.module {
            opts.toplevel_vars = true;
            opts.toplevel_funcs = true;
        }
        opts
    }
}

/// JavaScript truthiness of an option value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// terser `index.js` `global_names`.
pub(crate) fn pure_access_global(name: &str) -> bool {
    matches!(
        name,
        "Array"
            | "Boolean"
            | "clearInterval"
            | "clearTimeout"
            | "console"
            | "Date"
            | "decodeURI"
            | "decodeURIComponent"
            | "encodeURI"
            | "encodeURIComponent"
            | "Error"
            | "escape"
            | "eval"
            | "EvalError"
            | "Function"
            | "isFinite"
            | "isNaN"
            | "JSON"
            | "Math"
            | "Number"
            | "parseFloat"
            | "parseInt"
            | "RangeError"
            | "ReferenceError"
            | "RegExp"
            | "Object"
            | "setInterval"
            | "setTimeout"
            | "String"
            | "SyntaxError"
            | "TypeError"
            | "unescape"
            | "URIError"
    )
}

/// terser `Compressor` constructor `this.top_retain`: a `RegExp` tests the name, a
/// string is split on `,`, an array is a list of names. A function option cannot be
/// run here; it retains nothing.
#[derive(Clone)]
pub(crate) enum TopRetain {
    Names(Vec<String>),
    Pattern(Option<regress::Regex>),
    Callback(std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>),
}

impl std::fmt::Debug for TopRetain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Names(names) => f.debug_tuple("Names").field(names).finish(),
            Self::Pattern(pattern) => f.debug_tuple("Pattern").field(pattern).finish(),
            Self::Callback(_) => f.write_str("Callback"),
        }
    }
}

impl TopRetain {
    fn of(v: &Value) -> Option<Self> {
        match v {
            Value::String(s) => Some(TopRetain::Names(s.split(',').map(str::to_string).collect())),
            Value::Array(items) => Some(TopRetain::Names(
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect(),
            )),
            Value::Object(obj)
                if obj.get("__terser_type").and_then(Value::as_str) == Some("RegExp") =>
            {
                let source = obj.get("source").and_then(Value::as_str).unwrap_or("");
                let flags = obj.get("flags").and_then(Value::as_str).unwrap_or("");
                let flags = regress::Flags::new(flags.chars().map(|flag| flag as u32));
                Some(TopRetain::Pattern(
                    regress::Regex::with_flags(source, flags).ok(),
                ))
            }
            Value::Object(_) => Some(TopRetain::Names(Vec::new())),
            _ => None,
        }
    }

    /// `compressor.top_retain(def)`.
    pub(crate) fn retains(&self, name: &str) -> bool {
        match self {
            TopRetain::Names(names) => names.iter().any(|n| n == name),
            TopRetain::Pattern(re) => re.as_ref().is_some_and(|re| re.find(name).is_some()),
            TopRetain::Callback(callback) => callback(name),
        }
    }
}

fn unsafe_methods_of(value: &Value) -> UnsafeMethods {
    match value {
        Value::Bool(true) => UnsafeMethods::All,
        Value::Bool(false) => UnsafeMethods::Off,
        Value::Object(obj)
            if obj.get("__terser_type").and_then(Value::as_str) == Some("RegExp") =>
        {
            let source = obj
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let flags = obj
                .get("flags")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            UnsafeMethods::Pattern { source, flags }
        }
        _ => UnsafeMethods::Off,
    }
}

fn sequences_limit(value: &Value) -> i32 {
    match value {
        Value::Bool(true) => 800,
        Value::Bool(false) => 0,
        Value::Number(n) => {
            let n = n.as_i64().unwrap_or(0);
            if n == 1 {
                800
            } else {
                n as i32
            }
        }
        _ => 0,
    }
}

fn push_loop_bindings(init: Option<&N>, cx: &mut Cx) -> bool {
    let Some(init) = init else {
        return false;
    };
    let Data::Defs { defs, .. } = &init.data else {
        return false;
    };
    let mut names = HashSet::default();
    for def in defs {
        if let Data::VarDef { name, .. } = &def.data {
            collect_binding(name, &mut names);
        }
    }
    if names.is_empty() {
        return false;
    }
    cx.locals.push(names);
    cx.consts.push(HashMap::default());
    true
}

fn pop_loop_bindings(cx: &mut Cx) {
    cx.locals.pop();
    cx.consts.pop();
}

fn bind_short_consts(defs: &[N], cx: &mut Cx) {
    let Some(frame) = cx.consts.last_mut() else {
        return;
    };
    for def in defs {
        let Data::VarDef {
            name,
            value: Some(value),
        } = &def.data
        else {
            continue;
        };
        let Data::Symbol { name, .. } = &name.data else {
            continue;
        };
        let primitive = matches!(
            value.data,
            Data::Number { .. } | Data::String { .. } | Data::True | Data::False | Data::Null
        );
        if primitive && codegen::print(value).len() < name.len() {
            frame.insert(name.clone(), Rc::clone(value));
            cx.consts_bound = true;
        }
    }
}

fn bool_key(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

/// terser `lib/compress/index.js` defaults: `pure_getters` is `false`, `"strict"`, or `true`.
fn pure_getters_of(value: &Value) -> PureGetters {
    match value {
        Value::Bool(false) => PureGetters::Off,
        Value::Bool(true) => PureGetters::On,
        Value::String(s) if s.contains("strict") => PureGetters::Strict,
        Value::String(_) => PureGetters::On,
        _ => PureGetters::Off,
    }
}

thread_local! {
    /// The first JavaScript exception `evaluate` would have thrown out of terser's
    /// `minify` (`1n % 0n`, `2n ** -1n`, `+1n`): a name and a message.
    static EVAL_ERROR: std::cell::Cell<Option<(&'static str, &'static str)>> = const { std::cell::Cell::new(None) };
    /// `compress` calls running now (`unsafe_Function` compresses the code it parses).
    static COMPRESS_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// terser's `_eval` throws where JavaScript does (`left % right` on `1n`, `0n`): the
/// exception leaves `minify`. The compressor goes on; only the first exception is kept.
pub(crate) fn throws(name: &'static str, message: &'static str) {
    EVAL_ERROR.with(|e| {
        if e.get().is_none() {
            e.set(Some((name, message)));
        }
    });
}

/// The exception the last [`compress`] call raised in terser, if any: `minify` fails
/// with it (name, message).
pub fn take_error() -> Option<(&'static str, &'static str)> {
    EVAL_ERROR.with(|e| e.take())
}

/// Run the passes that are switched on in `minify_opts.compress`.
///
/// `None` for `compress` means terser's default, which turns compress on.
/// `false` leaves the tree alone.
pub fn compress(root: &N, minify_opts: &Value) -> N {
    compress_with_callbacks(root, minify_opts, None, None)
}

/// Run compression with Rust predicates for function-valued `pure_funcs` and `top_retain`.
pub fn compress_with_callbacks(
    root: &N,
    minify_opts: &Value,
    pure_funcs_callback: Option<std::sync::Arc<dyn Fn(&N) -> bool + Send + Sync>>,
    top_retain_callback: Option<std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>>,
) -> N {
    if COMPRESS_DEPTH.with(|d| d.get()) == 0 {
        EVAL_ERROR.with(|e| e.set(None));
        drop_unused::clear_unused_flags();
    }
    COMPRESS_DEPTH.with(|d| d.set(d.get() + 1));
    let out = compress_passes(root, minify_opts, pure_funcs_callback, top_retain_callback);
    COMPRESS_DEPTH.with(|d| d.set(d.get() - 1));
    out
}

fn compress_passes(
    root: &N,
    minify_opts: &Value,
    pure_funcs_callback: Option<std::sync::Arc<dyn Fn(&N) -> bool + Send + Sync>>,
    top_retain_callback: Option<std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>>,
) -> N {
    let mut opts = match minify_opts.get("compress") {
        Some(Value::Bool(false)) => return Rc::clone(root),
        Some(value) => Opts::from_compress(value),
        None => Opts::defaults(),
    };
    if let Some(callback) = top_retain_callback.filter(|_| {
        minify_opts
            .get("compress")
            .and_then(|compress| compress.get("top_retain"))
            .and_then(Value::as_object)
            .and_then(|object| object.get("__terser_type"))
            .and_then(Value::as_str)
            == Some("Function")
    }) {
        opts.top_retain = Some(TopRetain::Callback(callback));
    }
    // Options later versions add: `defaults(.., croak)` rejects them (the other unknown
    // keys are ignored here).
    if let Some(Value::Object(obj)) = minify_opts.get("compress") {
        for key in obj.keys() {
            match key.as_str() {
                "builtins_pure" => {
                    throws("DefaultsError", "`builtins_pure` is not a supported option")
                }
                "builtins_ecma" => {
                    throws("DefaultsError", "`builtins_ecma` is not a supported option")
                }
                _ => {}
            }
        }
    }
    // terser `lib/compress/index.js` `Compressor.compress`: repeat `passes` times.
    // `expression` wraps the completion value in `return` before the passes and
    // unwraps after, so `first_in_statement` is false while a conditional is
    // optimized and `negate_iife` does not see a statement-leading function.
    // terser `Compressor` `mangle_options`: `minify` passes `options.mangle`.
    let mangle = match minify_opts.get("mangle") {
        None => Some(false),
        Some(Value::Bool(false)) | Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(
            m.get("toplevel").is_some_and(|v| v.as_bool() == Some(true))
                || m.get("module").is_some_and(|v| v.as_bool() == Some(true)),
        ),
        Some(_) => Some(false),
    };
    let passes = opts.passes.max(1);
    let expression = opts.expression;
    // Node flags of an earlier `minify` (ids start from zero again).
    unary::clear_undefined_flags();
    natives::set_raw_options(minify_opts);
    let saved_ie8 = syms::set_ie8(opts.ie8);
    let pure_funcs = minify_opts
        .get("compress")
        .and_then(|c| c.get("pure_funcs"))
        .map(call::PureFuncs::of)
        .unwrap_or_default();
    let pure_funcs = if let Some(callback) = pure_funcs_callback.filter(|_| {
        minify_opts
            .get("compress")
            .and_then(|compress| compress.get("pure_funcs"))
            .and_then(Value::as_object)
            .and_then(|object| object.get("__terser_type"))
            .and_then(Value::as_str)
            == Some("Function")
    }) {
        call::PureFuncs::Callback(callback)
    } else {
        pure_funcs
    };
    let _pure_options = call::set_pure_options(call::PureOptions {
        side_effects: opts.side_effects,
        pure_funcs,
    });
    let drop_console = minify_opts
        .get("compress")
        .and_then(|c| c.get("drop_console"))
        .and_then(call::DropConsole::of);
    // terser `toplevel.resolve_defines(this)`.
    let global_defs = minify_opts
        .get("compress")
        .and_then(|c| c.get("global_defs"));
    let mut tree = global_defs::resolve_defines(root, global_defs, opts.module);
    if expression {
        tree = process_expression(&tree, true);
    }
    let mut min_count = usize::MAX;
    let mut stopping = false;
    for pass in 0..passes {
        trace::trace!("pass", n = pass);
        // terser `if (pass === 0 && this.option("drop_console"))`: before reduce_vars.
        // `reset_opt_flags` (with `reduce_vars`, or after the first pass) clears the
        // empty functions' `SQUEEZED`.
        let mut squeezed = ast::IdBits::default();
        if pass == 0 {
            if let Some(dc) = &drop_console {
                tree = call::drop_console(&tree, dc, opts.module, &mut squeezed);
                if opts.reduce_vars {
                    squeezed.clear();
                }
            }
        }
        tree = compress_pass(&tree, opts.clone(), mangle, squeezed);
        // terser: with `passes > 1`, stop once a pass does not lower the node count twice
        // in a row.
        if passes > 1 {
            let mut count = 0usize;
            ast::walk(&tree, &mut |_| {
                count += 1;
                false
            });
            if count < min_count {
                min_count = count;
                stopping = false;
            } else if stopping {
                break;
            } else {
                stopping = true;
            }
        }
    }
    eval::set_mangled_symbols(ast::IdSet::default());
    if expression {
        tree = process_expression(&tree, false);
    }
    syms::set_ie8(saved_ie8);
    tree
}

/// terser `index.js` `AST_Scope.process_expression`.
///
/// The transformer returns every node, so it does not descend on its own.
/// Only the completion position is rewritten: the last statement of a block,
/// both branches of `if`, and the body of `with`. Functions and classes stay
/// closed. `insert` turns that statement into `return`; the unwrap turns
/// `return` back into a statement (`void 0` when the return has no value).
fn process_expression(n: &N, insert: bool) -> N {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } => Rc::clone(n),
        Data::Simple { body } if insert => eval::atom(
            n,
            Data::Return {
                value: Some(Rc::clone(body)),
            },
        ),
        Data::Return { value } if !insert => {
            let body = match value {
                Some(v) => Rc::clone(v),
                None => eval::void0(n),
            };
            eval::simple(n, body)
        }
        // keep below: `process_expression` edits `if` / `with` / block bodies in place
        // (index.js 606-617).
        Data::Toplevel { body } => {
            rewrite_completion(n, body, insert, |body| Data::Toplevel { body })
        }
        Data::Block { body } => rewrite_completion(n, body, insert, |body| Data::Block { body }),
        Data::If { cond, body, alt } => {
            let body_m = process_expression(body, insert);
            let alt_m = alt.as_ref().map(|a| process_expression(a, insert));
            let same_alt = match (alt, &alt_m) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            if Rc::ptr_eq(&body_m, body) && same_alt {
                Rc::clone(n)
            } else {
                eval::edit(
                    n,
                    Data::If {
                        cond: Rc::clone(cond),
                        body: body_m,
                        alt: alt_m,
                    },
                )
            }
        }
        Data::With { expr, body } => {
            let body_m = process_expression(body, insert);
            if Rc::ptr_eq(&body_m, body) {
                Rc::clone(n)
            } else {
                eval::edit(
                    n,
                    Data::With {
                        expr: Rc::clone(expr),
                        body: body_m,
                    },
                )
            }
        }
        _ => Rc::clone(n),
    }
}

fn rewrite_completion(n: &N, body: &[N], insert: bool, wrap: impl Fn(Vec<N>) -> Data) -> N {
    let Some(last) = body.last() else {
        return Rc::clone(n);
    };
    let last_m = process_expression(last, insert);
    if Rc::ptr_eq(&last_m, last) {
        return Rc::clone(n);
    }
    let mut next = body.to_vec();
    *next.last_mut().unwrap() = last_m;
    eval::edit(n, wrap(next))
}

fn compress_pass(root: &N, opts: Opts, mangle: Option<bool>, squeezed: ast::IdBits) -> N {
    let collapse_vars = opts.collapse_vars;
    let reduce_vars_on = opts.reduce_vars;
    let unused = opts.unused;
    let toplevel_vars = opts.toplevel_vars;
    let toplevel_funcs = opts.toplevel_funcs;
    let evaluate = opts.evaluate;
    let module = opts.module;
    drop_unused::set_options(opts.keep_assign, opts.top_retain.clone());
    drop_unused::clear_param_flags();
    eval::set_options(opts.unsafe_opt, opts.unsafe_regexp, opts.typeofs);
    drop_unused::set_keep(
        opts.keep_fargs,
        opts.keep_fnames.clone(),
        opts.keep_classnames.clone(),
    );
    let mut cx = Cx {
        opts,
        frames: vec![HashMap::default()],
        asm_frame: None,
        in_bool: false,
        eq_cmp: false,
        keep_block: false,
        in_with: false,
        in_for_init: false,
        in_lhs: false,
        locals: vec![HashSet::default()],
        consts: vec![HashMap::default()],
        consts_bound: false,
        syms: None,
        squeezed: RefCell::new(squeezed),
        optimized: RefCell::new(ast::IdBits::default()),
        truthy_falsy: RefCell::new(ast::IdMap::default()),
        write_only: RefCell::new(ast::IdSet::default()),
        stack: Vec::new(),
        parents: Vec::new(),
        pending_vars: RefCell::new(Vec::new()),
        iife_args: RefCell::new(ast::IdMap::default()),
        reassoc_at: std::cell::Cell::new(None),
        retransform: std::cell::Cell::new(false),
        scope_cache: RefCell::new(HashMap::default()),
        scope_def_names: RefCell::new(HashMap::default()),
        copied_lambdas: RefCell::new(HashMap::default()),
        scope_all_names: RefCell::new(HashMap::default()),
        pre_tighten: RefCell::new(ast::IdBits::default()),
        transform_body: RefCell::new(ast::IdSet::default()),
        foreign_lambda: None,
        injected: RefCell::new(HashMap::default()),
        injected_refs: RefCell::new(HashMap::default()),
        label_refs: RefCell::new(loops::collect_label_refs(root)),
    };
    // terser `Compressor` constructor: `module` sets `directives["use strict"]`.
    if module {
        cx.frames[0].insert("use strict".into(), 0);
    }
    // terser `Compressor.compress`: `figure_out_scope` every pass gives the definitions
    // and their `references`; `reset_opt_flags` adds the reduce_vars facts (`fixed`,
    // `single_use`, `assignments`, `escaped`) only with the option.
    let mut table = ast::prof::time("compress.scope", || syms::bind_strict(root, module));
    // terser `size.js`: a mangleable symbol is one character when mangle options exist.
    if let Some(mangle_toplevel) = mangle {
        let mut set = ast::IdSet::default();
        for (nid, id) in table.node_def.borrow().iter() {
            let d = &table.defs[*id];
            let unmangleable = (d.global && !mangle_toplevel)
                || d.undeclared
                || d.pinned
                || (d.exported && !d.export_mangle)
                || d.name == "arguments";
            if !unmangleable {
                set.insert(*nid);
            }
        }
        eval::set_mangled_symbols(set);
        eval::set_known_symbols(
            table.node_def.borrow().keys().copied().collect(),
            mangle_toplevel,
        );
    } else {
        eval::set_mangled_symbols(ast::IdSet::default());
        eval::set_known_symbols(ast::IdSet::default(), false);
    }
    if reduce_vars_on {
        ast::prof::time("compress.reduce_vars", || {
            reduce_vars::analyze(
                &mut table,
                root,
                &reduce_vars::Env {
                    unused,
                    evaluate,
                    toplevel_vars,
                    toplevel_funcs,
                },
            )
        });
    }
    cx.syms = Some(table);
    let out = ast::prof::time("compress.transform", || transform(root, &mut cx));
    tighten::clear_summaries();
    call::clear_func_facts();
    drop_unused::clear_caches();
    let out = if let Some(table) = &cx.syms {
        ast::prof::time("compress.drop_replaced", || {
            syms::drop_replaced_toplevel(
                &out,
                table,
                unused,
                toplevel_vars,
                cx.opts.top_retain.as_ref(),
            )
        })
    } else {
        out
    };
    let _ = collapse_vars;
    check_ids("transform", &out);
    // No whole-tree `drop_unused` here: terser runs it once per scope, in each scope's
    // optimize (`transform` does, toplevel included). The port used to run it again on the
    // result without the compressor; that second run never changed a tree (every board
    // case and all 779 lwc-rollup inputs came back as the same node).
    let _ = (unused, toplevel_vars, toplevel_funcs);
    out
}

/// `ast::check_ids` on a pass's tree. An id on two nodes is a site that kept an id
/// (`rebuild`) where terser makes a new object, or that kept the old version in the tree as
/// well. Debug builds panic; `TERSER_CHECK_IDS=log` prints instead (in any build), and `=off`
/// skips the check.
fn check_ids(stage: &str, root: &N) {
    let mode = std::env::var("TERSER_CHECK_IDS").unwrap_or_default();
    if mode == "off" || (!cfg!(debug_assertions) && mode.is_empty()) {
        return;
    }
    let dups = ast::check_ids(root);
    if dups.is_empty() {
        return;
    }
    if mode == "log" {
        for (id, a, b) in &dups {
            eprintln!("check_ids {stage}: {id:?} on {a} and {b}");
        }
        return;
    }
    let (id, a, b) = dups[0];
    panic!(
        "check_ids after {stage}: {} ids on two nodes, first {id:?} on {a} and {b}",
        dups.len()
    );
}

struct Cx {
    opts: Opts,
    frames: Vec<HashMap<String, usize>>,
    /// The frame that holds `use asm` (`lookup("use asm")`, asked on every node).
    asm_frame: Option<usize>,
    in_bool: bool,
    eq_cmp: bool,
    keep_block: bool,
    in_with: bool,
    in_for_init: bool,
    /// Symbol is the target of an assignment, update, or for-in/of.
    /// terser `Compressor.is_lhs` / `inference.js` `is_lhs`.
    in_lhs: bool,
    locals: Vec<HashSet<String>>,
    consts: Vec<HashMap<String, N>>,
    /// `bind_short_consts` put a value in some frame of `consts`.
    consts_bound: bool,
    syms: Option<syms::SymTable>,
    /// terser `SQUEEZED` (`index.js` `Compressor.before`): `before` returns the node.
    /// Flags are keyed by node id, so a rebuild that keeps the id (terser's in-place
    /// edit) keeps them; ids are never reused, so nothing has to be kept alive.
    squeezed: RefCell<ast::IdBits>,
    /// terser `OPTIMIZED` (`index.js` `def_optimize`): the per-type optimizer does not run
    /// again. Set by `transform` on what `optimize` returned, and by an optimizer on a node
    /// it made and optimized itself (`make_node(..).optimize(compressor)`, `set_optimized`):
    /// an assignment built by `AST_Conditional` (`x = (y ? 2 : 2)` becomes `x = (y, 2)` and
    /// is not lifted to `y, x = 2`), a switch-built `if` (not turned into `c && s` later).
    optimized: RefCell<ast::IdBits>,
    /// terser `TRUTHY` / `FALSY` (`def_optimize(AST_Binary)` `||` / `&&`): a logical
    /// expression whose value is known to be truthy (`true`) or falsy (`false`).
    truthy_falsy: RefCell<ast::IdMap<bool>>,
    /// terser `WRITE_ONLY`: an assignment or `++` / `--` whose value is discarded,
    /// set by `drop_side_effect_free` and read by `drop_unused` (`assign_as_unused`).
    write_only: RefCell<ast::IdSet>,
    /// Ancestors for `def_optimize(AST_Binary)` (`in_boolean_context`, `parent()`).
    stack: Vec<N>,
    /// terser `TreeWalker.stack`. Last node is `self()`, the one before it is `parent()`.
    parents: Vec<N>,
    /// terser `flatten_fn` splices `var` declarations into the scope body after
    /// the statement holding the inlined call. Keyed by that statement's id.
    pending_vars: RefCell<Vec<(ast::NodeId, N)>>,
    /// terser collapse `extract_args` / `remove_candidate` edit `iife.args` while the
    /// callee is optimized, before the arguments are descended. By call id: the new
    /// argument list, taken by the call's `map_children` (body.rs `tighten_body`).
    pub(crate) iife_args: RefCell<ast::IdMap<Vec<N>>>,
    /// The node `transform` is folding. `x && (y && z)` reassociated there
    /// (`eval.rs` `reassoc_lazy`) is `self.transform(compressor)` again (index.js 2931),
    /// which needs `transform`'s stack: the fold sets `retransform` and `transform` runs.
    reassoc_at: std::cell::Cell<Option<ast::NodeId>>,
    retransform: std::cell::Cell<bool>,
    /// Name sets computed from an ancestor scope node while it is on the stack
    /// (its bindings, its free references). The node is kept so its address
    /// cannot be reused.
    scope_cache: RefCell<HashMap<(usize, u8), (N, std::rc::Rc<HashSet<String>>)>>,
    /// The declared names of each symbol-table scope (`body.rs` `visible_names`), with the
    /// length of its `scope_defs` when they were collected (`define_hoisted` appends).
    scope_def_names: RefCell<HashMap<usize, (usize, std::rc::Rc<HashSet<String>>)>>,
    /// `body.rs` `copied_lambda` of a function node (kept, so its address is its own), with
    /// the size of `SymTable.copied_decls` when it was asked: the set only grows.
    pub(crate) copied_lambdas: RefCell<HashMap<usize, (N, usize, bool)>>,
    /// The names of every definition of each symbol-table scope, undeclared globals
    /// included (`call.rs` `can_inject_symbols`), cached like `scope_def_names`.
    scope_all_names: RefCell<HashMap<usize, (usize, std::rc::Rc<HashSet<String>>)>>,
    /// Nodes terser `.optimize()`s once where they are made (an inlined lambda
    /// copy): `tighten_body` runs on them before their children are descended,
    /// and never again (`OPTIMIZED`).
    pre_tighten: RefCell<ast::IdBits>,
    /// A loop body an optimizer made that terser `.transform(compressor)`s at once
    /// (`if_break_in_loop` `drop_it`): `transform` runs it after the loop's optimize.
    transform_body: RefCell<ast::IdSet>,
    /// The lambda whose `pre_tighten` is running. terser calls its
    /// `.optimize()` from the reference or call it replaces, so the lambda is
    /// not on the stack: `find_scope()` is the enclosing scope and
    /// `compressor.self()` is not a lambda.
    foreign_lambda: Option<ast::NodeId>,
    /// Names `flatten_fn` has added to a scope's `variables`, by scope.
    injected: RefCell<HashMap<ScopeKey, HashSet<String>>>,
    /// terser `def.references.length` of an injected name, by the scope it
    /// was appended to: the parameter's reads in the inlined body plus the
    /// injected assignment.
    injected_refs: RefCell<HashMap<(ScopeKey, String), usize>>,
    /// terser `AST_Label.references`, by label id (`loops.rs` `collect_label_refs`).
    label_refs: RefCell<ast::IdMap<ast::IdSet>>,
}

impl Cx {
    /// Cached `f(node)` for an ancestor scope node. `kind` separates the sets.
    pub(crate) fn cached_names(
        &self,
        node: &N,
        kind: u8,
        f: impl FnOnce(&N) -> HashSet<String>,
    ) -> std::rc::Rc<HashSet<String>> {
        let key = (Rc::as_ptr(node) as usize, kind);
        if let Some((_, set)) = self.scope_cache.borrow().get(&key) {
            return std::rc::Rc::clone(set);
        }
        let set = std::rc::Rc::new(f(node));
        self.scope_cache
            .borrow_mut()
            .insert(key, (Rc::clone(node), std::rc::Rc::clone(&set)));
        set
    }

    /// The names of scope `id`'s definitions (`SymTable.scope_defs`), cached until
    /// `define_hoisted` adds one.
    pub(crate) fn scope_all_names(
        &self,
        table: &syms::SymTable,
        id: usize,
    ) -> Option<std::rc::Rc<HashSet<String>>> {
        let defs = table.scope_defs.get(&id)?;
        let mut cache = self.scope_all_names.borrow_mut();
        if let Some((len, names)) = cache.get(&id) {
            if *len == defs.len() {
                return Some(std::rc::Rc::clone(names));
            }
        }
        let names: std::rc::Rc<HashSet<String>> =
            std::rc::Rc::new(defs.iter().map(|&d| table.defs[d].name.clone()).collect());
        cache.insert(id, (defs.len(), std::rc::Rc::clone(&names)));
        Some(names)
    }

    fn shadowed(&self, name: &str) -> bool {
        self.locals.iter().any(|set| set.contains(name))
    }

    /// terser `AST_SymbolRef.is_declared` (without `unsafe`): the reference's
    /// definition when the symbol table has it, else a binding of the name
    /// in scope.
    fn declared_ref(&self, n: &N, name: &str) -> bool {
        if let Some(table) = &self.syms {
            if let Some(id) = table.def_of(n) {
                return !table.defs[id].undeclared;
            }
        }
        self.shadowed(name)
    }

    /// `lambda.uses_arguments` from this pass's scope analysis; `None` for a function it
    /// has not seen (made during the pass).
    pub(crate) fn lambda_uses_arguments(&self, func: &N) -> Option<bool> {
        let t = self.syms.as_ref()?;
        let s = t.scope_of(func)?;
        Some(
            !matches!(
                func.data,
                Data::Func {
                    kind: ast::FuncKind::Arrow,
                    ..
                }
            ) && t.scope_uses_arguments.get(s).copied().unwrap_or(false),
        )
    }

    /// `lambda.pinned()` (`uses_eval || uses_with`) from this pass's scope analysis.
    pub(crate) fn lambda_pinned(&self, func: &N) -> Option<bool> {
        let t = self.syms.as_ref()?;
        let s = t.scope_of(func)?;
        Some(t.scope_pinned.get(s).copied().unwrap_or(false))
    }

    /// terser `AST_SymbolRef.is_declared`: declared, or (with `unsafe`) one of
    /// `global_names`.
    fn is_declared(&self, n: &N, name: &str) -> bool {
        self.declared_ref(n, name) || natives::declared_global(name, self)
    }

    fn const_value(&self, name: &str) -> Option<&N> {
        // Every frame is empty unless `bind_short_consts` ran (a pass without a symbol
        // table): no walk up the name stack for each reference then.
        if !self.consts_bound {
            return None;
        }
        for (locals, consts) in self.locals.iter().rev().zip(self.consts.iter().rev()) {
            if let Some(value) = consts.get(name) {
                return Some(value);
            }
            if locals.contains(name) {
                return None;
            }
        }
        None
    }

    /// Most nodes open nothing: answered without the call.
    #[inline]
    fn enter(&mut self, n: &N) -> Enter {
        if !matches!(
            n.data,
            Data::Func { .. }
                | Data::StaticBlock { .. }
                | Data::Block { .. }
                | Data::Catch { .. }
                | Data::Class { .. }
                | Data::Directive { .. }
                | Data::Toplevel { .. }
        ) {
            return Enter::None;
        }
        self.enter_scope(n)
    }

    #[inline(never)]
    fn enter_scope(&mut self, n: &N) -> Enter {
        let ptr = Rc::as_ptr(n) as usize;
        match &n.data {
            Data::Func { args, body, .. } => {
                self.frames.push(HashMap::default());
                let mut names = HashSet::default();
                for arg in args {
                    collect_binding(arg, &mut names);
                }
                scan_hoisted(body, &mut names);
                self.locals.push(names);
                self.consts.push(HashMap::default());
                Enter::Scope
            }
            Data::StaticBlock { body } => {
                self.frames.push(HashMap::default());
                let mut names = HashSet::default();
                scan_lexical(body, &mut names);
                self.locals.push(names);
                self.consts.push(HashMap::default());
                Enter::Scope
            }
            Data::Block { body } => {
                let mut names = HashSet::default();
                scan_lexical(body, &mut names);
                self.locals.push(names);
                self.consts.push(HashMap::default());
                Enter::Locals
            }
            Data::Catch { arg, .. } => {
                let mut names = HashSet::default();
                if let Some(arg) = arg {
                    collect_binding(arg, &mut names);
                }
                self.locals.push(names);
                self.consts.push(HashMap::default());
                Enter::Locals
            }
            Data::Class { .. } => {
                let already = self.lookup("use strict").is_some();
                self.frames.push(HashMap::default());
                self.locals.push(HashSet::default());
                self.consts.push(HashMap::default());
                if !already {
                    self.frames
                        .last_mut()
                        .unwrap()
                        .insert("use strict".into(), ptr);
                }
                Enter::Scope
            }
            Data::Directive { value, .. } => {
                if self.lookup(value).is_none() {
                    self.frames.last_mut().unwrap().insert(value.clone(), ptr);
                    if value == "use asm" {
                        self.asm_frame = Some(self.frames.len() - 1);
                    }
                }
                Enter::None
            }
            // Toplevel `var` / function decls are bindings for the whole program.
            // The root locals frame starts empty; without this scan, `shadowed`
            // misses `var String` when `reduce_vars` is off and `is_undeclared_ref`
            // would treat `String(x)` as the global constructor.
            Data::Toplevel { body } => {
                if let Some(names) = self.locals.last_mut() {
                    scan_hoisted(body, names);
                }
                Enter::None
            }
            _ => Enter::None,
        }
    }

    #[inline]
    fn leave(&mut self, entered: Enter) {
        match entered {
            Enter::Scope => {
                self.frames.pop();
                if self.asm_frame.is_some_and(|i| i >= self.frames.len()) {
                    self.asm_frame = None;
                }
                self.locals.pop();
                self.consts.pop();
            }
            Enter::Locals => {
                self.locals.pop();
                self.consts.pop();
            }
            Enter::None => {}
        }
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        for frame in self.frames.iter().rev() {
            if let Some(ptr) = frame.get(name) {
                return Some(*ptr);
            }
        }
        None
    }

    /// terser `has_directive("use asm")`: a directive seen on the way down, or one at the
    /// head of the scope that is `self()` (its body is not walked yet when it is optimized).
    #[inline]
    fn in_asm(&self) -> bool {
        self.asm_frame.is_some()
            || self
                .parents
                .last()
                .is_some_and(|n| was_scope(&n.data) && scope_has_directive(n, "use asm"))
    }

    fn drop_directive(&self, value: &str, ptr: usize) -> bool {
        let known = value == "use strict" || value == "use asm";
        !known || self.lookup(value) != Some(ptr)
    }

    /// terser `set_flag(opt, OPTIMIZED)`: a later `transform` does not run `def_optimize` on
    /// `n` again.
    /// `new` stands for `old` (a copy of terser's shared object): it gets `old`'s
    /// `SQUEEZED` and `OPTIMIZED`, and a pending `.optimize()`.
    pub(crate) fn copy_flags(&self, old: &N, new: &N) {
        for set in [&self.squeezed, &self.optimized, &self.pre_tighten] {
            if set.borrow().contains(&old.id()) {
                set.borrow_mut().insert(new.id());
            }
        }
    }

    #[inline]
    pub(crate) fn set_optimized(&self, n: &N) {
        self.optimized.borrow_mut().insert(n.id());
    }

    /// terser `has_flag(node, TRUTHY)` (`Some(true)`) / `has_flag(node, FALSY)` (`Some(false)`).
    pub(crate) fn truth_flag(&self, n: &N) -> Option<bool> {
        self.truthy_falsy.borrow().get(&n.id()).copied()
    }

    /// terser `set_flag(node, TRUTHY | FALSY)`.
    pub(crate) fn set_truth_flag(&self, n: &N, truthy: bool) {
        self.truthy_falsy.borrow_mut().insert(n.id(), truthy);
    }

    /// terser `set_flag(node, WRITE_ONLY)` / `clear_flag`.
    pub(crate) fn set_write_only(&self, n: &N, on: bool) {
        if on {
            self.write_only.borrow_mut().insert(n.id());
        } else {
            self.write_only.borrow_mut().remove(&n.id());
        }
    }

    pub(crate) fn is_write_only(&self, n: &N) -> bool {
        self.write_only.borrow().contains(&n.id())
    }

    fn is_optimized(&self, n: &N) -> bool {
        self.optimized.borrow().contains(&n.id())
    }

    fn is_squeezed(&self, n: &N) -> bool {
        self.squeezed.borrow().contains(&n.id())
    }

    /// The flags of terser's `made.transform(compressor)` when `made`'s children are already
    /// transformed (SQUEEZED or OPTIMIZED): `out`, what optimizing `made` returned, is
    /// `OPTIMIZED`, and `SQUEEZED` when it is `made` itself.
    pub(crate) fn transformed(&self, made: &N, out: &N) {
        self.set_optimized(out);
        if out.id() == made.id() {
            self.squeezed.borrow_mut().insert(out.id());
        }
    }

    /// terser `TreeWalker.parent`: the node wrapped around the one being optimized.
    fn parent(&self) -> Option<&N> {
        let len = self.parents.len();
        if len >= 2 {
            self.parents.get(len - 2)
        } else {
            None
        }
    }

    /// terser `TreeWalker.is_within_loop`.
    fn in_loop(&self) -> bool {
        let stack = &self.parents;
        if stack.is_empty() {
            return false;
        }
        let mut i = stack.len() - 1;
        let mut child = &stack[i];
        while i > 0 {
            i -= 1;
            let node = &stack[i];
            if matches!(node.data, Data::Func { .. }) {
                return false;
            }
            let inside = match &node.data {
                Data::For { init, .. } => {
                    !init.as_ref().is_some_and(|init| init.id() == child.id())
                }
                Data::ForIn { object, .. } | Data::ForOf { object, .. } => {
                    object.id() != child.id()
                }
                Data::While { .. } | Data::Do { .. } => true,
                _ => false,
            };
            if inside {
                return true;
            }
            child = node;
        }
        false
    }

    fn parent_is_simple(&self) -> bool {
        self.parents
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|p| matches!(p.data, Data::Simple { .. }))
    }

    fn parent_is_class(&self) -> bool {
        self.parents
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|p| matches!(p.data, Data::Class { .. }))
    }

    fn nearest_scope_is_class(&self) -> bool {
        for node in self.parents.iter().rev() {
            match &node.data {
                Data::Class { .. } => return true,
                Data::Func { .. } | Data::Toplevel { .. } | Data::StaticBlock { .. } => {
                    return false
                }
                _ => {}
            }
        }
        false
    }

    fn in_default_assign(&self) -> bool {
        for node in self.parents.iter().rev().skip(1) {
            match &node.data {
                Data::DefaultAssign { .. } => return true,
                Data::Block { .. }
                | Data::Func { .. }
                | Data::Toplevel { .. }
                | Data::StaticBlock { .. }
                | Data::Class { .. } => return false,
                _ => {}
            }
        }
        false
    }

    fn in_computed_key(&self) -> bool {
        if !self.opts.evaluate {
            return false;
        }
        let Some(self_node) = self.parents.last() else {
            return false;
        };
        self.parents.iter().rev().skip(1).any(|p| {
            matches!(&p.data, Data::Prop { key: ast::Key::Computed(key), .. } if key.id() == self_node.id())
        })
    }

    fn parent_calls(&self, node: &N) -> bool {
        let Some(parent) = self.parents.iter().rev().nth(1) else {
            return false;
        };
        let Data::Call {
            expr,
            is_new: false,
            ..
        } = &parent.data
        else {
            return false;
        };
        expr.id() == node.id() || self.parents.last().is_some_and(|top| expr.id() == top.id())
    }
}

/// A scope for `Cx.injected`: its index in the symbol table, or the scope node's id when
/// the table does not know it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ScopeKey {
    Index(usize),
    Node(ast::NodeId),
}

enum Enter {
    None,
    Scope,
    Locals,
}

fn collect_binding(n: &N, names: &mut HashSet<String>) {
    match &n.data {
        Data::Symbol { name, .. } => {
            names.insert(name.clone());
        }
        Data::DefaultAssign { left, .. } | Data::Assign { left, .. } => {
            collect_binding(left, names)
        }
        Data::Destructuring { names: inner, .. } => {
            for n in inner {
                collect_binding(n, names);
            }
        }
        Data::Spread { expr } => collect_binding(expr, names),
        Data::Prop { value, .. } => collect_binding(value, names),
        Data::VarDef { name, .. } => collect_binding(name, names),
        _ => {}
    }
}

fn scan_hoisted(body: &[N], names: &mut HashSet<String>) {
    for n in body {
        scan_hoisted_node(n, names);
    }
}

fn scan_hoisted_node(n: &N, names: &mut HashSet<String>) {
    match &n.data {
        Data::Defs {
            kind: ast::DefKind::Var,
            defs,
            ..
        } => {
            for d in defs {
                collect_binding(d, names);
            }
        }
        Data::Func {
            kind: ast::FuncKind::Decl,
            name,
            ..
        } => {
            if let Some(name) = name {
                collect_binding(name, names);
            }
        }
        Data::Func { .. } | Data::Class { .. } => {}
        Data::Block { body } | Data::StaticBlock { body } | Data::Default { body } => {
            scan_hoisted(body, names)
        }
        Data::If { body, alt, .. } => {
            scan_hoisted_node(body, names);
            if let Some(alt) = alt {
                scan_hoisted_node(alt, names);
            }
        }
        Data::Labeled { body, .. }
        | Data::Do { body, .. }
        | Data::While { body, .. }
        | Data::With { body, .. }
        | Data::Finally { body } => {
            scan_hoisted_node(body, names);
        }
        Data::For { init, body, .. } => {
            if let Some(init) = init {
                scan_hoisted_node(init, names);
            }
            scan_hoisted_node(body, names);
        }
        Data::ForIn { init, body, .. } | Data::ForOf { init, body, .. } => {
            scan_hoisted_node(init, names);
            scan_hoisted_node(body, names);
        }
        Data::Switch { body, .. } => scan_hoisted(body, names),
        Data::Case { body, .. } => scan_hoisted(body, names),
        Data::Try {
            body,
            catch,
            finally,
        } => {
            scan_hoisted_node(body, names);
            if let Some(c) = catch {
                scan_hoisted_node(c, names);
            }
            if let Some(f) = finally {
                scan_hoisted_node(f, names);
            }
        }
        Data::Catch { body, .. } => scan_hoisted_node(body, names),
        _ => {}
    }
}

fn scan_lexical(body: &[N], names: &mut HashSet<String>) {
    for n in body {
        if let Data::Defs { kind, defs, .. } = &n.data {
            if matches!(
                kind,
                ast::DefKind::Let | ast::DefKind::Const | ast::DefKind::Using
            ) {
                for d in defs {
                    collect_binding(d, names);
                }
            }
        }
        if let Data::Class {
            stmt: true,
            name: Some(name),
            ..
        } = &n.data
        {
            collect_binding(name, names);
        }
    }
}

/// terser `lib/compress/index.js` `Compressor.before`.
///
/// Descend, descend again, then `optimize` (`def_optimize`). A node whose
/// optimizer returned it unchanged is `SQUEEZED` and the second descend does
/// not walk it. A replacement is `OPTIMIZED`, so the second descend still
/// walks its children but does not run its optimizer again. That is why a
/// switch that became `if (c) { stmt; }` is not then rewritten to `c && stmt`.
fn transform(n: &N, cx: &mut Cx) -> N {
    // The second descend meets every child again: answered before anything is set up.
    if cx.is_squeezed(n) {
        return Rc::clone(n);
    }
    let _x = ast::prof::excl("x.transform");
    let ptr = Rc::as_ptr(n) as usize;
    let orig = n;
    if ast::prof::enabled() {
        // Counters for per-node and per-scope normalisation (`TERSER_PROF`).
        ast::prof::add("n.visit", std::time::Duration::ZERO);
        if was_scope(&n.data) {
            ast::prof::add("n.scope", std::time::Duration::ZERO);
        }
    }
    // terser `Compressor.before`: hoist before descending. An enclosing `use asm` skips it.
    let hoisted;
    let n = if was_scope(&n.data) && !cx.in_asm() && !scope_has_directive(n, "use asm") {
        let _x = ast::prof::excl("x.hoist");
        hoisted = hoist::hoist(
            n,
            cx.opts.hoist_props,
            cx.opts.hoist_funs,
            cx.opts.hoist_vars,
            cx.opts.toplevel_vars,
            cx.opts.top_retain.as_ref(),
            cx.syms.as_ref(),
        );
        // terser `AST_Definitions.to_assignments`.
        let assigned = hoist::take_assigned();
        if let Some(table) = cx.syms.as_mut() {
            for (name, has_value) in &assigned {
                let Some(id) = table.def_of(name) else {
                    continue;
                };
                let d = &mut table.defs[id];
                if *has_value && cx.opts.reduce_vars {
                    d.fixed = None;
                    d.fixed_null = false;
                }
                d.eliminated.set(d.eliminated.get() + 1);
                d.unreplaced.set(d.unreplaced.get() + 1);
            }
        }
        let created = hoist::take_created();
        if !created.is_empty() {
            if let Some(table) = cx.syms.as_mut() {
                table.define_hoisted(created);
            }
        }
        // The rebuilt scope (and anything `hoist` rebuilt in it) keeps its id, so its scope,
        // definitions and flags; what `hoist` made is new and has none (terser `make_node`).
        // A rebuilt `fixed` value is followed (terser's `fixed` reads the edited object).
        if !Rc::ptr_eq(&hoisted, n) {
            follow_rebuilt(cx, n, &hoisted);
        }
        &hoisted
    } else {
        n
    };
    cx.parents.push(Rc::clone(n));
    let entered = cx.enter(n);
    // `use asm`: `def_optimize` returns self before setting `OPTIMIZED`.
    // `before` still descends twice and sets `SQUEEZED`.
    if cx.in_asm() {
        let once = map_children(n, cx);
        let out = map_children(&once, cx);
        mark_squeezed(cx, &out);
        cx.leave(entered);
        cx.parents.pop();
        retarget(cx, orig, &out);
        return out;
    }
    // terser `def_optimize` skips an `OPTIMIZED` node, and `tighten_body` is
    // part of it. A node made by an optimizer was already optimized there.
    let already = cx.is_optimized(n);
    let pre = cx.pre_tighten.borrow_mut().remove(&n.id());
    let pre_node;
    let n = if pre {
        let saved = std::mem::replace(
            &mut cx.foreign_lambda,
            matches!(n.data, Data::Func { .. }).then(|| n.id()),
        );
        pre_node = after_descend(Rc::clone(n), n, cx);
        cx.foreign_lambda = saved;
        set_parent(cx, &pre_node);
        &pre_node
    } else {
        n
    };
    // `keep_block` is for this block only (a `catch` / `finally` body), not
    // for blocks nested in it.
    let keep_block = cx.keep_block;
    cx.keep_block = false;
    // The stack top is the once-rewritten node during the second descend so
    // `parent.left === self` sees updated children, then the original for `fold`.
    // The parent checks compare ids, so a rebuilt child matches; a child the first
    // descend replaced (a new id) is only in `once`, which is why the top is swapped.
    cx.stack.push(Rc::clone(n));
    let once = map_children(n, cx);
    // Most nodes come back as they were, and the stack top is already that node.
    set_top(&mut cx.stack, &once);
    set_parent(cx, &once);
    let twice = if settled(&once, cx) {
        debug_assert!(
            {
                let again = map_children(&once, cx);
                Rc::ptr_eq(&again, &once)
            },
            "a settled node changed in the second descend"
        );
        Rc::clone(&once)
    } else {
        map_children(&once, cx)
    };
    set_top(&mut cx.stack, n);
    // Fold sees the original node on the parent stack. Terser mutates in place, so
    // `parent.expression === self` still holds. The rebuilt `twice` is only the data.
    set_parent(cx, n);
    // Statement joining (`tighten`) is part of the scope/block optimizer, so it
    // runs once, after both descends. Running it inside `descend` let the second
    // walk fold a switch-built `if` into `&&`.
    cx.keep_block = keep_block;
    // Trace: the node as terser's `optimize` receives it (tighten_body is part of it).
    let traced_in = if trace::opt_on() {
        Some(trace::code(&twice))
    } else {
        None
    };
    let twice = if already || pre {
        twice
    } else {
        after_descend(twice, n, cx)
    };
    // `def_optimize`: debugger and directives are handled in `optimize`.
    // Every other node type goes through `eval::fold` (the OPT bodies landed so far).
    let skip = cx.is_optimized(&twice) || cx.is_optimized(n);
    let mut out = if skip {
        Rc::clone(&twice)
    } else if let Some(rep) = optimize(&twice, ptr, cx) {
        rep
    } else {
        cx.reassoc_at.set(Some(twice.id()));
        let folded = {
            let _x = ast::prof::excl("x.fold");
            eval::fold(&twice, cx)
        };
        cx.reassoc_at.set(None);
        if cx.retransform.replace(false) {
            // terser `return self.transform(compressor)` from inside the optimizer: `self` is
            // on the stack twice, the new left is descended into and optimized with `self`
            // as its parent, and `self` is optimized again (`OPTIMIZED` is set after that).
            transform(&folded, cx)
        } else {
            folded
        }
    };
    // terser `if_break_in_loop` `drop_it`: `self.body = ..transform(compressor)`, with the
    // loop as the body's parent. The port transforms the body once the loop is rebuilt.
    if let Data::For {
        init,
        cond,
        step,
        body,
    } = &out.data
    {
        if cx.transform_body.borrow_mut().remove(&body.id()) {
            let body_m = transform(body, cx);
            if !Rc::ptr_eq(&body_m, body) {
                // keep: `self.body = ..`.
                out = eval::edit(
                    &out,
                    Data::For {
                        init: init.clone(),
                        cond: cond.clone(),
                        step: step.clone(),
                        body: body_m,
                    },
                );
            }
        }
    }
    // `index.js` `Compressor.before`: after `optimize`, a scope runs
    // `drop_unused` and descends once more. `use asm` skips `drop_unused`.
    // Flags are copied onto the rebuilt tree: terser mutates in place, so a
    // node that was already optimized stays squeezed and is not folded again.
    // terser `.optimize(compressor)` on a node an optimizer just made (an
    // inlined lambda copy, a switch-built block): its `tighten_body` runs now,
    // on its children as they are.
    if cx.pre_tighten.borrow_mut().remove(&out.id()) {
        // A block an optimizer made is optimized with the optimizer's `self` on the stack
        // (`make_node(AST_BlockStatement, ..).optimize(compressor)`): `compressor.self()` is
        // the node being optimized, not the block.
        let lambda = matches!(out.data, Data::Func { .. });
        if lambda {
            cx.parents.push(Rc::clone(&out));
        }
        let entered = cx.enter(&out);
        let saved = std::mem::replace(&mut cx.foreign_lambda, lambda.then(|| out.id()));
        let tightened = after_descend(Rc::clone(&out), &out, cx);
        cx.foreign_lambda = saved;
        cx.leave(entered);
        if lambda {
            cx.parents.pop();
        }
        if !Rc::ptr_eq(&tightened, &out) {
            out = tightened;
        }
    }
    if let Some(traced_in) = traced_in {
        let traced_out = trace::code(&out);
        if traced_out != traced_in {
            trace::trace!(
                "opt",
                t = trace::type_name(n),
                code = traced_in,
                out = traced_out
            );
        }
    }
    // terser `opt === node` (index.js 506): the optimizer edited the node in place (a
    // rebuild that keeps the id) or left it alone. A block that `tighten_body` reduced to
    // its one statement returns that statement, a different node.
    let same = out.id() == n.id();
    if was_scope(&n.data) && was_scope(&out.data) && !cx.in_asm() {
        // `drop_unused` edits in place (its rebuilds keep the ids, so the flags); the
        // descend after it walks what is not `SQUEEZED`: what it made, and what an
        // optimizer replaced (`OPTIMIZED` only). Without `unused` it returns at once,
        // and the descend still runs.
        let dropped = if cx.opts.unused {
            let traced = if trace::on() {
                Some(trace::code(&out))
            } else {
                None
            };
            let dropped = {
                let _x = ast::prof::excl("x.drop_unused_cx");
                drop_unused::drop_unused_cx(&out, cx.opts.toplevel_vars, cx.opts.toplevel_funcs, cx)
            };
            if let Some(code) = traced {
                let after = trace::code(&dropped);
                let after = if after == code {
                    "=".to_string()
                } else {
                    after
                };
                trace::trace!(
                    "drop_unused",
                    t = trace::type_name(&out),
                    code = code,
                    out = after
                );
            }
            follow_rebuilt(cx, &out, &dropped);
            dropped
        } else {
            Rc::clone(&out)
        };
        set_parent(cx, &dropped);
        out = map_children(&dropped, cx);
        set_parent(cx, &out);
    }
    // terser `before`: a class is an `AST_Scope`, so its `drop_unused` runs
    // after its optimize and drops an unread class-expression name then, not
    // at the enclosing scope's `drop_unused`.
    if matches!(
        out.data,
        Data::Class {
            stmt: false,
            name: Some(_),
            ..
        }
    ) && cx.opts.unused
        && !cx.in_asm()
    {
        if let Some(dropped) = cx
            .syms
            .as_ref()
            .and_then(|t| drop_unused::drop_class_name(&out, t))
        {
            out = dropped;
        }
    }
    // `trim_class_iifes` is for a class only.
    if matches!(out.data, Data::Class { .. }) && cx.opts.unused && !cx.in_asm() {
        if let Some(trimmed) = drop_unused::trim_class_iifes(&out) {
            out = trimmed;
        }
    }
    cx.set_optimized(&out);
    if same {
        mark_squeezed(cx, &out);
    }
    cx.stack.pop();
    cx.leave(entered);
    cx.parents.pop();
    // terser optimizes a scope in place: the rebuilt function is the same scope.
    if matches!(n.data, Data::Func { .. }) && matches!(out.data, Data::Func { .. }) {
        if let Some(table) = cx.syms.as_ref() {
            if table.scope_of(&out).is_none() {
                if let Some(s) = table.scope_of(n) {
                    table.bind_scope(&out, s);
                }
            }
        }
    }
    retarget(cx, orig, &out);
    out
}

/// The second descend of `n` would change nothing: every child is `SQUEEZED`, so each
/// `transform` returns its node at once, and `map_children` does nothing else for this
/// kind. A call takes its edited arguments and a function its added parameters there, a
/// statement list takes pending `var`s, and without a symbol table a `const` binds by name.
fn settled(n: &N, cx: &Cx) -> bool {
    if matches!(n.data, Data::Call { .. } | Data::Func { .. })
        || cx.syms.is_none()
        || !cx.pending_vars.borrow().is_empty()
    {
        return false;
    }
    let squeezed = cx.squeezed.borrow();
    let mut all = true;
    ast::transform_children(n, &mut |c| all = all && squeezed.contains(&c.id()));
    all
}

/// The rebuild notification for `fixed` (terser's `fixed` reads the slot, so it sees an
/// object edited in place): retarget it from each node in `old` that `new` holds rebuilt
/// (same id, another node). Children are paired by id; a subtree that did not change is
/// skipped. `transform` retargets what it optimizes itself; this covers `hoist` and
/// `drop_unused`, which rebuild without going through it.
fn follow_rebuilt(cx: &mut Cx, old: &N, new: &N) {
    let _x = ast::prof::excl("x.follow_rebuilt");
    if Rc::ptr_eq(old, new) || old.id() != new.id() {
        return;
    }
    retarget(cx, old, new);
    let olds: ast::IdMap<&N> = child_refs(&old.data)
        .into_iter()
        .map(|c| (c.id(), c))
        .collect();
    for c in child_refs(&new.data) {
        if let Some(o) = olds.get(&c.id()) {
            follow_rebuilt(cx, o, c);
        }
    }
}

#[inline]
fn retarget(cx: &mut Cx, orig: &N, out: &N) {
    if Rc::ptr_eq(orig, out) {
        return;
    }
    if let Some(table) = cx.syms.as_mut() {
        syms::retarget_fixed(table, orig, out);
    }
}

/// terser `has_directive` on the stack top: `node instanceof AST_Scope && node.body`, its
/// leading directives.
fn scope_has_directive(n: &N, value: &str) -> bool {
    let body = match &n.data {
        Data::Toplevel { body } | Data::Func { body, .. } | Data::StaticBlock { body } => body,
        _ => return false,
    };
    body.iter()
        .map_while(|st| match &st.data {
            Data::Directive { value, .. } => Some(value),
            _ => None,
        })
        .any(|v| v == value)
}

/// Make `n` the top of `stack` (it is not empty).
#[inline]
fn set_top(stack: &mut [N], n: &N) {
    let top = stack.last_mut().unwrap();
    if !Rc::ptr_eq(top, n) {
        *top = Rc::clone(n);
    }
}

#[inline]
fn set_parent(cx: &mut Cx, n: &N) {
    if cx.parents.last().is_some_and(|top| Rc::ptr_eq(top, n)) {
        return;
    }
    cx.parents.pop();
    cx.parents.push(Rc::clone(n));
}

#[inline]
fn was_scope(data: &Data) -> bool {
    matches!(
        data,
        Data::Toplevel { .. } | Data::Func { .. } | Data::StaticBlock { .. }
    )
}

fn child_refs(data: &Data) -> Vec<&N> {
    let mut out = Vec::new();
    match data {
        Data::Toplevel { body }
        | Data::Block { body }
        | Data::StaticBlock { body }
        | Data::Default { body } => {
            out.extend(body.iter());
        }
        Data::Simple { body }
        | Data::Throw { value: body }
        | Data::Spread { expr: body }
        | Data::Chain { expr: body }
        | Data::Await { expr: body }
        | Data::Unary { expr: body, .. }
        | Data::Dot { expr: body, .. }
        | Data::Finally { body } => {
            out.push(body);
        }
        Data::Return { value } | Data::Yield { expr: value, .. } => {
            if let Some(v) = value {
                out.push(v);
            }
        }
        Data::Labeled { label, body } => {
            out.push(label);
            out.push(body);
        }
        Data::Do { body, cond }
        | Data::While {
            cond: body,
            body: cond,
        } => {
            out.push(body);
            out.push(cond);
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(v) = init {
                out.push(v);
            }
            if let Some(v) = cond {
                out.push(v);
            }
            if let Some(v) = step {
                out.push(v);
            }
            out.push(body);
        }
        Data::ForIn { init, object, body }
        | Data::ForOf {
            init, object, body, ..
        } => {
            out.push(init);
            out.push(object);
            out.push(body);
        }
        Data::With { expr, body } => {
            out.push(expr);
            out.push(body);
        }
        Data::If { cond, body, alt } => {
            out.push(cond);
            out.push(body);
            if let Some(a) = alt {
                out.push(a);
            }
        }
        Data::Switch { expr, body } => {
            out.push(expr);
            out.extend(body.iter());
        }
        Data::Case { expr, body } => {
            out.push(expr);
            out.extend(body.iter());
        }
        Data::Try {
            body,
            catch,
            finally,
        } => {
            out.push(body);
            if let Some(v) = catch {
                out.push(v);
            }
            if let Some(v) = finally {
                out.push(v);
            }
        }
        Data::Catch { arg, body } => {
            if let Some(a) = arg {
                out.push(a);
            }
            out.push(body);
        }
        Data::Defs { defs, .. } => out.extend(defs.iter()),
        Data::VarDef { name, value } => {
            out.push(name);
            if let Some(v) = value {
                out.push(v);
            }
        }
        Data::Func {
            name, args, body, ..
        } => {
            if let Some(n) = name {
                out.push(n);
            }
            out.extend(args.iter());
            out.extend(body.iter());
        }
        Data::Class {
            name,
            extends,
            props,
            ..
        } => {
            if let Some(n) = name {
                out.push(n);
            }
            if let Some(e) = extends {
                out.push(e);
            }
            out.extend(props.iter());
        }
        Data::Break { label } | Data::Continue { label } => {
            if let Some(l) = label {
                out.push(l);
            }
        }
        Data::Array { elements } | Data::Seq { exprs: elements } => {
            out.extend(elements.iter());
        }
        Data::Object { props } => out.extend(props.iter()),
        Data::Prop { key, value, .. } => {
            if let ast::Key::Computed(e) = key {
                out.push(e);
            }
            out.push(value);
        }
        Data::Field { key, value, .. } => {
            if let ast::Key::Computed(e) = key {
                out.push(e);
            }
            if let Some(v) = value {
                out.push(v);
            }
        }
        Data::Destructuring { names, .. } => out.extend(names.iter()),
        Data::Sub { expr, prop, .. } => {
            out.push(expr);
            out.push(prop);
        }
        Data::Call { expr, args, .. } => {
            out.push(expr);
            out.extend(args.iter());
        }
        Data::Binary { left, right, .. }
        | Data::Assign { left, right, .. }
        | Data::DefaultAssign { left, right }
        | Data::PrivateIn {
            key: left,
            value: right,
        } => {
            out.push(left);
            out.push(right);
        }
        Data::Cond { cond, cons, alt } => {
            out.push(cond);
            out.push(cons);
            out.push(alt);
        }
        Data::Template { segments } => {
            for seg in segments {
                if let ast::Seg::Expr(e) = seg {
                    out.push(e);
                }
            }
        }
        Data::TaggedTemplate { tag, template } => {
            out.push(tag);
            out.push(template);
        }
        Data::Export {
            value, definition, ..
        } => {
            if let Some(v) = value {
                out.push(v);
            }
            if let Some(d) = definition {
                out.push(d);
            }
        }
        _ => {}
    }
    out
}

#[inline]
fn mark_squeezed(cx: &mut Cx, n: &N) {
    cx.squeezed.borrow_mut().insert(n.id());
}

fn transform_block(n: &N, cx: &mut Cx) -> N {
    let old = cx.keep_block;
    cx.keep_block = true;
    let out = transform(n, cx);
    cx.keep_block = old;
    out
}

fn transform_bool(n: &N, cx: &mut Cx) -> N {
    let old = cx.in_bool;
    cx.in_bool = true;
    let out = transform(n, cx);
    cx.in_bool = old;
    out
}

fn optimize(n: &N, ptr: usize, cx: &Cx) -> Option<N> {
    if cx.in_asm() {
        return None;
    }
    match &n.data {
        Data::Debugger if cx.opts.drop_debugger => Some(empty(n)),
        Data::Directive { value, .. } if cx.opts.directives && cx.drop_directive(value, ptr) => {
            Some(empty(n))
        }
        // terser `def_optimize(AST_Class)`: empty static blocks are removed.
        Data::Class {
            stmt,
            name,
            extends,
            props,
        } if props
            .iter()
            .any(|p| matches!(&p.data, Data::StaticBlock { body } if body.is_empty())) =>
        {
            let props = props
                .iter()
                .filter(|p| !matches!(&p.data, Data::StaticBlock { body } if body.is_empty()))
                .cloned()
                .collect();
            Some(n.rebuild(Data::Class {
                stmt: *stmt,
                name: name.clone(),
                extends: extends.clone(),
                props,
            }))
        }
        _ => None,
    }
}

fn empty(n: &N) -> N {
    Node::make(n, Data::Empty)
}

/// keep: terser's `descend` / `do_list` edit the node in place (transform.js), and so does
/// `tighten_body(self.body, ..)` in the block optimizers (index.js 703-741).
/// terser `def_transform` stores each field as soon as its transform returns
/// (`self.left = self.left.transform(tw)`; a list once the whole list is done), so while a
/// later field is descended, `parent()` shows the earlier fields transformed: a sibling check
/// such as `in_32_bit_context` reads `p.left` after its optimization. The stack tops that
/// are `n` (same id) become `n` with the fields done so far; `transform` resets them after
/// the descend.
fn expose(cx: &mut Cx, n: &N, changed: bool, data: impl FnOnce() -> Data) {
    if !changed {
        return;
    }
    let partial = n.rebuild(data());
    if let Some(top) = cx.parents.last_mut().filter(|t| t.id() == n.id()) {
        *top = Rc::clone(&partial);
    }
    if let Some(top) = cx.stack.last_mut().filter(|t| t.id() == n.id()) {
        *top = partial;
    }
}

fn finish(orig: &N, data: Data, changed: bool) -> N {
    if !changed {
        Rc::clone(orig)
    } else {
        orig.rebuild(data)
    }
}

/// `finish` with the data made only when something changed: an unchanged node's data (its
/// operator and property strings, its lists) is not built to be thrown away.
#[inline]
fn finish_with(orig: &N, changed: bool, data: impl FnOnce() -> Data) -> N {
    if !changed {
        Rc::clone(orig)
    } else {
        orig.rebuild(data())
    }
}

fn map_list(list: &[N], cx: &mut Cx) -> (Vec<N>, bool) {
    match map_list_opt(list, cx) {
        Some(out) => (out, true),
        None => (list.to_vec(), false),
    }
}

/// `map_list`, `None` when nothing changed: the new list is only made from the first
/// change on.
fn map_list_opt(list: &[N], cx: &mut Cx) -> Option<Vec<N>> {
    let mut changed = false;
    let mut out: Vec<N> = Vec::new();
    for (i, n) in list.iter().enumerate() {
        let m = transform(n, cx);
        if !changed && !Rc::ptr_eq(&m, n) {
            changed = true;
            out.reserve(list.len());
            out.extend(list[..i].iter().cloned());
        }
        if changed {
            out.push(m);
        }
        let key = n.id();
        let injected: Vec<N> = {
            let mut pending = cx.pending_vars.borrow_mut();
            let mut taken = Vec::new();
            pending.retain(|(k, v)| {
                if *k == key {
                    taken.push(Rc::clone(v));
                    false
                } else {
                    true
                }
            });
            taken
        };
        // terser `flatten_fn` splices each `var` in right after the statement,
        // so a later flatten's `var` comes before an earlier one's.
        for var in injected.into_iter().rev() {
            if !changed {
                changed = true;
                out.reserve(list.len() + 1);
                out.extend(list[..=i].iter().cloned());
            }
            out.push(var);
        }
    }
    changed.then_some(out)
}

fn map_opt_bool(n: &Option<N>, cx: &mut Cx) -> (Option<N>, bool) {
    match n {
        None => (None, false),
        Some(n) => {
            let m = transform_bool(n, cx);
            let changed = !Rc::ptr_eq(&m, n);
            (Some(m), changed)
        }
    }
}

fn map_opt(n: &Option<N>, cx: &mut Cx) -> (Option<N>, bool) {
    match n {
        None => (None, false),
        Some(n) => {
            let m = transform(n, cx);
            let changed = !Rc::ptr_eq(&m, n);
            (Some(m), changed)
        }
    }
}

fn map_key(key: &Key, cx: &mut Cx) -> (Key, bool) {
    match key {
        Key::Computed(e) => {
            let m = transform(e, cx);
            let changed = !Rc::ptr_eq(&m, e);
            (Key::Computed(m), changed)
        }
        other => (other.clone(), false),
    }
}

fn map_segs(segs: &[Seg], cx: &mut Cx) -> (Vec<Seg>, bool) {
    let mut changed = false;
    let mut out = Vec::with_capacity(segs.len());
    for seg in segs {
        match seg {
            Seg::Expr(e) => {
                let m = transform(e, cx);
                if !Rc::ptr_eq(&m, e) {
                    changed = true;
                }
                out.push(Seg::Expr(m));
            }
            other => out.push(other.clone()),
        }
    }
    (out, changed)
}

fn same_stmts(a: &[N], b: &[N]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Rc::ptr_eq(x, y))
}

/// Scope and block optimizers that terser runs inside `def_optimize`, after
/// `Compressor.before` has descended twice: `join_vars`, sequences, `if_return`,
/// trailing-return drop, and single-statement block eviction.
fn after_descend(n: N, orig: &N, cx: &mut Cx) -> N {
    match &n.data {
        Data::Toplevel { body } => {
            let next = body::tighten_body(body.clone(), cx);
            if same_stmts(body, &next) {
                n
            } else {
                finish(&n, Data::Toplevel { body: next }, true)
            }
        }
        Data::StaticBlock { body } => {
            let next = body::tighten_body(body.clone(), cx);
            if same_stmts(body, &next) {
                n
            } else {
                finish(&n, Data::StaticBlock { body: next }, true)
            }
        }
        Data::Block { body } => {
            let next = body::tighten_body(body.clone(), cx);
            if !cx.keep_block && next.is_empty() {
                return empty(&n);
            }
            // terser `def_optimize(AST_BlockStatement)`: outside strict mode an `if` branch
            // also gives up its block for a function declaration (`can_be_extracted_from_if_block`).
            let from_if = || {
                cx.lookup("use strict").is_none()
                    && matches!(cx.parent().map(|p| &p.data), Some(Data::If { .. }))
                    && !matches!(
                        next[0].data,
                        Data::Class { .. }
                            | Data::Defs {
                                kind: ast::DefKind::Let | ast::DefKind::Const | ast::DefKind::Using,
                                ..
                            }
                    )
            };
            if !cx.keep_block && next.len() == 1 && (from_if() || can_evict(&next[0])) {
                return Rc::clone(&next[0]);
            }
            if same_stmts(body, &next) {
                n
            } else {
                finish(&n, Data::Block { body: next }, true)
            }
        }
        Data::Func {
            kind,
            name,
            args,
            body,
            async_,
            generator,
        } => {
            // The parent stack holds the node as it was before the descends; the collapse of
            // an IIFE's arguments reads the parameters the descends left (`a = void 0` is
            // `a` by now), as terser's in-place edits give it.
            let top_before = cx
                .parents
                .last()
                .filter(|t| t.id() == n.id() && !Rc::ptr_eq(t, &n))
                .cloned();
            if top_before.is_some() {
                *cx.parents.last_mut().unwrap() = Rc::clone(&n);
            }
            let mut next = body::tighten_body(body.clone(), cx);
            if let Some(top) = top_before {
                *cx.parents.last_mut().unwrap() = top;
            }
            let original = match &orig.data {
                Data::Func { body, .. } => body.as_slice(),
                _ => body.as_slice(),
            };
            next = {
                let _x = ast::prof::excl("x.opt_lambda");
                eval::opt_ast_lambda(original, next, cx)
            };
            if same_stmts(body, &next) {
                n
            } else {
                finish(
                    &n,
                    Data::Func {
                        kind: *kind,
                        name: name.clone(),
                        args: args.clone(),
                        body: next,
                        async_: *async_,
                        generator: *generator,
                    },
                    true,
                )
            }
        }
        Data::Case { expr, body } => {
            let next = body::tighten_body(body.clone(), cx);
            if same_stmts(body, &next) {
                n
            } else {
                finish(
                    &n,
                    Data::Case {
                        expr: Rc::clone(expr),
                        body: next,
                    },
                    true,
                )
            }
        }
        Data::Default { body } => {
            let next = body::tighten_body(body.clone(), cx);
            if same_stmts(body, &next) {
                n
            } else {
                finish(&n, Data::Default { body: next }, true)
            }
        }
        _ => n,
    }
}

pub(crate) fn can_evict(n: &N) -> bool {
    !matches!(
        n.data,
        Data::Class { stmt: true, .. }
            | Data::Func {
                kind: ast::FuncKind::Decl,
                ..
            }
            | Data::Defs {
                kind: ast::DefKind::Let | ast::DefKind::Const | ast::DefKind::Using,
                ..
            }
            | Data::Import { .. }
            | Data::Export { .. }
    )
}

fn map_children(n: &N, cx: &mut Cx) -> N {
    match &n.data {
        Data::Toplevel { body } => match map_list_opt(body, cx) {
            Some(body) => n.rebuild(Data::Toplevel { body }),
            None => Rc::clone(n),
        },
        Data::Simple { body } => {
            let m = transform(body, cx);
            let c = !Rc::ptr_eq(&m, body);
            finish_with(n, c, || Data::Simple { body: m })
        }
        Data::StaticBlock { body } => match map_list_opt(body, cx) {
            Some(body) => n.rebuild(Data::StaticBlock { body }),
            None => Rc::clone(n),
        },
        Data::Block { body } => match map_list_opt(body, cx) {
            Some(body) => n.rebuild(Data::Block { body }),
            None => Rc::clone(n),
        },
        Data::Labeled { label, body } => {
            let label_m = transform(label, cx);
            expose(cx, n, !Rc::ptr_eq(&label_m, label), || Data::Labeled {
                label: Rc::clone(&label_m),
                body: Rc::clone(body),
            });
            let body_m = transform(body, cx);
            let c = !Rc::ptr_eq(&label_m, label) || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::Labeled {
                label: label_m,
                body: body_m,
            })
        }
        Data::Do { body, cond } => {
            let body_m = transform(body, cx);
            expose(cx, n, !Rc::ptr_eq(&body_m, body), || Data::Do {
                body: Rc::clone(&body_m),
                cond: Rc::clone(cond),
            });
            let cond_m = transform_bool(cond, cx);
            let c = !Rc::ptr_eq(&body_m, body) || !Rc::ptr_eq(&cond_m, cond);
            finish_with(n, c, || Data::Do {
                body: body_m,
                cond: cond_m,
            })
        }
        Data::While { cond, body } => {
            let cond_m = transform_bool(cond, cx);
            expose(cx, n, !Rc::ptr_eq(&cond_m, cond), || Data::While {
                cond: Rc::clone(&cond_m),
                body: Rc::clone(body),
            });
            let body_m = transform(body, cx);
            let c = !Rc::ptr_eq(&cond_m, cond) || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::While {
                cond: cond_m,
                body: body_m,
            })
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            let prev = cx.in_for_init;
            cx.in_for_init = true;
            let (init, c1) = map_opt(init, cx);
            cx.in_for_init = prev;
            expose(cx, n, c1, || Data::For {
                init: init.clone(),
                cond: cond.clone(),
                step: step.clone(),
                body: Rc::clone(body),
            });
            let pushed = push_loop_bindings(init.as_ref(), cx);
            let (cond, c2) = map_opt_bool(cond, cx);
            expose(cx, n, c1 || c2, || Data::For {
                init: init.clone(),
                cond: cond.clone(),
                step: step.clone(),
                body: Rc::clone(body),
            });
            let (step, c3) = map_opt(step, cx);
            expose(cx, n, c1 || c2 || c3, || Data::For {
                init: init.clone(),
                cond: cond.clone(),
                step: step.clone(),
                body: Rc::clone(body),
            });
            let body_m = transform(body, cx);
            if pushed {
                pop_loop_bindings(cx);
            }
            let c = c1 || c2 || c3 || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::For {
                init,
                cond,
                step,
                body: body_m,
            })
        }
        Data::ForIn { init, object, body } => {
            let prev = cx.in_for_init;
            cx.in_for_init = true;
            cx.in_lhs = true;
            let init_m = transform(init, cx);
            cx.in_lhs = false;
            cx.in_for_init = prev;
            let c1 = !Rc::ptr_eq(&init_m, init);
            expose(cx, n, c1, || Data::ForIn {
                init: Rc::clone(&init_m),
                object: Rc::clone(object),
                body: Rc::clone(body),
            });
            let object_m = transform(object, cx);
            let c2 = c1 || !Rc::ptr_eq(&object_m, object);
            expose(cx, n, c2, || Data::ForIn {
                init: Rc::clone(&init_m),
                object: Rc::clone(&object_m),
                body: Rc::clone(body),
            });
            let pushed = push_loop_bindings(Some(&init_m), cx);
            let body_m = transform(body, cx);
            if pushed {
                pop_loop_bindings(cx);
            }
            let c = !Rc::ptr_eq(&init_m, init)
                || !Rc::ptr_eq(&object_m, object)
                || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::ForIn {
                init: init_m,
                object: object_m,
                body: body_m,
            })
        }
        Data::ForOf {
            init,
            object,
            body,
            await_,
        } => {
            let prev = cx.in_for_init;
            cx.in_for_init = true;
            cx.in_lhs = true;
            let init_m = transform(init, cx);
            cx.in_lhs = false;
            cx.in_for_init = prev;
            let c1 = !Rc::ptr_eq(&init_m, init);
            expose(cx, n, c1, || Data::ForOf {
                init: Rc::clone(&init_m),
                object: Rc::clone(object),
                body: Rc::clone(body),
                await_: *await_,
            });
            let object_m = transform(object, cx);
            let c2 = c1 || !Rc::ptr_eq(&object_m, object);
            expose(cx, n, c2, || Data::ForOf {
                init: Rc::clone(&init_m),
                object: Rc::clone(&object_m),
                body: Rc::clone(body),
                await_: *await_,
            });
            let pushed = push_loop_bindings(Some(&init_m), cx);
            let body_m = transform(body, cx);
            if pushed {
                pop_loop_bindings(cx);
            }
            let c = !Rc::ptr_eq(&init_m, init)
                || !Rc::ptr_eq(&object_m, object)
                || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::ForOf {
                init: init_m,
                object: object_m,
                body: body_m,
                await_: *await_,
            })
        }
        Data::With { expr, body } => {
            let expr_m = transform(expr, cx);
            expose(cx, n, !Rc::ptr_eq(&expr_m, expr), || Data::With {
                expr: Rc::clone(&expr_m),
                body: Rc::clone(body),
            });
            let prev = cx.in_with;
            cx.in_with = true;
            let body_m = transform(body, cx);
            cx.in_with = prev;
            let c = !Rc::ptr_eq(&expr_m, expr) || !Rc::ptr_eq(&body_m, body);
            finish_with(n, c, || Data::With {
                expr: expr_m,
                body: body_m,
            })
        }
        Data::If { cond, body, alt } => {
            let cond_m = transform_bool(cond, cx);
            let c1 = !Rc::ptr_eq(&cond_m, cond);
            expose(cx, n, c1, || Data::If {
                cond: Rc::clone(&cond_m),
                body: Rc::clone(body),
                alt: alt.clone(),
            });
            let body_m = transform(body, cx);
            expose(cx, n, c1 || !Rc::ptr_eq(&body_m, body), || Data::If {
                cond: Rc::clone(&cond_m),
                body: Rc::clone(&body_m),
                alt: alt.clone(),
            });
            let (alt, c3) = map_opt(alt, cx);
            let c = !Rc::ptr_eq(&cond_m, cond) || !Rc::ptr_eq(&body_m, body) || c3;
            finish_with(n, c, || Data::If {
                cond: cond_m,
                body: body_m,
                alt,
            })
        }
        Data::Switch { expr, body } => {
            let expr_m = transform(expr, cx);
            let c1 = !Rc::ptr_eq(&expr_m, expr);
            expose(cx, n, c1, || Data::Switch {
                expr: Rc::clone(&expr_m),
                body: body.clone(),
            });
            let (body, c2) = map_list(body, cx);
            finish_with(n, c1 || c2, || Data::Switch { expr: expr_m, body })
        }
        Data::Case { expr, body } => {
            let expr_m = transform(expr, cx);
            let c1 = !Rc::ptr_eq(&expr_m, expr);
            expose(cx, n, c1, || Data::Case {
                expr: Rc::clone(&expr_m),
                body: body.clone(),
            });
            let (body, c2) = map_list(body, cx);
            finish_with(n, c1 || c2, || Data::Case { expr: expr_m, body })
        }
        Data::Default { body } => match map_list_opt(body, cx) {
            Some(body) => n.rebuild(Data::Default { body }),
            None => Rc::clone(n),
        },
        Data::Try {
            body,
            catch,
            finally,
        } => {
            let body_m = transform_block(body, cx);
            let c1 = !Rc::ptr_eq(&body_m, body);
            expose(cx, n, c1, || Data::Try {
                body: Rc::clone(&body_m),
                catch: catch.clone(),
                finally: finally.clone(),
            });
            let (catch, c2) = map_opt(catch, cx);
            expose(cx, n, c1 || c2, || Data::Try {
                body: Rc::clone(&body_m),
                catch: catch.clone(),
                finally: finally.clone(),
            });
            let (finally, c3) = map_opt(finally, cx);
            let c = !Rc::ptr_eq(&body_m, body) || c2 || c3;
            finish_with(n, c, || Data::Try {
                body: body_m,
                catch,
                finally,
            })
        }
        Data::Catch { arg, body } => {
            let (arg, c1) = map_opt(arg, cx);
            expose(cx, n, c1, || Data::Catch {
                arg: arg.clone(),
                body: Rc::clone(body),
            });
            let body_m = transform_block(body, cx);
            let c2 = !Rc::ptr_eq(&body_m, body);
            finish_with(n, c1 || c2, || Data::Catch { arg, body: body_m })
        }
        Data::Finally { body } => {
            let m = transform_block(body, cx);
            let c = !Rc::ptr_eq(&m, body);
            finish_with(n, c, || Data::Finally { body: m })
        }
        Data::Defs { kind, defs, await_ } => {
            let (defs, c) = map_list(defs, cx);
            if cx.opts.reduce_vars
                && *kind == ast::DefKind::Const
                && !cx.in_for_init
                && cx.syms.is_none()
            {
                bind_short_consts(&defs, cx);
            }
            finish_with(n, c, || Data::Defs {
                kind: *kind,
                defs,
                await_: *await_,
            })
        }
        Data::VarDef { name, value } => {
            let name_m = transform(name, cx);
            let c1 = !Rc::ptr_eq(&name_m, name);
            expose(cx, n, c1, || Data::VarDef {
                name: Rc::clone(&name_m),
                value: value.clone(),
            });
            let (value, c2) = map_opt(value, cx);
            finish_with(n, c1 || c2, || Data::VarDef {
                name: name_m,
                value,
            })
        }
        Data::Func {
            kind,
            name,
            args,
            body,
            async_,
            generator,
        } => {
            let (name, c1) = map_opt(name, cx);
            let func = |name: &Option<N>, args: &[N]| Data::Func {
                kind: *kind,
                name: name.clone(),
                args: args.to_vec(),
                body: body.clone(),
                async_: *async_,
                generator: *generator,
            };
            expose(cx, n, c1, || func(&name, args));
            let (args, c2) = map_list(args, cx);
            expose(cx, n, c1 || c2, || func(&name, &args));
            let (body, c3) = map_list(body, cx);
            // `arguments[i]` past the parameters added `argument_<i>` (`OPT_ARGUMENTS`).
            let added = unary::take_added_params(n);
            let c4 = !added.is_empty();
            let mut args = args;
            args.extend(added);
            finish_with(n, c1 || c2 || c3 || c4, || Data::Func {
                kind: *kind,
                name,
                args,
                body,
                async_: *async_,
                generator: *generator,
            })
        }
        Data::Class {
            stmt,
            name,
            extends,
            props,
        } => {
            let (name, c1) = map_opt(name, cx);
            expose(cx, n, c1, || Data::Class {
                stmt: *stmt,
                name: name.clone(),
                extends: extends.clone(),
                props: props.clone(),
            });
            let (extends, c2) = map_opt(extends, cx);
            expose(cx, n, c1 || c2, || Data::Class {
                stmt: *stmt,
                name: name.clone(),
                extends: extends.clone(),
                props: props.clone(),
            });
            let (props, c3) = map_list(props, cx);
            finish_with(n, c1 || c2 || c3, || Data::Class {
                stmt: *stmt,
                name,
                extends,
                props,
            })
        }
        Data::Return { value } => {
            let (value, c) = map_opt(value, cx);
            finish_with(n, c, || Data::Return { value })
        }
        Data::Throw { value } => {
            let m = transform(value, cx);
            let c = !Rc::ptr_eq(&m, value);
            finish_with(n, c, || Data::Throw { value: m })
        }
        Data::Break { label } | Data::Continue { label } => {
            let (label_m, c) = map_opt(label, cx);
            let data = match &n.data {
                Data::Continue { .. } => Data::Continue { label: label_m },
                _ => Data::Break { label: label_m },
            };
            finish_with(n, c, || data)
        }
        Data::Import {
            imported_name,
            imported_names,
            module_name,
            attributes,
        } => {
            let (imported_name, c1) = map_opt(imported_name, cx);
            let (imported_names, c2) = match imported_names {
                Some(list) => {
                    let (list, c) = map_list(list, cx);
                    (Some(list), c)
                }
                None => (None, false),
            };
            let module_m = transform(module_name, cx);
            let (attributes, c4) = map_opt(attributes, cx);
            let c = c1 || c2 || !Rc::ptr_eq(&module_m, module_name) || c4;
            finish_with(n, c, || Data::Import {
                imported_name,
                imported_names,
                module_name: module_m,
                attributes,
            })
        }
        Data::Export {
            is_default,
            names,
            value,
            definition,
            module_name,
            attributes,
        } => {
            let (names, c1) = match names {
                Some(list) => {
                    let (list, c) = map_list(list, cx);
                    (Some(list), c)
                }
                None => (None, false),
            };
            let (value, c2) = map_opt(value, cx);
            let (definition, c3) = map_opt(definition, cx);
            let (module_name, c4) = map_opt(module_name, cx);
            let (attributes, c5) = map_opt(attributes, cx);
            finish(
                n,
                Data::Export {
                    is_default: *is_default,
                    names,
                    value,
                    definition,
                    module_name,
                    attributes,
                },
                c1 || c2 || c3 || c4 || c5,
            )
        }
        Data::NameMap { foreign, name } => {
            let foreign_m = transform(foreign, cx);
            expose(cx, n, !Rc::ptr_eq(&foreign_m, foreign), || Data::NameMap {
                foreign: Rc::clone(&foreign_m),
                name: Rc::clone(name),
            });
            let name_m = transform(name, cx);
            let c = !Rc::ptr_eq(&foreign_m, foreign) || !Rc::ptr_eq(&name_m, name);
            finish_with(n, c, || Data::NameMap {
                foreign: foreign_m,
                name: name_m,
            })
        }
        Data::Array { elements } => match map_list_opt(elements, cx) {
            Some(elements) => n.rebuild(Data::Array { elements }),
            None => Rc::clone(n),
        },
        Data::Object { props } => match map_list_opt(props, cx) {
            Some(props) => n.rebuild(Data::Object { props }),
            None => Rc::clone(n),
        },
        Data::Prop {
            method,
            key,
            value,
            static_,
            private,
            generator,
            async_,
        } => {
            let (key, c1) = map_key(key, cx);
            expose(cx, n, c1, || Data::Prop {
                method: *method,
                key: key.clone(),
                value: Rc::clone(value),
                static_: *static_,
                private: *private,
                generator: *generator,
                async_: *async_,
            });
            let value_m = transform(value, cx);
            let c2 = !Rc::ptr_eq(&value_m, value);
            finish(
                n,
                Data::Prop {
                    method: *method,
                    key,
                    value: value_m,
                    static_: *static_,
                    private: *private,
                    generator: *generator,
                    async_: *async_,
                },
                c1 || c2,
            )
        }
        Data::Field {
            key,
            value,
            static_,
            private,
        } => {
            let (key, c1) = map_key(key, cx);
            expose(cx, n, c1, || Data::Field {
                key: key.clone(),
                value: value.clone(),
                static_: *static_,
                private: *private,
            });
            let (value, c2) = map_opt(value, cx);
            finish_with(n, c1 || c2, || Data::Field {
                key,
                value,
                static_: *static_,
                private: *private,
            })
        }
        Data::Spread { expr } => {
            let m = transform(expr, cx);
            let c = !Rc::ptr_eq(&m, expr);
            finish_with(n, c, || Data::Spread { expr: m })
        }
        Data::Destructuring { array, names } => match map_list_opt(names, cx) {
            Some(names) => n.rebuild(Data::Destructuring {
                array: *array,
                names,
            }),
            None => Rc::clone(n),
        },
        Data::Seq { exprs } => match map_list_opt(exprs, cx) {
            Some(exprs) => n.rebuild(Data::Seq { exprs }),
            None => Rc::clone(n),
        },
        Data::Dot {
            expr,
            prop,
            optional,
            quote,
            private,
        } => {
            let m = transform(expr, cx);
            let c = !Rc::ptr_eq(&m, expr);
            finish_with(n, c, || Data::Dot {
                expr: m,
                prop: prop.clone(),
                optional: *optional,
                quote: *quote,
                private: *private,
            })
        }
        Data::Sub {
            expr,
            prop,
            optional,
        } => {
            let expr_m = transform(expr, cx);
            expose(cx, n, !Rc::ptr_eq(&expr_m, expr), || Data::Sub {
                expr: Rc::clone(&expr_m),
                prop: Rc::clone(prop),
                optional: *optional,
            });
            let prop_m = transform(prop, cx);
            let c = !Rc::ptr_eq(&expr_m, expr) || !Rc::ptr_eq(&prop_m, prop);
            finish_with(n, c, || Data::Sub {
                expr: expr_m,
                prop: prop_m,
                optional: *optional,
            })
        }
        Data::Chain { expr } => {
            let m = transform(expr, cx);
            let c = !Rc::ptr_eq(&m, expr);
            finish_with(n, c, || Data::Chain { expr: m })
        }
        Data::Call {
            expr,
            args,
            optional,
            is_new,
        } => {
            let expr_m = transform(expr, cx);
            let mut c1 = !Rc::ptr_eq(&expr_m, expr);
            let edited = cx.iife_args.borrow_mut().remove(&n.id());
            let args = match &edited {
                Some(edited) => {
                    c1 = true;
                    edited.as_slice()
                }
                None => args.as_slice(),
            };
            expose(cx, n, c1, || Data::Call {
                expr: Rc::clone(&expr_m),
                args: args.to_vec(),
                optional: *optional,
                is_new: *is_new,
            });
            let (args, c2) = map_list(args, cx);
            finish_with(n, c1 || c2, || Data::Call {
                expr: expr_m,
                args,
                optional: *optional,
                is_new: *is_new,
            })
        }
        Data::Unary { op, expr, prefix } => {
            // `++`/`--` mark the operand. `delete` does not: only the direct
            // child is an lhs, and `rewrite_global` reads that off the parent stack.
            let write = matches!(op.as_str(), "++" | "--");
            let prev_lhs = cx.in_lhs;
            if write {
                cx.in_lhs = true;
            }
            let m = if op == "!" {
                transform_bool(expr, cx)
            } else {
                transform(expr, cx)
            };
            cx.in_lhs = prev_lhs;
            let c = !Rc::ptr_eq(&m, expr);
            finish_with(n, c, || Data::Unary {
                op: op.clone(),
                expr: m,
                prefix: *prefix,
            })
        }
        Data::Binary { op, left, right } => {
            let old_bool = cx.in_bool;
            let old_eq = cx.eq_cmp;
            if op == "&&" || op == "||" {
                // Boolean context reaches into && and || only when they are already in one.
            } else if op == "==" || op == "!=" {
                cx.in_bool = false;
                cx.eq_cmp = true;
            } else {
                cx.in_bool = false;
                cx.eq_cmp = false;
            }
            let left_m = transform(left, cx);
            expose(cx, n, !Rc::ptr_eq(&left_m, left), || Data::Binary {
                op: op.clone(),
                left: Rc::clone(&left_m),
                right: Rc::clone(right),
            });
            let right_m = transform(right, cx);
            cx.in_bool = old_bool;
            cx.eq_cmp = old_eq;
            let c = !Rc::ptr_eq(&left_m, left) || !Rc::ptr_eq(&right_m, right);
            finish_with(n, c, || Data::Binary {
                op: op.clone(),
                left: left_m,
                right: right_m,
            })
        }
        Data::Assign {
            op,
            left,
            right,
            logical,
        } => {
            cx.in_lhs = true;
            let left_m = transform(left, cx);
            cx.in_lhs = false;
            expose(cx, n, !Rc::ptr_eq(&left_m, left), || Data::Assign {
                op: op.clone(),
                left: Rc::clone(&left_m),
                right: Rc::clone(right),
                logical: *logical,
            });
            let right_m = transform(right, cx);
            let c = !Rc::ptr_eq(&left_m, left) || !Rc::ptr_eq(&right_m, right);
            finish_with(n, c, || Data::Assign {
                op: op.clone(),
                left: left_m,
                right: right_m,
                logical: *logical,
            })
        }
        Data::DefaultAssign { left, right } => {
            let left_m = transform(left, cx);
            expose(cx, n, !Rc::ptr_eq(&left_m, left), || Data::DefaultAssign {
                left: Rc::clone(&left_m),
                right: Rc::clone(right),
            });
            let right_m = transform(right, cx);
            let c = !Rc::ptr_eq(&left_m, left) || !Rc::ptr_eq(&right_m, right);
            finish_with(n, c, || Data::DefaultAssign {
                left: left_m,
                right: right_m,
            })
        }
        Data::Cond { cond, cons, alt } => {
            let cond_m = transform_bool(cond, cx);
            let c1 = !Rc::ptr_eq(&cond_m, cond);
            expose(cx, n, c1, || Data::Cond {
                cond: Rc::clone(&cond_m),
                cons: Rc::clone(cons),
                alt: Rc::clone(alt),
            });
            let cons_m = transform(cons, cx);
            expose(cx, n, c1 || !Rc::ptr_eq(&cons_m, cons), || Data::Cond {
                cond: Rc::clone(&cond_m),
                cons: Rc::clone(&cons_m),
                alt: Rc::clone(alt),
            });
            let alt_m = transform(alt, cx);
            let c = !Rc::ptr_eq(&cond_m, cond)
                || !Rc::ptr_eq(&cons_m, cons)
                || !Rc::ptr_eq(&alt_m, alt);
            finish_with(n, c, || Data::Cond {
                cond: cond_m,
                cons: cons_m,
                alt: alt_m,
            })
        }
        Data::Await { expr } => {
            let m = transform(expr, cx);
            let c = !Rc::ptr_eq(&m, expr);
            finish_with(n, c, || Data::Await { expr: m })
        }
        Data::Yield { expr, star } => {
            let (expr, c) = map_opt(expr, cx);
            finish_with(n, c, || Data::Yield { expr, star: *star })
        }
        Data::Template { segments } => {
            let (segments, c) = map_segs(segments, cx);
            finish_with(n, c, || Data::Template { segments })
        }
        Data::TaggedTemplate { tag, template } => {
            let tag_m = transform(tag, cx);
            expose(cx, n, !Rc::ptr_eq(&tag_m, tag), || Data::TaggedTemplate {
                tag: Rc::clone(&tag_m),
                template: Rc::clone(template),
            });
            let template_m = transform(template, cx);
            let c = !Rc::ptr_eq(&tag_m, tag) || !Rc::ptr_eq(&template_m, template);
            finish_with(n, c, || Data::TaggedTemplate {
                tag: tag_m,
                template: template_m,
            })
        }
        Data::PrivateIn { key, value } => {
            let key_m = transform(key, cx);
            expose(cx, n, !Rc::ptr_eq(&key_m, key), || Data::PrivateIn {
                key: Rc::clone(&key_m),
                value: Rc::clone(value),
            });
            let value_m = transform(value, cx);
            let c = !Rc::ptr_eq(&key_m, key) || !Rc::ptr_eq(&value_m, value);
            finish_with(n, c, || Data::PrivateIn {
                key: key_m,
                value: value_m,
            })
        }
        Data::Directive { .. }
        | Data::Empty
        | Data::Debugger
        | Data::Symbol { .. }
        | Data::This
        | Data::Super
        | Data::NewTarget
        | Data::Null
        | Data::True
        | Data::False
        | Data::Infinity
        | Data::Number { .. }
        | Data::BigInt { .. }
        | Data::String { .. }
        | Data::RegExp { .. }
        | Data::Hole
        | Data::ImportMeta => Rc::clone(n),
    }
}
