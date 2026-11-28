//! terser `lib/compress/native-objects.js` (the pure-native tables) and the native
//! calls `evaluate.js` makes under `unsafe` (`val[key].apply(val, args)`,
//! `obj[key]`), on the port's values (`eval::Lit`).
//!
//! A native that is not implemented here, or that would throw, gives `None`: terser's
//! `try { .. } catch {}` returns the node unevaluated in the second case, and the
//! first is a node the port leaves alone where terser would fold it.

use std::rc::Rc;

use ast::{Data, N, SymKind};

use crate::eval::Lit;
use crate::Cx;

/// terser `feature_variables(compressor)`: `sloppy` is `unsafe`, `es` is `builtins_ecma`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Features {
    pub sloppy: bool,
    pub es: f64,
}

/// terser `pure_access_globals`.
pub(crate) fn pure_access_global(name: &str, f: Features) -> bool {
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
    ) || (name == "globalThis" && f.es >= 2020.0)
}

/// terser `pure_prop_access_globals`.
pub(crate) fn pure_prop_access_global(name: &str) -> bool {
    matches!(name, "Number" | "String" | "Array" | "Object" | "Function" | "Promise")
}

/// terser `is_pure_native_fn`.
pub(crate) fn is_pure_native_fn(name: &str, f: Features) -> bool {
    let (s, es) = (f.sloppy, f.es);
    match name {
        "AggregateError" => s && es >= 2021.0,
        "Array" | "ArrayBuffer" | "Boolean" | "Date" | "Error" | "escape" | "EvalError" | "Float32Array" | "Float64Array" | "Int16Array"
        | "Int32Array" | "Int8Array" | "isFinite" | "isNaN" | "Number" | "parseFloat" | "parseInt" | "RangeError" | "ReferenceError"
        | "String" | "SyntaxError" | "TypeError" | "Uint16Array" | "Uint32Array" | "Uint8Array" | "Uint8ClampedArray" | "URIError" => true,
        "BigInt" | "BigInt64Array" | "BigUint64Array" => es >= 2020.0,
        "decodeURI" | "decodeURIComponent" | "encodeURI" | "encodeURIComponent" | "RegExp" | "unescape" => s,
        "FinalizationRegistry" => es >= 2021.0,
        "Float16Array" | "Iterator" => es >= 2026.0,
        "Map" | "Promise" | "Proxy" | "Set" | "Symbol" => es >= 2015.0,
        "WeakMap" | "WeakSet" => s && es >= 2015.0,
        "WeakRef" => s && es >= 2021.0,
        _ => false,
    }
}

/// terser `is_pure_native_method`.
pub(crate) fn is_pure_native_method(global: &str, fname: &str, f: Features) -> bool {
    let (s, es) = (f.sloppy, f.es);
    let object_method = matches!(fname, "constructor" | "toString" | "valueOf");
    match global {
        "Array" => {
            object_method
                || match fname {
                    "at" => es >= 2022.0,
                    "flat" => es >= 2019.0,
                    "includes" => es >= 2016.0,
                    "indexOf" | "join" | "lastIndexOf" | "slice" => true,
                    _ => false,
                }
        }
        "Boolean" | "Function" | "Object" => object_method,
        "Number" => object_method || matches!(fname, "toExponential" | "toFixed" | "toPrecision"),
        "RegExp" => object_method || fname == "test",
        "String" => {
            object_method
                || match fname {
                    "at" => es >= 2022.0,
                    "charAt" | "charCodeAt" | "concat" | "indexOf" | "italics" | "lastIndexOf" | "match" | "replace" | "search" | "slice"
                    | "split" | "substr" | "substring" | "toLocaleLowerCase" | "toLocaleUpperCase" | "toLowerCase" | "toUpperCase"
                    | "trim" => true,
                    "codePointAt" | "includes" | "normalize" | "startsWith" | "repeat" => es >= 2015.0,
                    "endsWith" => es >= 2025.0,
                    "localeCompare" | "matchAll" => es >= 2020.0,
                    "padStart" | "padEnd" => es >= 2017.0,
                    "replaceAll" => es >= 2021.0,
                    "trimEnd" | "trimStart" | "trimLeft" | "trimRight" => es >= 2019.0,
                    _ => false,
                }
        }
        _ => {
            let _ = s;
            false
        }
    }
}

/// terser `is_pure_native_static_fn`.
pub(crate) fn is_pure_native_static_fn(global: &str, fname: &str, f: Features) -> bool {
    let (s, es) = (f.sloppy, f.es);
    let e15 = es >= 2015.0;
    match global {
        "Array" => fname == "isArray" || (fname == "of" && e15),
        "ArrayBuffer" => fname == "isView",
        "BigInt" => es >= 2020.0 && s && matches!(fname, "asIntN" | "asUintN"),
        "BigInt64Array" | "BigUint64Array" => s && es >= 2020.0 && fname == "of",
        "Date" => matches!(fname, "now" | "parse" | "UTC"),
        "Error" => fname == "isError" && es >= 2026.0,
        "Float16Array" => s && es >= 2026.0 && fname == "of",
        "Float32Array" | "Float64Array" | "Int16Array" | "Int32Array" | "Int8Array" => s && fname == "of",
        "Math" => match fname {
            "abs" | "acos" | "asin" | "atan" | "atan2" | "ceil" | "cos" | "exp" | "floor" | "log" | "max" | "min" | "pow" | "round" | "sin"
            | "sqrt" | "tan" => true,
            "acosh" | "asinh" | "atanh" | "cbrt" | "clz32" | "cosh" | "expm1" | "fround" | "hypot" | "imul" | "log10" | "log1p" | "log2"
            | "sign" | "sinh" | "tanh" | "trunc" => e15,
            "f16round" => es >= 2026.0,
            _ => false,
        },
        "Number" => e15 && matches!(fname, "isFinite" | "isInteger" | "isSafeInteger" | "isNaN" | "parseFloat" | "parseInt"),
        "Object" => match fname {
            "create" | "getOwnPropertyDescriptor" | "getOwnPropertyNames" | "getPrototypeOf" => s,
            "getOwnPropertyDescriptors" => es >= 2017.0 && s,
            "getOwnPropertySymbols" | "keys" => e15 && s,
            "hasOwn" => es >= 2022.0 && s,
            "is" => e15,
            "isExtensible" | "isFrozen" | "isSealed" => true,
            _ => false,
        },
        "Promise" => e15 && fname == "withResolvers" && es >= 2024.0,
        "Proxy" => e15 && s && fname == "revocable",
        "Reflect" => e15 && s && matches!(fname, "has" | "isExtensible" | "ownKeys"),
        "RegExp" => fname == "escape" && es >= 2026.0 && s,
        "String" => fname == "fromCharCode" || (fname == "fromCodePoint" && s && es >= 2025.0),
        "Uint16Array" | "Uint32Array" | "Uint8Array" | "Uint8ClampedArray" => fname == "of",
        _ => false,
    }
}

/// terser `is_pure_native_static_property`.
pub(crate) fn is_pure_native_static_property(global: &str, name: &str, f: Features) -> bool {
    let e15 = f.es >= 2015.0;
    match global {
        "Math" => matches!(name, "E" | "LN10" | "LN2" | "LOG2E" | "LOG10E" | "PI" | "SQRT1_2" | "SQRT2"),
        "Number" => match name {
            "EPSILON" | "MAX_SAFE_VALUE" | "MIN_SAFE_VALUE" => e15,
            "MAX_VALUE" | "MIN_VALUE" | "NaN" | "NEGATIVE_INFINITY" | "POSITIVE_INFINITY" => true,
            _ => false,
        },
        "RegExp" => matches!(
            name,
            "$_" | "$0" | "$1" | "$2" | "$3" | "$4" | "$5" | "$6" | "$7" | "$8" | "$9" | "input" | "lastMatch" | "lastParen" | "leftContext" | "rightContext"
        ),
        _ => false,
    }
}

/// `global_objs[name][key]` for a static property terser lists: `Math` and `Number`.
/// `RegExp` is not in `global_objs`: terser throws reading it, the port leaves it.
pub(crate) fn static_property(global: &str, name: &str) -> Option<Lit> {
    use std::f64::consts;
    Some(Lit::Num(match (global, name) {
        ("Math", "E") => consts::E,
        ("Math", "LN10") => consts::LN_10,
        ("Math", "LN2") => consts::LN_2,
        ("Math", "LOG2E") => consts::LOG2_E,
        ("Math", "LOG10E") => consts::LOG10_E,
        ("Math", "PI") => consts::PI,
        ("Math", "SQRT1_2") => consts::FRAC_1_SQRT_2,
        ("Math", "SQRT2") => consts::SQRT_2,
        ("Number", "EPSILON") => f64::EPSILON,
        ("Number", "MAX_VALUE") => f64::MAX,
        ("Number", "MIN_VALUE") => 5e-324,
        ("Number", "NaN") => f64::NAN,
        ("Number", "NEGATIVE_INFINITY") => f64::NEG_INFINITY,
        ("Number", "POSITIVE_INFINITY") => f64::INFINITY,
        // `MAX_SAFE_VALUE` / `MIN_SAFE_VALUE` are not `Number` properties.
        ("Number", "MAX_SAFE_VALUE" | "MIN_SAFE_VALUE") => return Some(Lit::Undef),
        _ => return None,
    }))
}

/// terser `native-objects.js` `is_pure_builtin_call`.
pub(crate) fn is_pure_builtin_call(cx: &Cx, call: &N, f: Features) -> bool {
    let Data::Call { expr, args, is_new, .. } = &call.data else {
        return false;
    };
    let undeclared = |n: &N| match &n.data {
        Data::Symbol { name, kind: SymKind::Ref, .. } => !cx.declared_ref(n, name),
        _ => false,
    };
    let sym = |n: &N| match &n.data {
        Data::Symbol { name, .. } => name.clone(),
        _ => String::new(),
    };
    let builtin: String;
    let mut method = String::new();
    if undeclared(expr) {
        builtin = sym(expr);
    } else if let Data::Dot { expr: inner, prop, .. } = &expr.data {
        method = prop.clone();
        if undeclared(inner) {
            if sym(inner) == "globalThis" && f.es >= 2020.0 {
                builtin = std::mem::take(&mut method);
            } else {
                builtin = sym(inner);
            }
        } else if let Data::Dot { expr: inner2, prop: prop2, .. } = &inner.data {
            if undeclared(inner2) && sym(inner2) == "globalThis" && f.es >= 2020.0 {
                builtin = prop2.clone();
            } else {
                return false;
            }
        } else {
            return false;
        }
    } else {
        return false;
    }
    if method.is_empty() {
        if is_pure_native_fn(&builtin, f) {
            let should_be_new = builtin.starts_with(|c: char| c.is_ascii_uppercase());
            if *is_new != should_be_new {
                return false;
            }
            return builtin_pure_with_these_args(&builtin, args, cx);
        }
        return false;
    }
    is_pure_native_static_fn(&builtin, &method, f)
}

/// terser `is_builtin_pure_with_these_args`.
fn builtin_pure_with_these_args(builtin: &str, args: &[N], cx: &Cx) -> bool {
    let Some(first) = args.first() else {
        return true;
    };
    let fixed;
    let arg1: &N = if matches!(first.data, Data::Symbol { kind: SymKind::Ref, .. }) {
        match crate::eval::fixed_value(first, cx) {
            Some(v) => {
                fixed = v;
                &fixed
            }
            None => return false,
        }
    } else {
        first
    };
    let in_range = |n: &N| matches!(n.data, Data::Number { value, .. } if (0.0..=4294967295.0).contains(&value));
    if builtin == "Array" && !(args.len() > 1 || in_range(arg1)) {
        return false;
    }
    if matches!(
        builtin,
        "ArrayBuffer" | "Float32Array" | "Float64Array" | "Int16Array" | "Int32Array" | "Int8Array" | "Uint16Array" | "Uint32Array" | "Uint8Array" | "Uint8ClampedArray"
    ) && !(matches!(arg1.data, Data::Array { .. }) || in_range(arg1))
    {
        return false;
    }
    if matches!(builtin, "Map" | "Set" | "WeakMap" | "WeakSet") && !matches!(arg1.data, Data::Array { .. }) {
        return false;
    }
    true
}

// ----- JavaScript conversions -----

/// JavaScript white space and line terminators (`String.prototype.trim`, `\s`).
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// JavaScript `ToString` of a value. `None` for a symbol-like value the port has not.
pub(crate) fn to_string(v: &Lit) -> String {
    match v {
        Lit::Num(n) => crate::eval::js_num_tostring(*n),
        Lit::Str(s) => s.clone(),
        Lit::Bool(true) => "true".into(),
        Lit::Bool(false) => "false".into(),
        Lit::Null => "null".into(),
        Lit::Undef => "undefined".into(),
        Lit::BigInt(n) => n.to_string(),
        Lit::RegExp(source, flags) => format!("/{source}/{flags}"),
        Lit::Array(items) => join(items, ","),
        Lit::Object(_) => "[object Object]".into(),
        Lit::Func(node) => codegen::print_fragment(node),
    }
}

/// `Array.prototype.join`.
fn join(items: &[Lit], sep: &str) -> String {
    let mut out = String::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        if !matches!(item, Lit::Null | Lit::Undef) {
            out.push_str(&to_string(item));
        }
    }
    out
}

/// JavaScript `ToNumber` of a string (`StringToNumber`).
pub(crate) fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_space);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            return radix_value(digits, radix).unwrap_or(f64::NAN);
        }
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if decimal_prefix_len(body) != body.len() || body.is_empty() {
        return f64::NAN;
    }
    body.parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// The value of `digits` in `radix` (all digits, at least one).
fn radix_value(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let mut v: f64 = 0.0;
    let mut exact: u128 = 0;
    let mut overflow = false;
    for c in digits.chars() {
        let d = c.to_digit(radix)?;
        if !overflow {
            match exact.checked_mul(radix as u128).and_then(|x| x.checked_add(d as u128)) {
                Some(x) => exact = x,
                None => overflow = true,
            }
        }
        v = v * radix as f64 + d as f64;
    }
    Some(if overflow { v } else { exact as f64 })
}

/// The length of the longest `StrUnsignedDecimalLiteral` prefix (no `Infinity`).
fn decimal_prefix_len(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        frac_digits = j - i - 1;
        if int_digits > 0 || frac_digits > 0 {
            i = j;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return 0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    i
}

/// JavaScript `ToNumber`. `None` for a bigint (a `TypeError`).
pub(crate) fn to_number(v: &Lit) -> Option<f64> {
    Some(match v {
        Lit::Num(n) => *n,
        Lit::Bool(b) => f64::from(u8::from(*b)),
        Lit::Null => 0.0,
        Lit::Undef => f64::NAN,
        Lit::BigInt(_) => return None,
        Lit::Str(s) => string_to_number(s),
        _ => string_to_number(&to_string(v)),
    })
}

/// `ToIntegerOrInfinity`.
fn to_integer(v: &Lit) -> Option<f64> {
    let n = to_number(v)?;
    Some(if n.is_nan() { 0.0 } else if n.is_infinite() { n } else { n.trunc() + 0.0 })
}

/// `ToUint32` / `ToInt32`.
fn to_uint32(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    (n.trunc().rem_euclid(4294967296.0)) as u32
}

/// JavaScript `SameValueZero`.
fn same_value_zero(a: &Lit, b: &Lit) -> bool {
    match (a, b) {
        (Lit::Num(x), Lit::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => strict_equals(a, b),
    }
}

/// JavaScript `===` on values. Objects compare by identity: two values the port built
/// are never the same object unless they are the same `Rc`.
fn strict_equals(a: &Lit, b: &Lit) -> bool {
    match (a, b) {
        (Lit::Array(x), Lit::Array(y)) => Rc::ptr_eq(x, y),
        (Lit::Object(x), Lit::Object(y)) => Rc::ptr_eq(x, y),
        (Lit::Func(x), Lit::Func(y)) => Rc::ptr_eq(x, y),
        (Lit::RegExp(..), _) | (_, Lit::RegExp(..)) => false,
        _ => a.js_eq(b),
    }
}

// ----- UTF-16 strings -----

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// A string from UTF-16 units. `None` with a lone surrogate (the port's `String`
/// cannot hold one).
fn from_units(u: &[u16]) -> Option<String> {
    String::from_utf16(u).ok()
}

fn str_lit(u: &[u16]) -> Option<Lit> {
    from_units(u).map(Lit::Str)
}

/// `obj[key]` with `HOP(obj, key)` (evaluate.js `def_eval(AST_PropAccess)`, unsafe).
/// `None` when the property is not an own property or the value cannot be held.
pub(crate) fn own_property(obj: &Lit, key: &str) -> Option<Lit> {
    match obj {
        Lit::Str(s) => {
            let u = units(s);
            if key == "length" {
                return Some(Lit::Num(u.len() as f64));
            }
            let i = array_index(key)?;
            str_lit(std::slice::from_ref(u.get(i)?))
        }
        Lit::Array(items) => {
            if key == "length" {
                return Some(Lit::Num(items.len() as f64));
            }
            items.get(array_index(key)?).cloned()
        }
        Lit::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
        // A `RegExp`'s own property besides the getters evaluate.js reads first.
        Lit::RegExp(..) if key == "lastIndex" => Some(Lit::Num(0.0)),
        _ => None,
    }
}

/// A canonical array index (`"0"`, `"12"`, not `"01"` or `"1.0"`).
fn array_index(key: &str) -> Option<usize> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) || key.len() > 10 {
        return None;
    }
    let v: u64 = key.parse().ok()?;
    if v >= 4294967295 {
        return None;
    }
    Some(v as usize)
}

/// JavaScript `ToPropertyKey` of an evaluated key.
pub(crate) fn property_key(v: &Lit) -> String {
    to_string(v)
}

/// `Object.keys` order: array indices ascending, then the other keys in insertion order.
pub(crate) fn object_set(entries: &mut Vec<(String, Lit)>, key: String, value: Lit) {
    if let Some(slot) = entries.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
        return;
    }
    if let Some(i) = array_index(&key) {
        let pos = entries.iter().position(|(k, _)| array_index(k).is_none_or(|j| j > i)).unwrap_or(entries.len());
        entries.insert(pos, (key, value));
    } else {
        entries.push((key, value));
    }
}

/// `val.constructor.name` for `is_pure_native_method`.
pub(crate) fn constructor_name(v: &Lit) -> Option<&'static str> {
    Some(match v {
        Lit::Num(_) => "Number",
        Lit::Str(_) => "String",
        Lit::Bool(_) => "Boolean",
        Lit::Array(_) => "Array",
        Lit::Object(_) => "Object",
        Lit::Func(_) => "Function",
        Lit::RegExp(..) => "RegExp",
        Lit::BigInt(_) => "BigInt",
        Lit::Null | Lit::Undef => return None,
    })
}

// ----- native calls -----

/// `global_objs[global][key].apply(global_objs[global], args)`.
pub(crate) fn call_static(global: &str, key: &str, args: &[Lit]) -> Option<Lit> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Lit::Undef);
    let num = |i: usize| to_number(&arg(i));
    match global {
        "Math" => {
            let x = || num(0);
            let v = match key {
                "abs" => x()?.abs(),
                "acos" => x()?.acos(),
                "acosh" => x()?.acosh(),
                "asin" => x()?.asin(),
                "asinh" => {
                    let v = x()?;
                    if v == 0.0 { v } else { v.asinh() }
                }
                "atan" => x()?.atan(),
                "atan2" => x()?.atan2(num(1)?),
                "atanh" => x()?.atanh(),
                "cbrt" => x()?.cbrt(),
                "ceil" => x()?.ceil(),
                "clz32" => to_uint32(x()?).leading_zeros() as f64,
                "cos" => x()?.cos(),
                "cosh" => x()?.cosh(),
                "exp" => x()?.exp(),
                "expm1" => x()?.exp_m1(),
                "floor" => x()?.floor(),
                "fround" => x()? as f32 as f64,
                "hypot" => {
                    let mut vals = Vec::new();
                    for a in args {
                        vals.push(to_number(a)?);
                    }
                    if vals.iter().any(|v| v.is_infinite()) {
                        f64::INFINITY
                    } else if vals.iter().any(|v| v.is_nan()) {
                        f64::NAN
                    } else {
                        return None;
                    }
                }
                "imul" => (to_uint32(x()?) as i32).wrapping_mul(to_uint32(num(1)?) as i32) as f64,
                "log" => x()?.ln(),
                "log10" => x()?.log10(),
                "log1p" => x()?.ln_1p(),
                "log2" => x()?.log2(),
                "max" | "min" => {
                    let max = key == "max";
                    let mut acc = if max { f64::NEG_INFINITY } else { f64::INFINITY };
                    let mut nan = false;
                    for a in args {
                        let v = to_number(a)?;
                        if v.is_nan() {
                            nan = true;
                        } else if max {
                            if v > acc || (v == 0.0 && acc == 0.0 && !v.is_sign_negative()) {
                                acc = v;
                            }
                        } else if v < acc || (v == 0.0 && acc == 0.0 && v.is_sign_negative()) {
                            acc = v;
                        }
                    }
                    if nan { f64::NAN } else { acc }
                }
                "pow" => js_pow(x()?, num(1)?),
                "round" => js_round(x()?),
                "sign" => {
                    let v = x()?;
                    if v.is_nan() || v == 0.0 { v } else { v.signum() }
                }
                "sin" => x()?.sin(),
                "sinh" => x()?.sinh(),
                "sqrt" => x()?.sqrt(),
                "tan" => x()?.tan(),
                "tanh" => x()?.tanh(),
                "trunc" => x()?.trunc(),
                _ => return None,
            };
            Some(Lit::Num(v))
        }
        "Number" => {
            let v = arg(0);
            let n = match &v {
                Lit::Num(n) => Some(*n),
                _ => None,
            };
            Some(match key {
                "isFinite" => Lit::Bool(n.is_some_and(f64::is_finite)),
                "isNaN" => Lit::Bool(n.is_some_and(f64::is_nan)),
                "isInteger" => Lit::Bool(n.is_some_and(|n| n.is_finite() && n.trunc() == n)),
                "isSafeInteger" => Lit::Bool(n.is_some_and(|n| n.is_finite() && n.trunc() == n && n.abs() <= 9007199254740991.0)),
                "parseFloat" => Lit::Num(parse_float(&to_string(&v))),
                "parseInt" => Lit::Num(parse_int(&to_string(&v), &arg(1))?),
                _ => return None,
            })
        }
        "Array" => match key {
            "isArray" => Some(Lit::Bool(matches!(arg(0), Lit::Array(_)))),
            "of" => Some(Lit::Array(Rc::new(args.to_vec()))),
            _ => None,
        },
        "Object" => match key {
            "keys" | "getOwnPropertyNames" => {
                let names = key == "getOwnPropertyNames";
                let keys: Vec<Lit> = match arg(0) {
                    Lit::Object(entries) => entries.iter().map(|(k, _)| Lit::Str(k.clone())).collect(),
                    Lit::Array(items) => {
                        let mut out: Vec<Lit> = (0..items.len()).map(|i| Lit::Str(i.to_string())).collect();
                        if names {
                            out.push(Lit::Str("length".into()));
                        }
                        out
                    }
                    Lit::Str(s) => {
                        let mut out: Vec<Lit> = (0..units(&s).len()).map(|i| Lit::Str(i.to_string())).collect();
                        if names {
                            out.push(Lit::Str("length".into()));
                        }
                        out
                    }
                    Lit::Num(_) | Lit::Bool(_) | Lit::BigInt(_) => Vec::new(),
                    _ => return None,
                };
                Some(Lit::Array(Rc::new(keys)))
            }
            "hasOwn" => {
                let k = property_key(&arg(1));
                match arg(0) {
                    o @ (Lit::Object(_) | Lit::Array(_) | Lit::Str(_)) => Some(Lit::Bool(own_property(&o, &k).is_some())),
                    Lit::Num(_) | Lit::Bool(_) => Some(Lit::Bool(false)),
                    _ => None,
                }
            }
            "is" => {
                let (a, b) = (arg(0), arg(1));
                Some(Lit::Bool(match (&a, &b) {
                    (Lit::Num(x), Lit::Num(y)) => (x.is_nan() && y.is_nan()) || (x == y && x.is_sign_negative() == y.is_sign_negative()),
                    _ => strict_equals(&a, &b),
                }))
            }
            "isExtensible" | "isFrozen" | "isSealed" => match arg(0) {
                Lit::Object(_) | Lit::Array(_) | Lit::Func(_) => Some(Lit::Bool(key == "isExtensible")),
                Lit::RegExp(..) => None,
                _ => Some(Lit::Bool(key != "isExtensible")),
            },
            _ => None,
        },
        "String" => match key {
            "fromCharCode" => {
                let mut u = Vec::new();
                for a in args {
                    u.push(to_uint32(to_number(a)?) as u16);
                }
                str_lit(&u)
            }
            _ => None,
        },
        _ => None,
    }
}

/// JavaScript `Math.pow` / `**`: `NaN` exponent, and `1` / `-1` to an infinite power,
/// are `NaN` (Rust's `powf` gives `1`).
pub(crate) fn js_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return f64::NAN;
    }
    if y == 0.0 {
        return 1.0;
    }
    if y.is_infinite() && x.abs() == 1.0 {
        return f64::NAN;
    }
    x.powf(y)
}

/// JavaScript `Math.round`: halves round up, `-0.5 <= x < 0` is `-0`.
fn js_round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// JavaScript `parseFloat`.
fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_space);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let len = decimal_prefix_len(body);
    if len == 0 {
        return f64::NAN;
    }
    body[..len].parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// JavaScript `parseInt`.
fn parse_int(s: &str, radix: &Lit) -> Option<f64> {
    let t = s.trim_start_matches(is_js_space);
    let (sign, mut body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    let mut r = to_uint32(to_number(radix)?) as i32 as i64;
    let mut strip = true;
    if r != 0 {
        if !(2..=36).contains(&r) {
            return Some(f64::NAN);
        }
        if r != 16 {
            strip = false;
        }
    } else {
        r = 10;
    }
    if strip && (body.starts_with("0x") || body.starts_with("0X")) {
        body = &body[2..];
        r = 16;
    }
    let digits: String = body.chars().take_while(|c| c.is_digit(r as u32)).collect();
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    if r == 10 {
        return Some(sign * digits.parse::<f64>().ok()?);
    }
    Some(sign * radix_value(&digits, r as u32)?)
}

/// `val[key].apply(val, args)` for a native method of a primitive or literal value.
pub(crate) fn call_method(recv: &Lit, key: &str, args: &[Lit]) -> Option<Lit> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Lit::Undef);
    match recv {
        Lit::Str(s) => string_method(s, key, args),
        Lit::Num(n) => number_method(*n, key, args),
        Lit::Bool(b) => match key {
            "toString" => Some(Lit::Str(b.to_string())),
            "valueOf" => Some(Lit::Bool(*b)),
            "constructor" => Some(Lit::Bool(args.first().is_some_and(Lit::truthy))),
            _ => None,
        },
        Lit::Array(items) => array_method(recv, items, key, args),
        Lit::Object(_) => match key {
            "toString" => Some(Lit::Str("[object Object]".into())),
            "valueOf" => Some(recv.clone()),
            _ => None,
        },
        Lit::Func(node) => match key {
            "toString" => Some(Lit::Str(codegen::print_fragment(node))),
            "valueOf" => Some(recv.clone()),
            _ => None,
        },
        Lit::RegExp(source, flags) => match key {
            "toString" => Some(Lit::Str(format!("/{source}/{flags}"))),
            "test" => {
                let re = crate::regexp::Regex::new(source, flags)?;
                let input = to_string(&arg(0));
                Some(Lit::Bool(re.exec(&units(&input), 0)?.is_some()))
            }
            _ => None,
        },
        _ => None,
    }
}

fn array_method(recv: &Lit, items: &Rc<Vec<Lit>>, key: &str, args: &[Lit]) -> Option<Lit> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Lit::Undef);
    let len = items.len() as f64;
    let rel = |v: &Lit, default: f64| -> Option<usize> {
        let k = if matches!(v, Lit::Undef) { default } else { to_integer(v)? };
        let k = if k < 0.0 { (len + k).max(0.0) } else { k.min(len) };
        Some(k as usize)
    };
    match key {
        "join" => {
            let sep = match arg(0) {
                Lit::Undef => ",".to_string(),
                v => to_string(&v),
            };
            Some(Lit::Str(join(items, &sep)))
        }
        "toString" => Some(Lit::Str(join(items, ","))),
        "valueOf" => Some(recv.clone()),
        "slice" => {
            let start = rel(&arg(0), 0.0)?;
            let end = rel(&arg(1), len)?;
            Some(Lit::Array(Rc::new(if start < end { items[start..end].to_vec() } else { Vec::new() })))
        }
        "at" => {
            let k = to_integer(&arg(0))?;
            let k = if k < 0.0 { len + k } else { k };
            if k < 0.0 || k >= len {
                return Some(Lit::Undef);
            }
            Some(items[k as usize].clone())
        }
        "indexOf" | "includes" => {
            let target = arg(0);
            let n = to_integer(&arg(1))?;
            let from = if n < 0.0 { (len + n).max(0.0) } else { n };
            let hit = (from as usize..items.len()).find(|&i| {
                if key == "includes" { same_value_zero(&items[i], &target) } else { strict_equals(&items[i], &target) }
            });
            Some(if key == "includes" { Lit::Bool(hit.is_some()) } else { Lit::Num(hit.map_or(-1.0, |i| i as f64)) })
        }
        "lastIndexOf" => {
            if items.is_empty() {
                return Some(Lit::Num(-1.0));
            }
            let target = arg(0);
            let n = if args.len() > 1 { to_integer(&arg(1))? } else { len - 1.0 };
            let from = if n < 0.0 { len + n } else { n.min(len - 1.0) };
            if from < 0.0 {
                return Some(Lit::Num(-1.0));
            }
            let hit = (0..=from as usize).rev().find(|&i| strict_equals(&items[i], &target));
            Some(Lit::Num(hit.map_or(-1.0, |i| i as f64)))
        }
        "flat" => {
            let depth = match arg(0) {
                Lit::Undef => 1.0,
                v => to_integer(&v)?,
            };
            fn flatten(items: &[Lit], depth: f64, out: &mut Vec<Lit>) {
                for item in items {
                    match item {
                        Lit::Array(inner) if depth > 0.0 => flatten(inner, depth - 1.0, out),
                        _ => out.push(item.clone()),
                    }
                }
            }
            let mut out = Vec::new();
            flatten(items, depth, &mut out);
            Some(Lit::Array(Rc::new(out)))
        }
        _ => None,
    }
}

fn number_method(x: f64, key: &str, args: &[Lit]) -> Option<Lit> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Lit::Undef);
    match key {
        "valueOf" => Some(Lit::Num(x)),
        "constructor" => Some(Lit::Num(match args.first() {
            None => 0.0,
            Some(v) => to_number(v)?,
        })),
        "toString" => {
            let radix = match arg(0) {
                Lit::Undef => 10.0,
                v => to_integer(&v)?,
            };
            if !(2.0..=36.0).contains(&radix) {
                return None;
            }
            if radix == 10.0 {
                return Some(Lit::Str(crate::eval::js_num_tostring(x)));
            }
            Some(Lit::Str(radix_string(x, radix as u32)?))
        }
        "toFixed" => {
            let f = to_integer(&arg(0))?;
            if !(0.0..=100.0).contains(&f) {
                return None;
            }
            if x.is_nan() {
                return Some(Lit::Str("NaN".into()));
            }
            if x.abs() >= 1e21 {
                return Some(Lit::Str(crate::eval::js_num_tostring(x)));
            }
            Some(Lit::Str(to_fixed(x, f as usize)))
        }
        "toExponential" => {
            let f = arg(0);
            let digits = to_integer(&f)?;
            if !x.is_finite() {
                return Some(Lit::Str(crate::eval::js_num_tostring(x)));
            }
            if !(0.0..=100.0).contains(&digits) {
                return None;
            }
            Some(Lit::Str(to_exponential(x, if matches!(f, Lit::Undef) { None } else { Some(digits as usize) })))
        }
        "toPrecision" => {
            let p = arg(0);
            if matches!(p, Lit::Undef) {
                return Some(Lit::Str(crate::eval::js_num_tostring(x)));
            }
            let p = to_integer(&p)?;
            if !x.is_finite() {
                return Some(Lit::Str(crate::eval::js_num_tostring(x)));
            }
            if !(1.0..=100.0).contains(&p) {
                return None;
            }
            Some(Lit::Str(to_precision(x, p as usize)))
        }
        _ => None,
    }
}

/// `Number.prototype.toString(radix)` for an integer (or `NaN` / `Infinity`). Fractions
/// are not ported.
fn radix_string(x: f64, radix: u32) -> Option<String> {
    if x.is_nan() {
        return Some("NaN".into());
    }
    if x.is_infinite() {
        return Some(if x < 0.0 { "-Infinity".into() } else { "Infinity".into() });
    }
    if x.trunc() != x || x.abs() >= 9007199254740992.0 {
        return None;
    }
    let mut v = x.abs() as u64;
    if v == 0 {
        return Some("0".into());
    }
    let mut digits = Vec::new();
    while v > 0 {
        digits.push(std::char::from_digit((v % radix as u64) as u32, radix)?);
        v /= radix as u64;
    }
    if x < 0.0 {
        digits.push('-');
    }
    Some(digits.iter().rev().collect())
}

/// The exact decimal digits of `|x|` (finite, non-zero) and the exponent `e` with
/// `|x| = 0.d1d2d3... * 10^e`.
fn exact_digits(x: f64) -> (Vec<u8>, i32) {
    let s = format!("{:.800e}", x.abs());
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
    (digits, exp + 1)
}

/// Rounds `digits` (value `0.d1d2... * 10^e`) to `keep` leading digits, halves up.
/// Returns the digits (exactly `keep` of them, or `keep + 1` on carry out) and the new `e`.
fn round_digits(digits: &[u8], e: i32, keep: i64) -> (Vec<u8>, i32) {
    if keep < 0 {
        return (Vec::new(), e);
    }
    let keep = keep as usize;
    let mut out: Vec<u8> = digits.iter().take(keep).copied().collect();
    while out.len() < keep {
        out.push(0);
    }
    let up = digits.get(keep).is_some_and(|d| *d >= 5);
    let mut e = e;
    if up {
        let mut i = out.len();
        loop {
            if i == 0 {
                out.insert(0, 1);
                e += 1;
                break;
            }
            i -= 1;
            if out[i] == 9 {
                out[i] = 0;
            } else {
                out[i] += 1;
                break;
            }
        }
    }
    (out, e)
}

/// `Number.prototype.toFixed` for `|x| < 1e21`.
fn to_fixed(x: f64, f: usize) -> String {
    let neg = x < 0.0;
    let int_part: String;
    let frac: String;
    if x == 0.0 {
        int_part = "0".to_string();
        frac = "0".repeat(f);
    } else {
        let (digits, e) = exact_digits(x);
        // keep the digits down to 10^-f: e integer digits plus f fraction digits.
        let keep = e as i64 + f as i64;
        let (out, e2) = if keep < 0 { (Vec::new(), e) } else { round_digits(&digits, e, keep) };
        // `out` holds the value's digits from 10^(e2-1) down to 10^-f.
        let total: Vec<u8> = if out.is_empty() { Vec::new() } else { out };
        let int_len = e2.max(0) as usize;
        let mut all: Vec<u8> = Vec::new();
        if e2 < 0 {
            all.extend(std::iter::repeat_n(0, (-e2) as usize));
        }
        all.extend(total);
        // `all` now starts at 10^(max(e2,0)-1).
        let needed = int_len + f;
        while all.len() < needed {
            all.push(0);
        }
        let ints: String = all[..int_len].iter().map(|d| (b'0' + d) as char).collect();
        int_part = if ints.is_empty() { "0".into() } else { ints };
        frac = all[int_len..int_len + f].iter().map(|d| (b'0' + d) as char).collect();
    }
    let mut s = String::new();
    if neg && (int_part.bytes().any(|b| b != b'0') || frac.bytes().any(|b| b != b'0') || x < 0.0) {
        s.push('-');
    }
    s.push_str(&int_part);
    if f > 0 {
        s.push('.');
        s.push_str(&frac);
    }
    s
}

fn exp_suffix(e: i32) -> String {
    if e >= 0 { format!("e+{e}") } else { format!("e-{}", -e) }
}

/// `Number.prototype.toExponential`; `None` digits: as many as needed.
fn to_exponential(x: f64, f: Option<usize>) -> String {
    let neg = x < 0.0;
    let (digits, e) = if x == 0.0 {
        (vec![0u8; f.unwrap_or(0) + 1], 1)
    } else {
        match f {
            Some(f) => {
                let (d, e) = exact_digits(x);
                round_digits(&d, e, f as i64 + 1)
            }
            None => shortest_digits(x),
        }
    };
    let digits: Vec<u8> = match f {
        Some(f) => digits.into_iter().take(f + 1).collect(),
        None => digits,
    };
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    s.push((b'0' + digits[0]) as char);
    if digits.len() > 1 {
        s.push('.');
        s.extend(digits[1..].iter().map(|d| (b'0' + d) as char));
    }
    s.push_str(&exp_suffix(if x == 0.0 { 0 } else { e - 1 }));
    s
}

/// The shortest round-trip digits of `|x|` and `e` with `|x| = 0.d1d2... * 10^e`.
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    let s = format!("{:e}", x.abs());
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    (digits, exp + 1)
}

/// `Number.prototype.toPrecision`.
fn to_precision(x: f64, p: usize) -> String {
    let neg = x < 0.0;
    let (digits, e) = if x == 0.0 {
        (vec![0u8; p], 1)
    } else {
        let (d, e) = exact_digits(x);
        let (out, e) = round_digits(&d, e, p as i64);
        (out.into_iter().take(p).collect(), e)
    };
    let exp = e - 1;
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    let ds: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    if x != 0.0 && (exp < -6 || exp >= p as i32) {
        s.push_str(&ds[..1]);
        if p > 1 {
            s.push('.');
            s.push_str(&ds[1..]);
        }
        s.push_str(&exp_suffix(exp));
        return s;
    }
    if exp >= 0 {
        let int_len = exp as usize + 1;
        s.push_str(&ds[..int_len]);
        if p > int_len {
            s.push('.');
            s.push_str(&ds[int_len..]);
        }
    } else {
        s.push_str("0.");
        s.push_str(&"0".repeat((-exp - 1) as usize));
        s.push_str(&ds);
    }
    s
}

/// `ToIntegerOrInfinity` clamped into `0..=len` (`String.prototype` positions).
fn clamp_pos(v: &Lit, len: usize, default: usize) -> Option<usize> {
    if matches!(v, Lit::Undef) {
        return Some(default);
    }
    let k = to_integer(v)?;
    Some(k.max(0.0).min(len as f64) as usize)
}

/// A relative position (`slice`, `at`): negative counts from the end.
fn rel_pos(v: &Lit, len: usize, default: f64) -> Option<usize> {
    let k = if matches!(v, Lit::Undef) { default } else { to_integer(v)? };
    let len = len as f64;
    Some(if k < 0.0 { (len + k).max(0.0) } else { k.min(len) } as usize)
}

fn find_units(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    (from..=hay.len().saturating_sub(needle.len())).find(|&i| i + needle.len() <= hay.len() && &hay[i..i + needle.len()] == needle)
}

fn is_space_unit(u: u16) -> bool {
    char::from_u32(u as u32).is_some_and(is_js_space)
}

fn string_method(s: &str, key: &str, args: &[Lit]) -> Option<Lit> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Lit::Undef);
    let u = units(s);
    let len = u.len();
    // A `RegExp` where a search string is expected: `match` / `replace` / `split` /
    // `search` use the regexp; `includes` / `startsWith` / `endsWith` throw.
    let str_arg = |i: usize| -> Option<Vec<u16>> {
        match arg(i) {
            Lit::RegExp(..) => None,
            v => Some(units(&to_string(&v))),
        }
    };
    match key {
        "toString" | "valueOf" => Some(Lit::Str(s.to_string())),
        "constructor" => Some(Lit::Str(match args.first() {
            None => String::new(),
            Some(v) => to_string(v),
        })),
        "charAt" => {
            let i = to_integer(&arg(0))?;
            if i < 0.0 || i >= len as f64 {
                return Some(Lit::Str(String::new()));
            }
            str_lit(&u[i as usize..i as usize + 1])
        }
        "charCodeAt" => {
            let i = to_integer(&arg(0))?;
            if i < 0.0 || i >= len as f64 {
                return Some(Lit::Num(f64::NAN));
            }
            Some(Lit::Num(u[i as usize] as f64))
        }
        "codePointAt" => {
            let i = to_integer(&arg(0))?;
            if i < 0.0 || i >= len as f64 {
                return Some(Lit::Undef);
            }
            let i = i as usize;
            let first = u[i];
            if (0xD800..0xDC00).contains(&first) && i + 1 < len && (0xDC00..0xE000).contains(&u[i + 1]) {
                return Some(Lit::Num((((first as u32 - 0xD800) << 10) + (u[i + 1] as u32 - 0xDC00) + 0x10000) as f64));
            }
            Some(Lit::Num(first as f64))
        }
        "at" => {
            let k = to_integer(&arg(0))?;
            let k = if k < 0.0 { len as f64 + k } else { k };
            if k < 0.0 || k >= len as f64 {
                return Some(Lit::Undef);
            }
            str_lit(&u[k as usize..k as usize + 1])
        }
        "concat" => {
            let mut out = s.to_string();
            for a in args {
                out.push_str(&to_string(a));
            }
            Some(Lit::Str(out))
        }
        "italics" => Some(Lit::Str(format!("<i>{s}</i>"))),
        "indexOf" => {
            let needle = units(&to_string(&arg(0)));
            let from = clamp_pos(&arg(1), len, 0)?;
            Some(Lit::Num(find_units(&u, &needle, from).map_or(-1.0, |i| i as f64)))
        }
        "lastIndexOf" => {
            let needle = units(&to_string(&arg(0)));
            let n = to_number(&arg(1))?;
            let pos = if n.is_nan() { f64::INFINITY } else { n.trunc() };
            let start = pos.max(0.0).min(len as f64) as usize;
            if needle.len() > len {
                return Some(Lit::Num(-1.0));
            }
            let top = start.min(len - needle.len());
            let hit = (0..=top).rev().find(|&i| u[i..i + needle.len()] == needle[..]);
            Some(Lit::Num(hit.map_or(-1.0, |i| i as f64)))
        }
        "includes" | "startsWith" | "endsWith" => {
            let needle = str_arg(0)?;
            Some(Lit::Bool(match key {
                "includes" => find_units(&u, &needle, clamp_pos(&arg(1), len, 0)?).is_some(),
                "startsWith" => {
                    let start = clamp_pos(&arg(1), len, 0)?;
                    start + needle.len() <= len && u[start..start + needle.len()] == needle[..]
                }
                _ => {
                    let end = clamp_pos(&arg(1), len, len)?;
                    end >= needle.len() && u[end - needle.len()..end] == needle[..]
                }
            }))
        }
        "padStart" | "padEnd" => {
            let max = to_integer(&arg(0))?;
            if max <= len as f64 {
                return Some(Lit::Str(s.to_string()));
            }
            if max > 1e6 {
                return None;
            }
            let fill = match arg(1) {
                Lit::Undef => vec![b' ' as u16],
                v => units(&to_string(&v)),
            };
            if fill.is_empty() {
                return Some(Lit::Str(s.to_string()));
            }
            let pad_len = max as usize - len;
            let pad: Vec<u16> = fill.iter().cycle().take(pad_len).copied().collect();
            let out: Vec<u16> = if key == "padStart" { pad.into_iter().chain(u.iter().copied()).collect() } else { u.iter().copied().chain(pad).collect() };
            str_lit(&out)
        }
        "repeat" => {
            let n = to_integer(&arg(0))?;
            if n < 0.0 || n.is_infinite() {
                return None;
            }
            if n * len as f64 > 1e6 {
                return None;
            }
            Some(Lit::Str(s.repeat(n as usize)))
        }
        "slice" => {
            let start = rel_pos(&arg(0), len, 0.0)?;
            let end = rel_pos(&arg(1), len, len as f64)?;
            str_lit(if start < end { &u[start..end] } else { &[] })
        }
        "substring" => {
            let a = clamp_pos(&arg(0), len, 0)?;
            let b = clamp_pos(&arg(1), len, len)?;
            let (from, to) = if a < b { (a, b) } else { (b, a) };
            str_lit(&u[from..to])
        }
        "substr" => {
            let start = rel_pos(&arg(0), len, 0.0)?;
            let count = match arg(1) {
                Lit::Undef => len as f64,
                v => to_integer(&v)?,
            };
            let end = (start as f64 + count.max(0.0)).min(len as f64) as usize;
            str_lit(if start < end { &u[start..end] } else { &[] })
        }
        "toLowerCase" | "toLocaleLowerCase" => Some(Lit::Str(s.to_lowercase())),
        "toUpperCase" | "toLocaleUpperCase" => Some(Lit::Str(s.to_uppercase())),
        "trim" | "trimStart" | "trimLeft" | "trimEnd" | "trimRight" => {
            let mut a = 0;
            let mut b = len;
            if matches!(key, "trim" | "trimStart" | "trimLeft") {
                while a < b && is_space_unit(u[a]) {
                    a += 1;
                }
            }
            if matches!(key, "trim" | "trimEnd" | "trimRight") {
                while b > a && is_space_unit(u[b - 1]) {
                    b -= 1;
                }
            }
            str_lit(&u[a..b])
        }
        "normalize" => {
            // Only the identity on ASCII text is ported.
            if s.is_ascii() && matches!(arg(0), Lit::Undef | Lit::Str(_)) {
                if let Lit::Str(form) = arg(0) {
                    if !matches!(form.as_str(), "NFC" | "NFD" | "NFKC" | "NFKD") {
                        return None;
                    }
                }
                return Some(Lit::Str(s.to_string()));
            }
            None
        }
        "split" => {
            let limit = match arg(1) {
                Lit::Undef => u32::MAX as usize,
                v => to_uint32(to_number(&v)?) as usize,
            };
            let parts: Vec<Vec<u16>> = match arg(0) {
                Lit::Undef => vec![u.clone()],
                Lit::RegExp(source, flags) => crate::regexp::Regex::new(&source, &flags)?.split(&u)?,
                sep => {
                    let sep = units(&to_string(&sep));
                    if limit == 0 {
                        Vec::new()
                    } else if sep.is_empty() {
                        u.iter().map(|c| vec![*c]).collect()
                    } else {
                        let mut out = Vec::new();
                        let mut start = 0;
                        while let Some(i) = find_units(&u, &sep, start) {
                            if i >= len {
                                break;
                            }
                            out.push(u[start..i].to_vec());
                            start = i + sep.len();
                        }
                        out.push(u[start..].to_vec());
                        out
                    }
                }
            };
            let mut items = Vec::new();
            for p in parts.into_iter().take(limit) {
                items.push(str_lit(&p)?);
            }
            Some(Lit::Array(Rc::new(items)))
        }
        "replace" | "replaceAll" => {
            let replacement = match arg(1) {
                Lit::Func(_) => return None,
                v => units(&to_string(&v)),
            };
            match arg(0) {
                Lit::RegExp(source, flags) => {
                    if key == "replaceAll" && !flags.contains('g') {
                        return None;
                    }
                    let re = crate::regexp::Regex::new(&source, &flags)?;
                    str_lit(&re.replace(&u, &replacement)?)
                }
                pat => {
                    let pat = units(&to_string(&pat));
                    let advance = pat.len().max(1);
                    let mut hits = Vec::new();
                    let mut at = find_units(&u, &pat, 0);
                    while let Some(p) = at {
                        hits.push(p);
                        if key == "replace" {
                            break;
                        }
                        at = if p + advance > len { None } else { find_units(&u, &pat, p + advance) };
                    }
                    let mut out = Vec::new();
                    let mut end = 0;
                    for p in hits {
                        out.extend_from_slice(&u[end..p]);
                        out.extend(expand_replacement(&replacement, &u, p, p + pat.len(), &[])?);
                        end = p + pat.len();
                    }
                    out.extend_from_slice(&u[end..]);
                    str_lit(&out)
                }
            }
        }
        "search" => {
            let re = match arg(0) {
                Lit::RegExp(source, flags) => crate::regexp::Regex::new(&source, &flags.replace('g', ""))?,
                Lit::Undef => return Some(Lit::Num(0.0)),
                v => crate::regexp::Regex::new(&regexp_escape_none(&to_string(&v))?, "")?,
            };
            Some(Lit::Num(match re.exec(&u, 0)? {
                Some(m) => m.start as f64,
                None => -1.0,
            }))
        }
        "match" => {
            let (source, flags) = match arg(0) {
                Lit::RegExp(source, flags) => (source, flags),
                Lit::Undef => (String::from("(?:)"), String::new()),
                v => (regexp_escape_none(&to_string(&v))?, String::new()),
            };
            let re = crate::regexp::Regex::new(&source, &flags)?;
            if flags.contains('g') {
                let mut found = Vec::new();
                let mut at = 0;
                while at <= len {
                    let Some(m) = re.exec(&u, at)? else { break };
                    found.push(str_lit(&u[m.start..m.end])?);
                    at = if m.end == m.start { m.end + 1 } else { m.end };
                }
                return Some(if found.is_empty() { Lit::Null } else { Lit::Array(Rc::new(found)) });
            }
            // The non-global result also has `index`, `input` and `groups`, which the
            // port's array cannot hold.
            None
        }
        _ => None,
    }
}

/// A search string used as a pattern (`String.prototype.match("x")` is `new RegExp("x")`):
/// only text the port's regexp subset reads the same way.
fn regexp_escape_none(s: &str) -> Option<String> {
    if crate::eval::regexp_is_safe(s) { Some(s.to_string()) } else { None }
}

/// `GetSubstitution`: `$$`, `$&`, `` $` ``, `$'` and `$n` / `$nn` in a replacement.
pub(crate) fn expand_replacement(rep: &[u16], input: &[u16], start: usize, end: usize, groups: &[Option<(usize, usize)>]) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rep.len() {
        let c = rep[i];
        if c == b'$' as u16 && i + 1 < rep.len() {
            let next = rep[i + 1];
            match next {
                0x24 => {
                    out.push(0x24);
                    i += 2;
                    continue;
                }
                0x26 => {
                    out.extend_from_slice(&input[start..end]);
                    i += 2;
                    continue;
                }
                0x60 => {
                    out.extend_from_slice(&input[..start]);
                    i += 2;
                    continue;
                }
                0x27 => {
                    out.extend_from_slice(&input[end.min(input.len())..]);
                    i += 2;
                    continue;
                }
                0x30..=0x39 => {
                    let d1 = (next - 0x30) as usize;
                    let two = rep.get(i + 2).filter(|c| (0x30..=0x39).contains(*c)).map(|c| d1 * 10 + (*c - 0x30) as usize);
                    if let Some(n) = two.filter(|n| *n >= 1 && *n <= groups.len()) {
                        if let Some((a, b)) = groups[n - 1] {
                            out.extend_from_slice(&input[a..b]);
                        }
                        i += 3;
                        continue;
                    }
                    if d1 >= 1 && d1 <= groups.len() {
                        if let Some((a, b)) = groups[d1 - 1] {
                            out.extend_from_slice(&input[a..b]);
                        }
                        i += 2;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    Some(out)
}

// ----- `unsafe` call rewrites (`def_optimize(AST_Call)`) -----

/// `node.optimize(compressor)` on a node an optimizer made.
fn optimized(n: N, cx: &Cx) -> N {
    crate::eval::fold(&n, cx)
}

/// terser `def_optimize(AST_Call)` with `unsafe`, `is_undeclared_ref(exp)`: the `Symbol`
/// and `RegExp` cases (the call site has the others).
pub(crate) fn unsafe_global_call(n: &N, name: &str, args: &[N], cx: &Cx) -> Option<N> {
    use crate::eval::atom;
    match name {
        // `self.args.length = 0`, then the rest of the optimizer.
        "Symbol" => {
            if args.len() == 1 && matches!(args[0].data, Data::String { .. }) && cx.opts.unsafe_symbols {
                let Data::Call { expr, optional, is_new, .. } = &n.data else {
                    return None;
                };
                return Some(crate::eval::edit(n, Data::Call { expr: Rc::clone(expr), args: Vec::new(), optional: *optional, is_new: *is_new }));
            }
            None
        }
        "RegExp" => {
            if args.is_empty() || args.len() > 2 {
                return None;
            }
            let mut params = Vec::new();
            for arg in args {
                params.push(crate::eval::evaluate(arg, cx)?);
            }
            let source = to_string(&params[0]);
            if !crate::eval::regexp_is_safe(&source) {
                return None;
            }
            // `regexp_source_fix(new RegExp(source).source)`.
            let source = regexp_source_fix(&escape_regexp_source(&source));
            let flags = match params.get(1) {
                Some(f) => to_string(f),
                None => String::new(),
            };
            // `rx._eval(compressor) !== rx`: a safe source that `new RegExp` accepts.
            if !crate::eval::regexp_is_safe(&source) || !valid_flags(&flags) || !crate::regexp::valid_pattern(&source, &flags) {
                return None;
            }
            Some(atom(n, Data::RegExp { source, flags }))
        }
        _ => None,
    }
}

/// `RegExp.prototype.source` of `new RegExp(source)` (V8 `EscapeRegExpSource`): `/`
/// outside a class is escaped, line terminators are written as escapes, and the empty
/// pattern is `(?:)`.
fn escape_regexp_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".into();
    }
    let mut out = String::new();
    let mut in_class = false;
    let mut escaped = false;
    for c in source.chars() {
        if escaped {
            escaped = false;
            match c {
                '\n' => out.push('n'),
                '\r' => out.push('r'),
                '\u{2028}' => out.push_str("u2028"),
                '\u{2029}' => out.push_str("u2029"),
                _ => out.push(c),
            }
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                out.push(c);
            }
            '/' if !in_class => out.push_str("\\/"),
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

/// terser `utils/index.js` `regexp_source_fix`: a raw line terminator or NUL becomes an
/// escape (`\0`, `\n`, ...), or only its letter after a lone backslash.
pub(crate) fn regexp_source_fix(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let esc = match c {
            '\0' => "0",
            '\n' => "n",
            '\r' => "r",
            '\u{2028}' => "u2028",
            '\u{2029}' => "u2029",
            _ => {
                out.push(c);
                continue;
            }
        };
        // `source[offset - 1] == "\\" && (source[offset - 2] != "\\" || an even run before)`.
        let escaped = i >= 1 && chars[i - 1] == '\\' && (i < 2 || chars[i - 2] != '\\' || {
            let run = chars[..i - 1].iter().rev().take_while(|c| **c == '\\').count();
            run % 2 == 0
        });
        if !escaped {
            out.push('\\');
        }
        out.push_str(esc);
    }
    out
}

/// `new RegExp(.., flags)` accepts the flags: known letters, each once, not `u` with `v`.
fn valid_flags(flags: &str) -> bool {
    let mut seen = String::new();
    for c in flags.chars() {
        if !"dgimsuvy".contains(c) || seen.contains(c) {
            return false;
        }
        seen.push(c);
    }
    !(seen.contains('u') && seen.contains('v'))
}

/// terser `def_optimize(AST_Call)` with `unsafe` for `x.toString()`, `[..].join(..)` and
/// `"..".charAt(..)` (`.apply` / `.call` are the call site's).
pub(crate) fn unsafe_dot_call(n: &N, expr: &N, args: &[N], cx: &Cx) -> Option<N> {
    use crate::eval::{atom, binary, evaluate, is_string, string};
    let Data::Dot { expr: recv, prop, .. } = &expr.data else {
        return None;
    };
    match prop.as_str() {
        "toString" => {
            if args.is_empty() && !crate::eval::may_throw_on_access(recv, cx) {
                return Some(optimized(binary(n, "+", string(n, String::new()), Rc::clone(recv)), cx));
            }
            None
        }
        "join" => {
            let Data::Array { elements: items } = &recv.data else {
                return None;
            };
            let separator = match args.first() {
                Some(arg) => Some(evaluate(arg, cx)?),
                None => None,
            };
            let sep_text = match &separator {
                None | Some(Lit::Undef) => ",".to_string(),
                Some(v) => to_string(v),
            };
            let mut elements: Vec<N> = Vec::new();
            let mut consts: Vec<Lit> = Vec::new();
            for el in items {
                if matches!(el.data, Data::Spread { .. }) {
                    return None;
                }
                match evaluate(el, cx) {
                    Some(v) => consts.push(v),
                    None => {
                        if !consts.is_empty() {
                            elements.push(string(n, join(&consts, &sep_text)));
                            consts.clear();
                        }
                        elements.push(Rc::clone(el));
                    }
                }
            }
            if !consts.is_empty() {
                elements.push(string(n, join(&consts, &sep_text)));
            }
            if elements.is_empty() {
                return Some(string(n, String::new()));
            }
            if elements.len() == 1 {
                if is_string(&elements[0]) {
                    return Some(Rc::clone(&elements[0]));
                }
                return Some(binary(&elements[0], "+", string(n, String::new()), Rc::clone(&elements[0])));
            }
            // `separator == ""`: loose equality.
            let empty_sep = match &separator {
                Some(Lit::Str(s)) => s.is_empty(),
                Some(Lit::Num(x)) => *x == 0.0,
                Some(Lit::Bool(b)) => !*b,
                Some(Lit::BigInt(v)) => *v == 0,
                _ => false,
            };
            if empty_sep {
                let mut rest = elements.into_iter();
                let first_two_string = {
                    let v: Vec<N> = rest.clone().take(2).collect();
                    is_string(&v[0]) || is_string(&v[1])
                };
                let first = if first_two_string { rest.next()? } else { string(n, String::new()) };
                let joined = rest.fold(first, |prev, el| binary(&el, "+", prev, Rc::clone(&el)));
                return Some(optimized(joined, cx));
            }
            // `best_of(compressor, self, node)` with a copy holding the new elements.
            let Data::Call { args: call_args, optional, is_new, .. } = &n.data else {
                return None;
            };
            let Data::Dot { prop, optional: dot_optional, quote, private, .. } = &expr.data else {
                return None;
            };
            let array = ast::Node::copy(recv, Data::Array { elements });
            let dot = ast::Node::copy(expr, Data::Dot { expr: array, prop: prop.clone(), optional: *dot_optional, quote: *quote, private: *private });
            let node = ast::Node::copy(n, Data::Call { expr: dot, args: call_args.clone(), optional: *optional, is_new: *is_new });
            let best = crate::size::best_of(crate::unary::first_in_statement(cx), n, &node);
            if Rc::ptr_eq(&best, n) { None } else { Some(node) }
        }
        "charAt" => {
            if !is_string(recv) {
                return None;
            }
            let index = match args.first() {
                Some(arg) => evaluate(arg, cx)?,
                None => Lit::Num(0.0),
            };
            let index = crate::eval::to_int32(to_number(&index)?) as f64;
            let span = args.first().unwrap_or(expr);
            let key = crate::eval::lit_node(span, Lit::Num(index), cx);
            let sub = atom(expr, Data::Sub { expr: Rc::clone(recv), prop: key, optional: false });
            Some(optimized(sub, cx))
        }
        _ => None,
    }
}

/// The `unsafe` rewrites of `def_optimize(AST_Call)` this module has: `RegExp(..)` and
/// `Symbol("..")` of an undeclared global, `.toString()`, `[..].join(..)`, `"..".charAt(..)`.
pub(crate) fn unsafe_call(n: &N, expr: &N, args: &[N], cx: &Cx) -> Option<N> {
    match &expr.data {
        Data::Symbol { name, kind: SymKind::Ref, .. } if !cx.declared_ref(expr, name) => {
            let out = unsafe_global_call(n, name, args, cx)?;
            // `Symbol`: the optimizer goes on with the trimmed call.
            Some(if name == "Symbol" { crate::eval::fold(&out, cx) } else { out })
        }
        Data::Dot { .. } => unsafe_dot_call(n, expr, args, cx),
        _ => None,
    }
}

// ----- purity (`inference.js`) -----

/// `feature_variables(compressor)` from the options.
pub(crate) fn features_of(cx: &Cx) -> Features {
    Features { sloppy: cx.opts.unsafe_opt, es: cx.opts.builtins_ecma }
}

/// The `unsafe` / `builtins_pure` half of `AST_SymbolRef.is_declared`: an undeclared
/// name that `pure_access_globals` lists.
pub(crate) fn declared_global(name: &str, cx: &Cx) -> bool {
    (cx.opts.unsafe_opt || cx.opts.builtins_pure) && pure_access_global(name, features_of(cx))
}

/// terser `global_pure_fns` (`is_callee_pure` with `unsafe`).
fn global_pure_fn(name: &str) -> bool {
    matches!(
        name,
        "Boolean"
            | "decodeURI"
            | "decodeURIComponent"
            | "Date"
            | "encodeURI"
            | "encodeURIComponent"
            | "Error"
            | "escape"
            | "EvalError"
            | "isFinite"
            | "isNaN"
            | "Number"
            | "Object"
            | "parseFloat"
            | "parseInt"
            | "RangeError"
            | "ReferenceError"
            | "String"
            | "SyntaxError"
            | "TypeError"
            | "unescape"
            | "URIError"
    )
}

/// The parts of terser `AST_Call.is_callee_pure` that come from options: `unsafe`
/// (`global_pure_fns`, `is_pure_builtin_call`), `builtins_pure` and `pure_new`.
/// The `@__PURE__` annotation and `pure_funcs` are the call site's.
pub(crate) fn callee_pure_by_options(call: &N, cx: &Cx) -> bool {
    let Data::Call { expr, args, is_new, .. } = &call.data else {
        return false;
    };
    let f = features_of(cx);
    if cx.opts.unsafe_opt {
        // `expr.expression.name === "hasOwnProperty"` with a missing, nullish or
        // undeclared first argument.
        let receiver = match &expr.data {
            Data::Dot { expr, .. } | Data::Sub { expr, .. } => Some(expr),
            _ => None,
        };
        if receiver.is_some_and(|r| matches!(&r.data, Data::Symbol { name, .. } if name == "hasOwnProperty")) {
            let bad = match args.first() {
                None => true,
                Some(arg) => match crate::eval::evaluate(arg, cx) {
                    Some(Lit::Null | Lit::Undef) => true,
                    Some(_) => false,
                    None => matches!(&arg.data, Data::Symbol { name, kind: SymKind::Ref, .. } if !cx.declared_ref(arg, name)),
                },
            };
            if bad {
                return false;
            }
        }
        if matches!(&expr.data, Data::Symbol { name, kind: SymKind::Ref, .. } if !cx.declared_ref(expr, name) && global_pure_fn(name)) {
            return true;
        }
        if is_pure_builtin_call(cx, call, f) {
            return true;
        }
    } else if cx.opts.builtins_pure && is_pure_builtin_call(cx, call, f) {
        return true;
    }
    *is_new && cx.opts.pure_new
}

/// terser `AST_Dot.is_call_pure` (`unsafe`): a native method of a literal-typed receiver.
pub(crate) fn is_call_pure(dot: &N, cx: &Cx) -> bool {
    if !cx.opts.unsafe_opt {
        return false;
    }
    let Data::Dot { expr, prop, .. } = &dot.data else {
        return false;
    };
    let native = if matches!(expr.data, Data::Array { .. }) {
        "Array"
    } else if crate::eval::is_boolean_expr(expr) {
        "Boolean"
    } else if crate::eval::is_number(expr) {
        "Number"
    } else if matches!(expr.data, Data::RegExp { .. }) {
        "RegExp"
    } else if crate::eval::is_string(expr) {
        "String"
    } else if !crate::eval::may_throw_on_access(dot, cx) {
        "Object"
    } else {
        return false;
    };
    is_pure_native_method(native, prop, features_of(cx))
}

// ----- `unsafe_Function` -----

thread_local! {
    /// The `minify` options of the compressor running now: `unsafe_Function`
    /// compresses the new function's code with them (`new Compressor(compressor.options)`).
    static RAW_OPTIONS: std::cell::RefCell<Option<serde_json::Value>> = const { std::cell::RefCell::new(None) };
}

/// Called by `compress` with its `minify` options.
pub(crate) fn set_raw_options(v: &serde_json::Value) {
    RAW_OPTIONS.with(|o| *o.borrow_mut() = Some(v.clone()));
}

/// terser `def_optimize(AST_Call)` `unsafe_Function`: `Function()` is `function(){}`;
/// `Function("a", "b", "code")` has its code parsed as `n(function(a,b){code})`,
/// compressed with the same options, mangled (`mangle_options()`: `ie8`, `module`)
/// and printed back into the two string arguments.
pub(crate) fn unsafe_function(n: &N, expr: &N, args: &[N], cx: &Cx) -> Option<N> {
    use crate::eval::{atom, string};
    if !cx.opts.unsafe_function {
        return None;
    }
    let Data::Symbol { name, kind: SymKind::Ref, .. } = &expr.data else {
        return None;
    };
    if name != "Function" || cx.declared_ref(expr, name) {
        return None;
    }
    if args.is_empty() {
        let f = atom(n, Data::Func { kind: ast::FuncKind::Expr, name: None, args: Vec::new(), body: Vec::new(), async_: false, generator: false });
        return Some(crate::eval::fold(&f, cx));
    }
    let mut texts = Vec::new();
    for arg in args {
        match &arg.data {
            Data::String { value, units: None, .. } => texts.push(value.clone()),
            _ => return None,
        }
    }
    let (body, params) = texts.split_last()?;
    let code = format!("n(function({}){{{}}})", params.join(","), body);
    // A `JS_Parse_Error` leaves the call alone.
    let ast = parser::parse(&code).ok()?;
    let raw = RAW_OPTIONS.with(|o| o.borrow().clone())?;
    let ast = crate::compress(&ast, &raw);
    // The outer compressor's per-run state is its own again.
    set_raw_options(&raw);
    let mopts = scope::MangleOptions { ie8: cx.opts.ie8, module: cx.opts.module, ..Default::default() };
    let mangled = scope::mangle(&ast, &mopts).ok()?;
    let mut fun = None;
    ast::walk(&ast, &mut |c| {
        if fun.is_none() && matches!(c.data, Data::Func { kind: ast::FuncKind::Expr | ast::FuncKind::Arrow, .. }) {
            fun = Some(Rc::clone(c));
        }
        fun.is_some()
    });
    let fun = fun?;
    let Data::Func { args: fargs, body: fbody, .. } = &fun.data else {
        return None;
    };
    let print = |node: &N| codegen::print_mangled(node, mangled.names.clone(), mangled.privates.clone());
    let names: Vec<String> = fargs.iter().map(print).collect();
    // `AST_BlockStatement.prototype._codegen.call(fun, ..)`, then `/^{|}$/g` removed.
    let block = print(&ast::Node::new(Data::Block { body: fbody.clone() }));
    let inner = block.strip_prefix('{').unwrap_or(&block);
    let inner = inner.strip_suffix('}').unwrap_or(inner);
    let Data::Call { expr: callee, optional, is_new, .. } = &n.data else {
        return None;
    };
    let last = args.last()?;
    let new_args = vec![string(n, names.join(",")), string(last, inner.to_string())];
    // `self.args = [..]; return self`.
    Some(crate::eval::edit(n, Data::Call { expr: Rc::clone(callee), args: new_args, optional: *optional, is_new: *is_new }))
}
