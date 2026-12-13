//! Tokenizer for the terser 5.46.2 parser.
//! Positions are UTF-16 code units, matching JavaScript strings.

use ast::{Comment, Tok};
use std::collections::HashMap;
use std::rc::Rc;

/// Hashes an address (or any `usize`) by one multiply.
#[derive(Default, Clone, Copy)]
pub struct PtrHasher(u64);

impl std::hash::Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_usize(&mut self, v: usize) {
        self.0 = (v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub type PtrMap<V> = HashMap<usize, V, std::hash::BuildHasherDefault<PtrHasher>>;
pub type PtrSet = std::collections::HashSet<usize, std::hash::BuildHasherDefault<PtrHasher>>;

pub struct PErr {
    pub message: String,
    pub line: u32,
    pub col: u32,
    pub pos: u32,
    pub eof: bool,
}

impl PErr {
    pub fn msg(message: impl Into<String>, line: u32, col: u32, pos: u32) -> Self {
        Self {
            message: message.into(),
            line,
            col,
            pos,
            eof: false,
        }
    }
    pub fn eof() -> Self {
        Self {
            message: String::new(),
            line: 0,
            col: 0,
            pos: 0,
            eof: true,
        }
    }
}

#[derive(Clone, Debug)]
pub enum TokVal {
    Undef,
    /// Punctuation, an operator, a keyword or an atom.
    Static(&'static str),
    /// A slice of the source: byte offset and byte length.
    Src(u32, u32),
    Str(Box<str>),
    Num(f64),
}

/// `Number.prototype.toString(10)`, including `e+` for positive exponents.
pub fn js_num_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let neg = n.is_sign_negative();
    let mut buf = ryu::Buffer::new();
    let (digits, exp) = ryu_digits(buf.format_finite(n.abs()));
    let k = digits.len() as i32;
    let nexp = exp + k;
    let body = if k <= nexp && nexp <= 21 {
        let mut s = digits;
        for _ in 0..(nexp - k) {
            s.push('0');
        }
        s
    } else if nexp > 0 && nexp <= 21 {
        let mut s = digits[..nexp as usize].to_string();
        s.push('.');
        s.push_str(&digits[nexp as usize..]);
        s
    } else if nexp > -6 && nexp <= 0 {
        let mut s = String::from("0.");
        for _ in 0..(-nexp) {
            s.push('0');
        }
        s.push_str(&digits);
        s
    } else {
        let mut s = digits[..1].to_string();
        if k > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        let e = nexp - 1;
        s.push('e');
        if e >= 0 {
            s.push('+');
        }
        s.push_str(&e.to_string());
        s
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

/// Significant digits and the power of ten of the last digit (`value = int(digits) * 10^exp`).
fn ryu_digits(raw: &str) -> (String, i32) {
    let (mant, exp_adj) = if let Some(e) = raw.find(['e', 'E']) {
        (&raw[..e], raw[e + 1..].parse::<i32>().unwrap_or(0))
    } else {
        (raw, 0)
    };
    let mut digits = String::new();
    let mut after_dot = 0i32;
    let mut seen_dot = false;
    for c in mant.chars() {
        if c == '.' {
            seen_dot = true;
        } else if c.is_ascii_digit() {
            digits.push(c);
            if seen_dot {
                after_dot += 1;
            }
        }
    }
    if digits.is_empty() {
        return ("0".into(), 0);
    }
    let mut exp = exp_adj - after_dot;
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
        exp += 1;
    }
    while digits.starts_with('0') && digits.len() > 1 {
        digits.remove(0);
    }
    (digits, exp)
}

#[derive(Clone, Copy)]
struct JsCh {
    units: [u16; 2],
    len: u8,
}

impl JsCh {
    fn empty() -> Self {
        Self {
            units: [0, 0],
            len: 0,
        }
    }
    fn one(u: u16) -> Self {
        Self {
            units: [u, 0],
            len: 1,
        }
    }
    fn two(a: u16, b: u16) -> Self {
        Self {
            units: [a, b],
            len: 2,
        }
    }
    fn is_empty(self) -> bool {
        self.len == 0
    }
    fn code0(self) -> Option<u16> {
        if self.len == 0 {
            None
        } else {
            Some(self.units[0])
        }
    }
    fn slice(self) -> [u16; 2] {
        self.units
    }
    fn as_string(self) -> String {
        String::from_utf16_lossy(&self.units[..self.len as usize])
    }
    fn eq(self, s: &str) -> bool {
        s.encode_utf16()
            .eq(self.units[..self.len as usize].iter().copied())
    }
    fn is_u(self, u: u16) -> bool {
        self.len == 1 && self.units[0] == u
    }
    fn le_tilde(self) -> bool {
        self.len == 1 && self.units[0] <= 0x7e && self.units[0] != 0
    }
}

fn is_high(u: u16) -> bool {
    (0xd800..=0xdbff).contains(&u)
}
fn is_low(u: u16) -> bool {
    (0xdc00..=0xdfff).contains(&u)
}

/// The character of `ch`, U+FFFD for a lone surrogate; `None` when it is empty or two
/// units that are not a pair.
fn jsch_char(ch: &JsCh) -> Option<char> {
    match ch.len {
        0 => None,
        1 => Some(char::from_u32(ch.units[0] as u32).unwrap_or('\u{fffd}')),
        _ if is_high(ch.units[0]) && is_low(ch.units[1]) => char::from_u32(
            0x10000 + ((ch.units[0] as u32 - 0xd800) << 10) + (ch.units[1] as u32 - 0xdc00),
        ),
        _ => None,
    }
}

/// `is_identifier_start(ch)`: terser's Unicode 8.0 `ID_Start` (with `$` and `_`).
fn is_identifier_start(ch: &JsCh) -> bool {
    jsch_char(ch).is_some_and(ast::unicode::is_identifier_start)
}
/// `is_identifier_char(ch)`: terser's Unicode 8.0 `ID_Continue` (with `$`, ZWNJ and ZWJ).
fn is_identifier_char(ch: &JsCh) -> bool {
    jsch_char(ch).is_some_and(ast::unicode::is_identifier_char)
}

/// `/^0x[0-9a-f]+$/i`.
fn is_hex_literal(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 2 && b[0] == b'0' && (b[1] | 0x20) == b'x' && b[2..].iter().all(u8::is_ascii_hexdigit)
}
/// `/^0[0-7]+$/`.
fn is_legacy_octal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 1 && b[0] == b'0' && b[1..].iter().all(|c| (b'0'..=b'7').contains(c))
}
/// `/^0o[0-7]+$/i`.
fn is_octal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 2
        && b[0] == b'0'
        && (b[1] | 0x20) == b'o'
        && b[2..].iter().all(|c| (b'0'..=b'7').contains(c))
}
/// `/^0b[01]+$/i`.
fn is_binary_literal(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 2
        && b[0] == b'0'
        && (b[1] | 0x20) == b'b'
        && b[2..].iter().all(|c| matches!(c, b'0' | b'1'))
}
/// `/^\d*\.?\d*(?:e[+-]?\d*(?:\d\.?|\.?\d)\d*)?$/i` on an ASCII string (`read_num` only
/// takes ASCII characters): digits with at most one dot, then optionally `e`, a sign, and
/// digits with at most one dot of which at least one is a digit.
fn is_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    debug_assert!(b.is_ascii());
    let digits_one_dot = |part: &[u8]| {
        part.iter().all(|c| c.is_ascii_digit() || *c == b'.')
            && part.iter().filter(|c| **c == b'.').count() <= 1
    };
    let (mantissa, exp) = match b.iter().position(|c| (c | 0x20) == b'e') {
        Some(e) => (&b[..e], Some(&b[e + 1..])),
        None => (b, None),
    };
    if !digits_one_dot(mantissa) {
        return false;
    }
    let Some(exp) = exp else { return true };
    let exp = match exp.first() {
        Some(b'+' | b'-') => &exp[1..],
        _ => exp,
    };
    digits_one_dot(exp) && exp.iter().any(u8::is_ascii_digit)
}
/// `/^(0[xob])?[0-9a-f]+n$/i`.
fn is_bigint_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let Some((n, body)) = b.split_last() else {
        return false;
    };
    if (n | 0x20) != b'n' {
        return false;
    }
    let hex = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_hexdigit);
    hex(body)
        || (body.len() > 2
            && body[0] == b'0'
            && matches!(body[1] | 0x20, b'x' | b'o' | b'b')
            && hex(&body[2..]))
}

fn parse_int_f64(s: &str, radix: u32) -> f64 {
    let mut v = 0.0f64;
    for c in s.chars() {
        let d = c.to_digit(radix).unwrap_or(0) as f64;
        v = v * (radix as f64) + d;
    }
    v
}

fn parse_float_js(num: &str) -> f64 {
    let b = num.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut saw = i > start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        saw |= i > ds;
    }
    if !saw {
        return f64::NAN;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let epos = i;
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == ds {
            i = epos;
        }
    }
    num[..i].parse::<f64>().unwrap_or(f64::NAN)
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '\t'
                | '\n'
                | '\r'
                | '\u{000b}'
                | '\u{000c}'
                | '\u{00a0}'
                | '\u{feff}'
                | '\u{2028}'
                | '\u{2029}'
        ) || c.is_whitespace()
    })
}

fn to_number_full(s: &str) -> Option<f64> {
    let t = js_trim(s);
    if t.is_empty() {
        return Some(0.0);
    }
    if t == "Infinity" || t == "+Infinity" {
        return Some(f64::INFINITY);
    }
    if t == "-Infinity" {
        return Some(f64::NEG_INFINITY);
    }
    let (sign, rest) = if let Some(r) = t.strip_prefix('+') {
        (1.0, r)
    } else if let Some(r) = t.strip_prefix('-') {
        (-1.0, r)
    } else {
        (1.0, t)
    };
    if rest.is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let v = if let Some(h) = lower.strip_prefix("0x") {
        if h.is_empty() || !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        parse_int_f64(h, 16)
    } else if let Some(h) = lower.strip_prefix("0b") {
        if h.is_empty() || !h.chars().all(|c| c == '0' || c == '1') {
            return None;
        }
        parse_int_f64(h, 2)
    } else if let Some(h) = lower.strip_prefix("0o") {
        if h.is_empty() || !h.chars().all(|c| ('0'..='7').contains(&c)) {
            return None;
        }
        parse_int_f64(h, 8)
    } else if rest.is_ascii() && is_decimal_literal(rest) {
        // The decimal regex accepts some strings Number() rejects (exponent with a dot).
        // Require the whole string to be a StrDecimalLiteral.
        if !js_decimal_literal(rest) {
            return None;
        }
        rest.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        return None;
    };
    Some(if sign < 0.0 { -v } else { v })
}

fn js_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut saw = i > start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        saw |= i > ds;
    }
    if !saw {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == ds {
            return false;
        }
    }
    i == b.len()
}

/// terser `parse_js_number`, on the ASCII string `read_num` makes.
fn parse_js_number(num: &str, allow_e: bool) -> Option<f64> {
    if !allow_e && num.contains('e') {
        return None;
    }
    if is_hex_literal(num) {
        return Some(parse_int_f64(&num[2..], 16));
    } else if is_legacy_octal_literal(num) {
        return Some(parse_int_f64(&num[1..], 8));
    } else if is_octal_literal(num) {
        return Some(parse_int_f64(&num[2..], 8));
    } else if is_binary_literal(num) {
        return Some(parse_int_f64(&num[2..], 2));
    } else if is_decimal_literal(num) {
        return Some(parse_float_js(num));
    } else {
        let val = parse_float_js(num);
        if let Some(n) = to_number_full(num) {
            let eq = if val.is_nan() || n.is_nan() {
                false
            } else {
                val == n
            };
            if eq {
                return Some(val);
            }
        }
        None
    }
}

fn is_ws(ch: &JsCh) -> bool {
    match ch.code0() {
        Some(
            0x20 | 0xa0 | 0x0a | 0x0d | 0x09 | 0x0c | 0x0b | 0x200b | 0x2000 | 0x2001 | 0x2002
            | 0x2003 | 0x2004 | 0x2005 | 0x2006 | 0x2007 | 0x2008 | 0x2009 | 0x200a | 0x2028
            | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff,
        ) => ch.len == 1,
        _ => false,
    }
}
fn is_nl(ch: &JsCh) -> bool {
    ch.len == 1 && matches!(ch.code0(), Some(0x0a | 0x0d | 0x2028 | 0x2029))
}
fn is_keyword(w: &str) -> bool {
    matches!(
        w.as_bytes(),
        b"break"
            | b"case"
            | b"catch"
            | b"class"
            | b"const"
            | b"continue"
            | b"debugger"
            | b"default"
            | b"delete"
            | b"do"
            | b"else"
            | b"export"
            | b"extends"
            | b"finally"
            | b"for"
            | b"function"
            | b"if"
            | b"in"
            | b"instanceof"
            | b"let"
            | b"new"
            | b"return"
            | b"switch"
            | b"throw"
            | b"try"
            | b"typeof"
            | b"var"
            | b"void"
            | b"while"
            | b"with"
    )
}
fn is_keyword_atom(w: &str) -> bool {
    matches!(w.as_bytes(), b"false" | b"null" | b"true")
}
pub fn is_reserved(w: &str) -> bool {
    is_keyword(w) || is_keyword_atom(w) || matches!(w, "enum" | "import" | "super" | "this")
}
fn is_kw_before_expr(w: &str) -> bool {
    matches!(
        w.as_bytes(),
        b"return" | b"new" | b"delete" | b"throw" | b"else" | b"case" | b"yield" | b"await"
    )
}
fn is_operator_word(w: &str) -> bool {
    matches!(
        w.as_bytes(),
        b"in"
            | b"instanceof"
            | b"typeof"
            | b"new"
            | b"void"
            | b"delete"
            | b"++"
            | b"--"
            | b"+"
            | b"-"
            | b"!"
            | b"~"
            | b"&"
            | b"|"
            | b"^"
            | b"*"
            | b"**"
            | b"/"
            | b"%"
            | b">>"
            | b"<<"
            | b">>>"
            | b"<"
            | b">"
            | b"<="
            | b">="
            | b"=="
            | b"==="
            | b"!="
            | b"!=="
            | b"?"
            | b"="
            | b"+="
            | b"-="
            | b"||="
            | b"&&="
            | b"??="
            | b"/="
            | b"*="
            | b"**="
            | b"%="
            | b">>="
            | b"<<="
            | b">>>="
            | b"|="
            | b"^="
            | b"&="
            | b"&&"
            | b"??"
            | b"||"
    )
}
fn is_unary_postfix(w: &str) -> bool {
    matches!(w.as_bytes(), b"--" | b"++")
}
fn is_punc_before_expr(w: &str) -> bool {
    matches!(w.as_bytes(), b"[" | b"{" | b"(" | b"," | b";" | b":")
}

/// terser's token `type`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum TT {
    Name,
    Punc,
    Operator,
    Keyword,
    Atom,
    Num,
    BigInt,
    Str,
    Regexp,
    PrivateName,
    Arrow,
    Expand,
    TemplateHead,
    TemplateCont,
    Eof,
}

impl TT {
    pub fn name(self) -> &'static str {
        match self {
            TT::Name => "name",
            TT::Punc => "punc",
            TT::Operator => "operator",
            TT::Keyword => "keyword",
            TT::Atom => "atom",
            TT::Num => "num",
            TT::BigInt => "big_int",
            TT::Str => "string",
            TT::Regexp => "regexp",
            TT::PrivateName => "privatename",
            TT::Arrow => "arrow",
            TT::Expand => "expand",
            TT::TemplateHead => "template_head",
            TT::TemplateCont => "template_cont",
            TT::Eof => "eof",
        }
    }
}

/// The punctuation, operator, keyword and atom spellings, as `'static` strings.
fn static_word(w: &[u8]) -> Option<&'static str> {
    Some(match w {
        b"[" => "[",
        b"]" => "]",
        b"{" => "{",
        b"}" => "}",
        b"(" => "(",
        b")" => ")",
        b"," => ",",
        b";" => ";",
        b":" => ":",
        b"." => ".",
        b"?." => "?.",
        b"..." => "...",
        b"=>" => "=>",
        b"in" => "in",
        b"instanceof" => "instanceof",
        b"typeof" => "typeof",
        b"new" => "new",
        b"void" => "void",
        b"delete" => "delete",
        b"++" => "++",
        b"--" => "--",
        b"+" => "+",
        b"-" => "-",
        b"!" => "!",
        b"~" => "~",
        b"&" => "&",
        b"|" => "|",
        b"^" => "^",
        b"*" => "*",
        b"**" => "**",
        b"/" => "/",
        b"%" => "%",
        b">>" => ">>",
        b"<<" => "<<",
        b">>>" => ">>>",
        b"<" => "<",
        b">" => ">",
        b"<=" => "<=",
        b">=" => ">=",
        b"==" => "==",
        b"===" => "===",
        b"!=" => "!=",
        b"!==" => "!==",
        b"?" => "?",
        b"=" => "=",
        b"+=" => "+=",
        b"-=" => "-=",
        b"||=" => "||=",
        b"&&=" => "&&=",
        b"??=" => "??=",
        b"/=" => "/=",
        b"*=" => "*=",
        b"**=" => "**=",
        b"%=" => "%=",
        b">>=" => ">>=",
        b"<<=" => "<<=",
        b">>>=" => ">>>=",
        b"|=" => "|=",
        b"^=" => "^=",
        b"&=" => "&=",
        b"&&" => "&&",
        b"??" => "??",
        b"||" => "||",
        b"break" => "break",
        b"case" => "case",
        b"catch" => "catch",
        b"class" => "class",
        b"const" => "const",
        b"continue" => "continue",
        b"debugger" => "debugger",
        b"default" => "default",
        b"do" => "do",
        b"else" => "else",
        b"export" => "export",
        b"extends" => "extends",
        b"finally" => "finally",
        b"for" => "for",
        b"function" => "function",
        b"if" => "if",
        b"let" => "let",
        b"return" => "return",
        b"switch" => "switch",
        b"throw" => "throw",
        b"try" => "try",
        b"var" => "var",
        b"while" => "while",
        b"with" => "with",
        b"false" => "false",
        b"null" => "null",
        b"true" => "true",
        _ => return None,
    })
}

/// `read_word`'s token type for a word that does not follow a dot, with the word as a
/// `'static` string; `None` for a plain name.
fn classify_word(w: &[u8]) -> Option<(TT, &'static str)> {
    // By length first: a word is compared with the few keywords of its length.
    Some(match w.len() {
        2 => match w {
            b"do" => (TT::Keyword, "do"),
            b"if" => (TT::Keyword, "if"),
            b"in" => (TT::Operator, "in"),
            _ => return None,
        },
        3 => match w {
            b"for" => (TT::Keyword, "for"),
            b"let" => (TT::Keyword, "let"),
            b"new" => (TT::Operator, "new"),
            b"try" => (TT::Keyword, "try"),
            b"var" => (TT::Keyword, "var"),
            _ => return None,
        },
        4 => match w {
            b"case" => (TT::Keyword, "case"),
            b"else" => (TT::Keyword, "else"),
            b"null" => (TT::Atom, "null"),
            b"true" => (TT::Atom, "true"),
            b"void" => (TT::Operator, "void"),
            b"with" => (TT::Keyword, "with"),
            _ => return None,
        },
        5 => match w {
            b"break" => (TT::Keyword, "break"),
            b"catch" => (TT::Keyword, "catch"),
            b"class" => (TT::Keyword, "class"),
            b"const" => (TT::Keyword, "const"),
            b"false" => (TT::Atom, "false"),
            b"throw" => (TT::Keyword, "throw"),
            b"while" => (TT::Keyword, "while"),
            _ => return None,
        },
        6 => match w {
            b"delete" => (TT::Operator, "delete"),
            b"export" => (TT::Keyword, "export"),
            b"return" => (TT::Keyword, "return"),
            b"switch" => (TT::Keyword, "switch"),
            b"typeof" => (TT::Operator, "typeof"),
            _ => return None,
        },
        7 => match w {
            b"default" => (TT::Keyword, "default"),
            b"extends" => (TT::Keyword, "extends"),
            b"finally" => (TT::Keyword, "finally"),
            _ => return None,
        },
        8 => match w {
            b"continue" => (TT::Keyword, "continue"),
            b"debugger" => (TT::Keyword, "debugger"),
            b"function" => (TT::Keyword, "function"),
            _ => return None,
        },
        10 => match w {
            b"instanceof" => (TT::Operator, "instanceof"),
            _ => return None,
        },
        _ => return None,
    })
}

const fn ascii_classes() -> [u8; 128] {
    let mut t = [0u8; 128];
    let mut c = 0;
    while c < 128 {
        let b = c as u8;
        if b.is_ascii_alphanumeric() || b == b'$' || b == b'_' {
            t[c] |= C_ID;
        }
        if b == b'"' || b == b'\'' || b == b'\\' || b == b'\n' || b == b'\r' {
            t[c] |= C_STR;
        }
        if b == b'`' || b == b'$' || b == b'\\' || b == b'\n' || b == b'\r' {
            t[c] |= C_TPL;
        }
        c += 1;
    }
    t
}
/// An ASCII identifier character.
const C_ID: u8 = 1;
/// A character that may end a run of plain string characters: a quote, `\`, CR or LF.
const C_STR: u8 = 2;
/// A character that ends a run of plain template characters: a backquote, `$`, `\`, CR or LF.
const C_TPL: u8 = 4;
static ASCII_CLASS: [u8; 128] = ascii_classes();

/// The number of units at the start of `text` that a string quoted with `quote` holds as
/// they are: up to the quote, an escape, a line terminator or a surrogate.
fn plain_string_run(text: &[u16], quote: u16) -> usize {
    for (i, &u) in text.iter().enumerate() {
        if u < 0x80 {
            if ASCII_CLASS[u as usize] & C_STR != 0
                && (u == quote || u == b'\\' as u16 || u == 0x0a || u == 0x0d)
            {
                return i;
            }
        } else if (0xd800..=0xdfff).contains(&u) || u == 0x2028 || u == 0x2029 {
            return i;
        }
    }
    text.len()
}

fn is_ascii_id_start(u: u16) -> bool {
    u < 0x80 && ((u as u8).is_ascii_alphabetic() || u == b'$' as u16 || u == b'_' as u16)
}
fn is_ascii_id_char(u: u16) -> bool {
    u < 0x80 && ASCII_CLASS[u as usize] & C_ID != 0
}
fn is_ws_unit(u: u16) -> bool {
    matches!(
        u,
        0x20 | 0xa0 | 0x0a | 0x0d | 0x09 | 0x0c | 0x0b | 0x200b | 0x2000
            ..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}
fn is_nl_unit(u: u16) -> bool {
    matches!(u, 0x0a | 0x0d | 0x2028 | 0x2029)
}

/// A slice of the source as a string (lone surrogates become U+FFFD).
fn units_string(units: &[u16]) -> String {
    if units.iter().all(|&u| u < 0x80) {
        let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
        String::from_utf8(bytes).unwrap_or_default()
    } else {
        String::from_utf16_lossy(units)
    }
}

/// `Tokenizer::pos_blocks` has one entry for `1 << POS_SHIFT` source positions: a sixteenth
/// of the memory of an entry per position, for a look at the one or two tokens of a block.
const POS_SHIFT: u32 = 4;

pub struct LiveTok {
    pub value: TokVal,
    pub pos: u32,
    pub line: u32,
    pub col: u32,
    pub comments_before: u32,
    pub comments_after: u32,
    pub ty: TT,
    pub nlb: bool,
    pub template_end: bool,
    pub quote: Option<char>,
    /// The last `ast::Tok` made of this token ([`Tokenizer::tok_rc`]).
    snap: Option<Rc<Tok>>,
    /// [`Tokenizer::epoch`] when `snap` was last known to be up to date; 0 once the token's
    /// `nlb` or one of its lists was replaced since.
    snap_epoch: u32,
}

pub struct Tokenizer<'a> {
    src: &'a str,
    filename: String,
    text: Vec<u16>,
    /// For each non-ASCII character of the source, the UTF-16 position after it and the
    /// number of bytes by which byte offsets are ahead of UTF-16 positions from there on.
    nonascii: Vec<(u32, u32)>,
    /// The entries of `nonascii` at or before the last position asked for.
    na_cursor: usize,
    /// The positions `na_lo..na_hi` are `na_delta` bytes further in the source: the stretch
    /// between two non-ASCII characters that was asked for last.
    na_lo: usize,
    na_hi: usize,
    na_delta: usize,
    pub pos: usize,
    tokpos: usize,
    line: u32,
    pub tok_line: u32,
    col: u32,
    pub tok_col: u32,
    newline_before: bool,
    regex_allowed: bool,
    brace_counter: i32,
    template_braces: Vec<i32>,
    comments_before: u32,
    directives: HashMap<String, i32>,
    /// `directives["use strict"]`.
    use_strict: i32,
    directive_stack: Vec<Vec<String>>,
    prev_was_dot: bool,
    previous_token: Option<usize>,
    /// terser `LATEST_RAW`, as a range of the source.
    latest_raw: (usize, usize),
    pub template_raws: PtrMap<String>,
    /// Cooked string contents that contain lone surrogates, by token.
    units: PtrMap<Vec<u16>>,
    pub tokens: Vec<LiveTok>,
    /// The comment lists (JS arrays, shared between tokens); a list's identity is its index
    /// here. Nearly all stay empty: the entry is 0, or one more than the list's place in
    /// `comment_lists`.
    list_slot: Vec<u32>,
    comment_lists: Vec<Vec<Comment>>,
    /// [`Tokenizer::epoch`] when each of `comment_lists` was last handed out to be changed.
    list_epoch: Vec<u32>,
    /// For each block of `1 << POS_SHIFT` source positions, the first token that starts in
    /// it, plus one; 0 for none. Tokens are made in the order of their positions.
    pos_blocks: Vec<u32>,
    /// Counts the changes to comment lists and to the tokens' `nlb` and lists: a snapshot
    /// checked in this epoch is still up to date.
    epoch: u32,
    /// Snapshots that [`Tokenizer::tok_rc`] replaced, with their token.
    stale: Vec<(Rc<Tok>, usize)>,
    list_ids: Vec<u32>,
    html5_comments: bool,
    shebang: bool,
}

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str, html5_comments: bool, shebang: bool) -> Self {
        Self::new_with_filename(src, html5_comments, shebang, "0")
    }

    pub fn new_with_filename(
        src: &'a str,
        html5_comments: bool,
        shebang: bool,
        filename: &str,
    ) -> Self {
        let bytes = src.as_bytes();
        let mut text: Vec<u16> = Vec::with_capacity(bytes.len());
        let mut nonascii = Vec::new();
        let mut i = 0;
        let mut delta = 0u32;
        while i < bytes.len() {
            let mut run = 0;
            for chunk in bytes[i..].chunks(64) {
                if chunk.is_ascii() {
                    run += chunk.len();
                } else {
                    run += chunk.iter().position(|&b| b >= 0x80).unwrap_or(0);
                    break;
                }
            }
            text.extend(bytes[i..i + run].iter().map(|&b| u16::from(b)));
            i += run;
            if let Some(ch) = src[i..].chars().next() {
                let mut buf = [0u16; 2];
                let units = ch.encode_utf16(&mut buf);
                text.extend_from_slice(units);
                delta += (ch.len_utf8() - units.len()) as u32;
                nonascii.push((text.len() as u32, delta));
                i += ch.len_utf8();
            }
        }
        let n = text.len();
        let na_hi = nonascii
            .first()
            .map_or(usize::MAX, |e: &(u32, u32)| e.0 as usize);
        let mut tz = Self {
            src,
            filename: filename.to_owned(),
            text,
            nonascii,
            na_cursor: 0,
            na_lo: 0,
            na_hi,
            na_delta: 0,
            pos: 0,
            tokpos: 0,
            line: 1,
            tok_line: 0,
            col: 0,
            tok_col: 0,
            newline_before: false,
            regex_allowed: false,
            brace_counter: 0,
            template_braces: Vec::new(),
            comments_before: 0,
            directives: HashMap::new(),
            use_strict: 0,
            directive_stack: Vec::new(),
            prev_was_dot: false,
            previous_token: None,
            latest_raw: (0, 0),
            template_raws: PtrMap::default(),
            units: PtrMap::default(),
            tokens: Vec::with_capacity(n / 8 + 16),
            list_slot: Vec::with_capacity(n / 8 + 16),
            comment_lists: Vec::new(),
            list_epoch: Vec::new(),
            pos_blocks: vec![0; (n >> POS_SHIFT) + 2],
            epoch: 1,
            stale: Vec::new(),
            list_ids: Vec::new(),
            html5_comments,
            shebang,
        };
        tz.comments_before = tz.fresh_list();
        tz
    }

    /// The byte offset in the source of the UTF-16 position `pos` (a character boundary).
    #[inline]
    fn byte_of(&mut self, pos: usize) -> usize {
        if pos >= self.na_lo && pos < self.na_hi {
            return pos + self.na_delta;
        }
        self.byte_of_far(pos)
    }

    fn byte_of_far(&mut self, pos: usize) -> usize {
        let mut c = self.na_cursor;
        if c > 0 && self.nonascii[c - 1].0 as usize > pos {
            c = self.nonascii.partition_point(|e| e.0 as usize <= pos);
        } else {
            while c < self.nonascii.len() && self.nonascii[c].0 as usize <= pos {
                c += 1;
            }
        }
        self.na_cursor = c;
        (self.na_lo, self.na_delta) = if c == 0 {
            (0, 0)
        } else {
            (
                self.nonascii[c - 1].0 as usize,
                self.nonascii[c - 1].1 as usize,
            )
        };
        self.na_hi = self.nonascii.get(c).map_or(usize::MAX, |e| e.0 as usize);
        pos + self.na_delta
    }

    /// The source between two UTF-16 positions (character boundaries): what `units_string`
    /// makes of those units, copied instead of converted back.
    fn src_string(&mut self, start: usize, end: usize) -> String {
        let a = self.byte_of(start);
        let b = self.byte_of(end);
        self.src[a..b].to_string()
    }

    /// The source between two UTF-16 positions as a token value.
    fn src_val(&mut self, start: usize, end: usize) -> TokVal {
        let a = self.byte_of(start);
        let b = self.byte_of(end);
        TokVal::Src(a as u32, (b - a) as u32)
    }

    fn val_of<'t>(&'t self, value: &'t TokVal) -> Option<&'t str> {
        match value {
            TokVal::Static(s) => Some(s),
            TokVal::Src(at, len) => Some(
                self.src
                    .get(*at as usize..(*at + *len) as usize)
                    .unwrap_or(""),
            ),
            TokVal::Str(s) => Some(s),
            TokVal::Undef | TokVal::Num(_) => None,
        }
    }

    fn fresh_list(&mut self) -> u32 {
        self.list_slot.push(0);
        (self.list_slot.len() - 1) as u32
    }

    /// The comments of list `id`.
    #[inline]
    fn list(&self, id: u32) -> &[Comment] {
        match self.list_slot[id as usize] {
            0 => &[],
            slot => &self.comment_lists[slot as usize - 1],
        }
    }

    /// List `id`, to change it.
    fn list_mut(&mut self, id: u32) -> &mut Vec<Comment> {
        let slot = &mut self.list_slot[id as usize];
        if *slot == 0 {
            self.comment_lists.push(Vec::new());
            self.list_epoch.push(0);
            self.list_ids.push(ast::next_comment_id());
            *slot = self.comment_lists.len() as u32;
        }
        self.list_epoch[*slot as usize - 1] = self.epoch;
        &mut self.comment_lists[*slot as usize - 1]
    }

    #[inline]
    fn copy_list(list: &[Comment]) -> ast::Comments {
        if list.is_empty() {
            ast::Comments::default()
        } else {
            list.to_vec().into()
        }
    }

    fn list_id(&self, list: u32) -> u32 {
        match self.list_slot[list as usize] {
            0 => 0,
            slot => self.list_ids[slot as usize - 1],
        }
    }

    /// The token as an `ast::Tok`, with its comments as they are now.
    pub fn materialize(&self, idx: usize) -> Tok {
        let t = &self.tokens[idx];
        Tok {
            file: self.filename.clone(),
            line: t.line,
            col: t.col,
            pos: t.pos,
            method_key: None,
            omit_mapping: false,
            source_name: matches!(t.ty, TT::Name | TT::PrivateName)
                .then(|| self.val_of(&t.value).map(str::to_owned))
                .flatten(),
            nlb: t.nlb,
            comments_before: Self::copy_list(self.list(t.comments_before)),
            comments_id: self.list_id(t.comments_before),
            comments_after: Self::copy_list(self.list(t.comments_after)),
            comments_after_id: self.list_id(t.comments_after),
        }
    }

    /// Whether `snap` is what [`Tokenizer::materialize`] would make of the token now.
    /// Whether nothing a snapshot of `t` shows was touched since it was last checked: then it
    /// is up to date without a look at it. (`snap_valid` may still hold when this does not.)
    #[inline]
    fn snap_untouched(&self, t: &LiveTok) -> bool {
        let since = |list: u32| match self.list_slot[list as usize] {
            0 => 0,
            slot => self.list_epoch[slot as usize - 1],
        };
        t.snap_epoch != 0
            && since(t.comments_before) <= t.snap_epoch
            && since(t.comments_after) <= t.snap_epoch
    }

    fn snap_valid(&self, t: &LiveTok, snap: &Tok) -> bool {
        // Nearly always: no comment on either side, now or then.
        if self.list_slot[t.comments_before as usize] == 0
            && self.list_slot[t.comments_after as usize] == 0
        {
            return snap.nlb == t.nlb
                && snap.comments_id == self.list_id(t.comments_before)
                && snap.comments_after_id == self.list_id(t.comments_after)
                && snap.comments_before.is_empty()
                && snap.comments_after.is_empty();
        }
        let same = |list: u32, id: u32, had: &[Comment]| {
            let now = self.list(list);
            id == self.list_id(list)
                && now.len() == had.len()
                && now.first().map(|c| c.nlb) == had.first().map(|c| c.nlb)
        };
        snap.nlb == t.nlb
            && same(t.comments_before, snap.comments_id, &snap.comments_before)
            && same(
                t.comments_after,
                snap.comments_after_id,
                &snap.comments_after,
            )
    }

    /// [`Tokenizer::materialize`], shared: the nodes that start or end at a token hold one
    /// `ast::Tok` for as long as the token and its comment lists do not change.
    pub fn tok_rc(&mut self, idx: usize) -> Rc<Tok> {
        let t = &self.tokens[idx];
        if let Some(snap) = &t.snap {
            if t.snap_epoch == self.epoch {
                return Rc::clone(snap);
            }
            if self.snap_untouched(t) || self.snap_valid(t, snap) {
                let snap = Rc::clone(snap);
                self.tokens[idx].snap_epoch = self.epoch;
                return snap;
            }
        }
        let rc = Rc::new(self.materialize(idx));
        let t = &mut self.tokens[idx];
        t.snap_epoch = self.epoch;
        if let Some(old) = t.snap.replace(Rc::clone(&rc)) {
            self.stale.push((old, idx));
        }
        rc
    }

    /// The snapshots that nodes hold and that no longer show their token as the table holds
    /// it, by address, with the token a node holding one should show (the first token at its
    /// position); and the sorted source positions of those tokens.
    pub fn stale_snaps(&self) -> (PtrMap<usize>, Vec<u32>) {
        let mut out = PtrMap::default();
        let mut at = Vec::new();
        for (old, idx) in &self.stale {
            // One count is the `stale` list's own.
            if Rc::strong_count(old) > 1 {
                let pos = self.tokens[*idx].pos;
                out.insert(
                    Rc::as_ptr(old) as usize,
                    self.index_of_pos(pos).unwrap_or(*idx),
                );
                at.push(pos);
            }
        }
        // The first token at the position of the one in hand: tokens are in position order.
        let mut target = 0;
        for (idx, t) in self.tokens.iter().enumerate() {
            if idx == 0 || self.tokens[idx - 1].pos != t.pos {
                target = idx;
            }
            let Some(snap) = &t.snap else { continue };
            if Rc::strong_count(snap) == 1 {
                continue;
            }
            debug_assert!(!self.snap_untouched(t) || self.snap_valid(t, snap));
            if target != idx || !(self.snap_untouched(t) || self.snap_valid(t, snap)) {
                out.insert(Rc::as_ptr(snap) as usize, target);
                at.push(t.pos);
            }
        }
        at.sort_unstable();
        at.dedup();
        (out, at)
    }

    pub fn units_of(&self, idx: usize) -> Option<Vec<u16>> {
        if self.units.is_empty() {
            return None;
        }
        self.units.get(&idx).cloned()
    }

    /// terser `LATEST_RAW`.
    pub fn latest_raw(&self) -> String {
        units_string(&self.text[self.latest_raw.0..self.latest_raw.1])
    }
    pub fn latest_raw_has_backslash(&self) -> bool {
        self.text[self.latest_raw.0..self.latest_raw.1].contains(&(b'\\' as u16))
    }

    /// JavaScript string concatenation (`+`) of the token value.
    pub fn val_str(&self, idx: usize) -> String {
        match &self.tokens[idx].value {
            TokVal::Undef => "undefined".to_string(),
            TokVal::Num(n) => js_num_to_string(*n),
            other => self.val_of(other).unwrap_or("").to_string(),
        }
    }
    pub fn ty(&self, idx: usize) -> &'static str {
        self.tokens[idx].ty.name()
    }
    pub fn kind(&self, idx: usize) -> TT {
        self.tokens[idx].ty
    }
    /// The token's value when it is punctuation, an operator, a keyword or an atom.
    pub fn static_val(&self, idx: usize) -> Option<&'static str> {
        match self.tokens[idx].value {
            TokVal::Static(s) => Some(s),
            _ => None,
        }
    }
    pub fn str_val(&self, idx: usize) -> Option<&str> {
        self.val_of(&self.tokens[idx].value)
    }
    /// Whether the token's value is the string `v`.
    #[inline(always)]
    pub fn val_is(&self, idx: usize, v: &str) -> bool {
        match &self.tokens[idx].value {
            TokVal::Static(s) => *s == v,
            TokVal::Src(at, len) => {
                *len as usize == v.len()
                    && self.src.as_bytes().get(*at as usize..(*at + *len) as usize)
                        == Some(v.as_bytes())
            }
            TokVal::Str(s) => **s == *v,
            TokVal::Undef | TokVal::Num(_) => false,
        }
    }
    pub fn nlb(&self, idx: usize) -> bool {
        self.tokens[idx].nlb
    }
    /// `S.tokpos` of terser's tokenizer: where the token last read starts (a peeked token
    /// counts). Every `croak` that names a token's line and column reports this position.
    pub fn tokpos(&self) -> u32 {
        self.tokpos as u32
    }
    /// `S.tokline`, `S.tokcol`, `S.tokpos`: where the token last read starts. terser's `croak`
    /// without a position of its own reports this, which is the peeked token while one is held.
    pub fn last_tok(&self) -> (u32, u32, u32) {
        (self.tok_line, self.tok_col, self.tokpos as u32)
    }
    pub fn tok_pos(&self, idx: usize) -> u32 {
        self.tokens[idx].pos
    }
    pub fn line_col(&self, idx: usize) -> (u32, u32) {
        let t = &self.tokens[idx];
        (t.line, t.col)
    }
    pub fn template_end(&self, idx: usize) -> bool {
        self.tokens[idx].template_end
    }
    pub fn quote(&self, idx: usize) -> Option<char> {
        self.tokens[idx].quote
    }
    pub fn num_val(&self, idx: usize) -> Option<f64> {
        match self.tokens[idx].value {
            TokVal::Num(n) => Some(n),
            _ => None,
        }
    }

    pub fn has_newline_before(&self, idx: usize) -> bool {
        let t = &self.tokens[idx];
        if t.nlb {
            return true;
        }
        self.list(t.comments_before).iter().any(|c| c.nlb)
    }

    fn full_char_at(&self, pos: usize) -> JsCh {
        if pos >= self.text.len() {
            return JsCh::empty();
        }
        let u = self.text[pos];
        if is_high(u) {
            if pos + 1 < self.text.len() && is_low(self.text[pos + 1]) {
                return JsCh::two(u, self.text[pos + 1]);
            }
        } else if is_low(u) && pos > 0 && is_high(self.text[pos - 1]) {
            return JsCh::two(self.text[pos - 1], u);
        }
        JsCh::one(u)
    }

    fn peek_ch(&self) -> JsCh {
        self.full_char_at(self.pos)
    }

    /// The unit at the tokenizer's position, 0 at the end of the input. Only for comparing
    /// with ASCII characters.
    fn peek_unit(&self) -> u16 {
        self.text.get(self.pos).copied().unwrap_or(0)
    }

    /// `next()` for a character known to be ASCII and not a line terminator.
    fn bump_ascii(&mut self) {
        self.pos += 1;
        self.col += 1;
    }

    fn next_ch(&mut self, signal_eof: bool, in_string: bool) -> Result<JsCh, PErr> {
        let ch = self.full_char_at(self.pos);
        self.pos += 1;
        if signal_eof && ch.is_empty() {
            return Err(PErr::eof());
        }
        if is_nl(&ch) {
            self.newline_before = self.newline_before || !in_string;
            self.line += 1;
            self.col = 0;
            if ch.is_u(b'\r' as u16) && self.peek_ch().is_u(b'\n' as u16) {
                self.pos += 1;
                return Ok(JsCh::one(b'\n' as u16));
            }
        } else {
            if ch.len > 1 {
                self.pos += 1;
                self.col += 1;
            }
            self.col += 1;
        }
        Ok(ch)
    }

    fn forward(&mut self, mut i: usize) -> Result<(), PErr> {
        while i > 0 {
            match self.text.get(self.pos) {
                Some(&u) if u < 0x80 && u != 0x0a && u != 0x0d => self.bump_ascii(),
                _ => {
                    self.next_ch(false, false)?;
                }
            }
            i -= 1;
        }
        Ok(())
    }

    fn looking_at(&self, s: &str) -> bool {
        self.looking_at_from(self.pos, s)
    }

    fn find_eol(&self) -> Option<usize> {
        let from = self.pos.min(self.text.len());
        self.text[from..]
            .iter()
            .position(|&u| is_nl_unit(u))
            .map(|i| i + from)
    }

    fn find_str(&self, what: &str) -> Option<usize> {
        let enc: Vec<u16> = what.encode_utf16().collect();
        if enc.is_empty() {
            return Some(self.pos);
        }
        let mut i = self.pos;
        while i + enc.len() <= self.text.len() {
            if self.text[i] == enc[0] && self.text[i..i + enc.len()] == enc[..] {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn start_token(&mut self) {
        self.tok_line = self.line;
        self.tok_col = self.col;
        self.tokpos = self.pos;
    }

    fn parse_error(&self, msg: impl Into<String>) -> PErr {
        PErr::msg(msg, self.tok_line, self.tok_col, self.tokpos as u32)
    }

    /// terser `token(type, value)` for a non-comment token. `regex_allowed` is what terser
    /// derives from the type and value; `dot` is `type == "punc" && (value == "." || value == "?.")`.
    #[inline]
    fn push_token(&mut self, ty: TT, value: TokVal, regex_allowed: bool, dot: bool) -> usize {
        self.regex_allowed = regex_allowed;
        self.prev_was_dot = dot;
        let comments_before = self.comments_before;
        let comments_after = self.fresh_list();
        self.comments_before = comments_after;
        let nlb = self.newline_before;
        self.newline_before = false;
        let idx = self.tokens.len();
        self.tokens.push(LiveTok {
            value,
            pos: self.tokpos as u32,
            line: self.tok_line,
            col: self.tok_col,
            comments_before,
            comments_after,
            ty,
            nlb,
            template_end: false,
            quote: None,
            snap: None,
            snap_epoch: 0,
        });
        if let Some(slot) = self.pos_blocks.get_mut(self.tokpos >> POS_SHIFT) {
            if *slot == 0 {
                *slot = idx as u32 + 1;
            }
        }
        self.previous_token = Some(idx);
        idx
    }

    /// terser `token(type, value, true)` for a comment: the token is only its `nlb`, and
    /// `regex_allowed` (which the caller restores) and `prev_was_dot` stay.
    fn push_comment(&mut self, ty: &'static str, value: String) {
        let nlb = self.newline_before;
        self.newline_before = false;
        self.epoch += 1;
        ast::note_comment(ty, &value);
        let id = ast::next_comment_id();
        let (line, col, pos) = self.last_tok();
        self.list_mut(self.comments_before).push(Comment {
            id,
            ty,
            value,
            nlb,
            line,
            col,
            pos,
        });
    }

    fn skip_whitespace(&mut self) {
        loop {
            // A run of spaces and tabs: indentation, mostly.
            let start = self.pos;
            let mut pos = start;
            while let Some(&(0x20 | 0x09)) = self.text.get(pos) {
                pos += 1;
            }
            self.pos = pos;
            self.col += (pos - start) as u32;
            let Some(&u) = self.text.get(pos) else { break };
            if u == 0x0a {
                self.pos += 1;
                self.newline_before = true;
                self.line += 1;
                self.col = 0;
            } else if is_ws_unit(u) {
                let _ = self.next_ch(false, false);
            } else {
                break;
            }
        }
    }

    pub fn peek_next_token_start_or_newline(&self) -> (Option<String>, usize) {
        let mut pos = self.pos;
        let mut in_ml = false;
        while pos < self.text.len() {
            let ch = self.full_char_at(pos);
            if is_nl(&ch) {
                return (Some(ch.as_string()), pos);
            } else if in_ml {
                let n1 = if pos + 1 < self.text.len() {
                    self.full_char_at(pos + 1)
                } else {
                    JsCh::empty()
                };
                if ch.eq("*") && n1.eq("/") {
                    pos += 2;
                    in_ml = false;
                } else {
                    pos += 1;
                }
            } else if !is_ws(&ch) {
                if ch.eq("/") {
                    let next = if pos + 1 < self.text.len() {
                        self.full_char_at(pos + 1)
                    } else {
                        JsCh::empty()
                    };
                    if next.eq("/") {
                        // terser: `pos = find_eol()`, which searches from `S.pos`, the
                        // tokenizer's position, not from this scan's.
                        let eol = self.find_eol();
                        let p = eol.unwrap_or(usize::MAX);
                        let ch = if eol.is_some() {
                            Some(self.full_char_at(p).as_string())
                        } else {
                            Some(String::new())
                        };
                        return (ch, if eol.is_some() { p } else { usize::MAX });
                    } else if next.eq("*") {
                        in_ml = true;
                        pos += 2;
                        continue;
                    }
                }
                return (Some(ch.as_string()), pos);
            } else {
                // JS increments by one UTF-16 unit, even for a surrogate pair.
                pos += 1;
            }
        }
        (None, pos)
    }

    pub fn ch_starts_binding_identifier(&self, ch: Option<&str>, pos: usize) -> bool {
        // At the end of the input `ch` is null, and `is_identifier_start(null)` tests the string
        // "null", which starts with an identifier character.
        let Some(ch) = ch else { return true };
        if ch == "\\" {
            return true;
        }
        let jsch = if pos < self.text.len() {
            self.full_char_at(pos)
        } else {
            return false;
        };
        if is_identifier_start(&jsch) {
            // sticky /in(?:stanceof)?/y at pos
            if self.looking_at_from(pos, "in") {
                let after_pos = if self.looking_at_from(pos, "instanceof") {
                    pos + "instanceof".len()
                } else {
                    pos + "in".len()
                };
                let after = self.full_char_at(after_pos);
                if !is_identifier_char(&after) && !after.eq("\\") {
                    return false;
                }
            }
            return true;
        }
        false
    }

    fn looking_at_from(&self, pos: usize, s: &str) -> bool {
        if pos > self.text.len() {
            return false;
        }
        let mut i = pos;
        for u in s.encode_utf16() {
            if self.text.get(i) != Some(&u) {
                return false;
            }
            i += 1;
        }
        true
    }

    fn read_num(&mut self, prefix_dot: bool) -> Result<usize, PErr> {
        let mut has_e = false;
        let mut after_e = false;
        let mut has_x = false;
        let mut has_dot = prefix_dot;
        let mut is_big_int = false;
        let mut numeric_separator = false;
        // `num` is the source from the token's start: the `.` prefix, then what is read here.
        let start = self.tokpos;
        let mut i = 0usize;
        loop {
            let Some(&code) = self.text.get(self.pos) else {
                break;
            };
            if is_big_int {
                break;
            }
            // terser's `switch` evaluates its case labels in order, and one of them is
            // `(after_e = false, 46)`: every character that reaches it clears `after_e`.
            let accept = if code == 95 {
                numeric_separator = true;
                true
            } else if code == 98 || code == 66 {
                has_x = true;
                true
            } else if code == 111 || code == 79 || code == 120 || code == 88 {
                if has_x {
                    false
                } else {
                    has_x = true;
                    true
                }
            } else if code == 101 || code == 69 {
                if has_x {
                    true
                } else if has_e {
                    false
                } else {
                    has_e = true;
                    after_e = true;
                    true
                }
            } else if code == 45 {
                after_e || (i == 0 && !prefix_dot)
            } else if code == 43 {
                after_e
            } else {
                after_e = false;
                if code == 46 {
                    if !has_dot && !has_x && !has_e {
                        has_dot = true;
                        true
                    } else {
                        false
                    }
                } else if code == 110 {
                    is_big_int = true;
                    true
                } else {
                    (48..=57).contains(&code)
                        || (97..=102).contains(&code)
                        || (65..=70).contains(&code)
                }
            };
            if !accept {
                break;
            }
            self.bump_ascii();
            i += 1;
        }
        self.latest_raw = (start, self.pos);
        let digits = &self.text[start..self.pos];
        // The plain decimal `0`, `12`, `1.5`: none of the other spellings, and `parseFloat`
        // reads all of it.
        let plain = !has_e && !has_x && !is_big_int && !numeric_separator && !prefix_dot && {
            let int_len = digits.iter().position(|&u| u == 46).unwrap_or(digits.len());
            int_len > 0
                && (int_len == 1 || digits[0] != 48)
                && (int_len == digits.len() || int_len + 1 < digits.len())
                && digits.iter().all(|&u| (48..=57).contains(&u) || u == 46)
        };
        let mut num = units_string(digits);
        if plain {
            if let Ok(v) = num.parse::<f64>() {
                return Ok(self.push_token(TT::Num, TokVal::Num(v), false, false));
            }
        }
        if is_legacy_octal_literal(&num) && self.has_directive("use strict") {
            return Err(self.parse_error("Legacy octal literals are not allowed in strict mode"));
        }
        if numeric_separator {
            if num.ends_with('_') {
                return Err(self.parse_error(
                    "Numeric separators are not allowed at the end of numeric literals",
                ));
            } else if num.contains("__") {
                return Err(self.parse_error("Only one underscore is allowed as numeric separator"));
            }
            num = num.replace('_', "");
        }
        if is_big_int {
            let without_n = &num[..num.len().saturating_sub(1)];
            let allow_e = is_hex_literal(without_n);
            let valid = parse_js_number(without_n, allow_e);
            if !has_dot && is_bigint_literal(&num) && valid.is_some() {
                return Ok(self.push_token(
                    TT::BigInt,
                    TokVal::Str(without_n.into()),
                    false,
                    false,
                ));
            }
            return Err(self.parse_error("Invalid or unexpected token"));
        }
        match parse_js_number(&num, true) {
            Some(v) => Ok(self.push_token(TT::Num, TokVal::Num(v), false, false)),
            None => Err(self.parse_error(format!("Invalid syntax: {num}"))),
        }
    }

    fn is_octal_ch(ch: &JsCh) -> bool {
        ch.len == 1 && matches!(ch.units[0], 48..=55)
    }

    /// `String.fromCharCode` — the low 16 bits, including lone surrogates.
    fn from_char_code_units(code: u32) -> JsCh {
        JsCh::one((code & 0xffff) as u16)
    }

    /// `from_char_code` in unicode.js — full code point, possibly a surrogate pair.
    fn from_code_point_units(code: u32) -> JsCh {
        if code > 0xffff {
            let c = code - 0x10000;
            JsCh::two(((c >> 10) + 0xd800) as u16, ((c & 0x3ff) + 0xdc00) as u16)
        } else {
            JsCh::one(code as u16)
        }
    }

    fn units_to_string(units: &[u16]) -> String {
        String::from_utf16(units).unwrap_or_else(|_| String::from_utf16_lossy(units))
    }

    fn read_escaped_char(
        &mut self,
        in_string: bool,
        strict_hex: bool,
        template_string: bool,
    ) -> Result<JsCh, PErr> {
        let ch = self.next_ch(true, in_string)?;
        let code = ch.code0().unwrap_or(0);
        match code {
            110 => return Ok(JsCh::one(0x0a)),
            114 => return Ok(JsCh::one(0x0d)),
            116 => return Ok(JsCh::one(0x09)),
            98 => return Ok(JsCh::one(0x08)),
            118 => return Ok(JsCh::one(0x0b)),
            102 => return Ok(JsCh::one(0x0c)),
            120 => {
                let n = self.hex_bytes(2, strict_hex)?;
                return Ok(Self::from_char_code_units(n));
            }
            117 => {
                if self.peek_ch().eq("{") {
                    self.next_ch(true, false)?;
                    if self.peek_ch().eq("}") {
                        return Err(self.parse_error("Expecting hex-character between {}"));
                    }
                    while self.peek_ch().eq("0") {
                        self.next_ch(true, false)?;
                    }
                    let end = self.find_str("}").ok_or_else(PErr::eof)?;
                    let length = end - self.pos;
                    if length > 6 {
                        return Err(self.parse_error("Unicode reference out of bounds"));
                    }
                    let result = self.hex_bytes(length, strict_hex)?;
                    if result > 0x10ffff {
                        return Err(self.parse_error("Unicode reference out of bounds"));
                    }
                    self.next_ch(true, false)?;
                    return Ok(Self::from_code_point_units(result));
                }
                let n = self.hex_bytes(4, strict_hex)?;
                return Ok(Self::from_char_code_units(n));
            }
            10 => return Ok(JsCh::empty()),
            13 => {
                if self.peek_ch().eq("\n") {
                    self.next_ch(true, in_string)?;
                    return Ok(JsCh::empty());
                }
            }
            _ => {}
        }
        if Self::is_octal_ch(&ch) {
            if template_string && strict_hex {
                let represents_null = ch.eq("0") && !Self::is_octal_ch(&self.peek_ch());
                if !represents_null {
                    return Err(self.parse_error(
                        "Octal escape sequences are not allowed in template strings",
                    ));
                }
            }
            return self.read_octal_escape_sequence(ch.as_string(), strict_hex);
        }
        Ok(ch)
    }

    fn read_octal_escape_sequence(
        &mut self,
        mut ch: String,
        strict_octal: bool,
    ) -> Result<JsCh, PErr> {
        let p = self.peek_ch();
        if Self::is_octal_ch(&p) {
            ch.push_str(&self.next_ch(true, false)?.as_string());
            let p = self.peek_ch();
            if ch.as_bytes().first().copied().unwrap_or(0) <= b'3' && Self::is_octal_ch(&p) {
                ch.push_str(&self.next_ch(true, false)?.as_string());
            }
        }
        if ch == "0" {
            return Ok(JsCh::one(0));
        }
        if !ch.is_empty() && self.has_directive("use strict") && strict_octal {
            return Err(
                self.parse_error("Legacy octal escape sequences are not allowed in strict mode")
            );
        }
        let v = u32::from_str_radix(&ch, 8).unwrap_or(0);
        Ok(Self::from_char_code_units(v))
    }

    fn hex_bytes(&mut self, mut n: usize, strict_hex: bool) -> Result<u32, PErr> {
        let hex = |u: u16| {
            if u < 0x80 {
                (u as u8 as char).to_digit(16)
            } else {
                None
            }
        };
        let mut num: u32 = 0;
        while n > 0 {
            if !strict_hex && self.text.get(self.pos).and_then(|&u| hex(u)).is_none() {
                return Ok(num);
            }
            let ch = self.next_ch(true, false)?;
            let Some(digit) = (ch.len == 1).then(|| hex(ch.units[0])).flatten() else {
                return Err(self.parse_error("Invalid hex-character pattern in string"));
            };
            num = num.wrapping_mul(16).wrapping_add(digit);
            n -= 1;
        }
        Ok(num)
    }

    fn finish_units(units: Vec<u16>) -> (TokVal, Option<Vec<u16>>) {
        if units.iter().all(|&u| u < 0x80) {
            let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
            return (
                TokVal::Str(String::from_utf8(bytes).unwrap_or_default().into()),
                None,
            );
        }
        match String::from_utf16(&units) {
            Ok(s) => (TokVal::Str(s.into()), None),
            Err(_) => (
                TokVal::Str(String::from_utf16_lossy(&units).into()),
                Some(units),
            ),
        }
    }

    fn read_string(&mut self) -> Result<usize, PErr> {
        let start_pos = self.pos;
        let quote_unit = self.text[start_pos];
        // A string without escapes, line terminators or surrogates is a slice of the source.
        let body = &self.text[start_pos + 1..];
        let first = plain_string_run(body, quote_unit);
        if body.get(first) == Some(&quote_unit) {
            let value = self.src_val(start_pos + 1, start_pos + 1 + first);
            self.pos += first + 2;
            self.col += first as u32 + 2;
            let idx = self.push_token(TT::Str, value, false, false);
            self.latest_raw = (start_pos, self.pos);
            self.tokens[idx].quote = Some(quote_unit as u8 as char);
            return Ok(idx);
        }
        self.bump_ascii();
        let mut ret: Vec<u16> = Vec::with_capacity(first * 2 + 16);
        let mut run = first;
        loop {
            // The characters up to the next quote, escape, line terminator or surrogate.
            let from = self.pos;
            ret.extend_from_slice(&self.text[from..from + run]);
            self.pos += run;
            self.col += run as u32;
            let ch = self.next_ch(true, true).map_err(|e| {
                if e.eof {
                    self.parse_error("Unterminated string constant")
                } else {
                    e
                }
            })?;
            if ch.eq("\\") {
                let esc = self.read_escaped_char(true, true, false).map_err(|e| {
                    if e.eof {
                        self.parse_error("Unterminated string constant")
                    } else {
                        e
                    }
                })?;
                ret.extend_from_slice(&esc.units[..esc.len as usize]);
            } else if ch.eq("\r") || ch.eq("\n") {
                return Err(self.parse_error("Unterminated string constant"));
            } else if ch.is_u(quote_unit) {
                break;
            } else {
                ret.extend_from_slice(&ch.slice()[..ch.len as usize]);
            }
            run = plain_string_run(&self.text[self.pos.min(self.text.len())..], quote_unit);
        }
        let (val, units) = Self::finish_units(ret);
        let idx = self.push_token(TT::Str, val, false, false);
        if let Some(units) = units {
            self.units.insert(idx, units);
        }
        self.latest_raw = (start_pos, self.pos.min(self.text.len()));
        self.tokens[idx].quote = Some(quote_unit as u8 as char);
        Ok(idx)
    }

    fn read_template(&mut self, begin: bool) -> Result<usize, PErr> {
        if begin {
            self.template_braces.push(self.brace_counter);
        }
        // While `plain`, the cooked and the raw text are both the source from `seg_start`
        // (no escape, no carriage return) and the two vectors stay empty.
        let mut plain = true;
        let mut content: Vec<u16> = Vec::new();
        let mut raw: Vec<u16> = Vec::new();
        let ty = if begin {
            TT::TemplateHead
        } else {
            TT::TemplateCont
        };
        self.next_ch(true, true).map_err(|e| {
            if e.eof {
                self.parse_error("Unterminated template")
            } else {
                e
            }
        })?;
        let seg_start = self.pos;
        let (seg_end, template_end) = loop {
            // The characters up to the next backquote, `$`, escape, line terminator or surrogate.
            let from = self.pos.min(self.text.len());
            let run = self.text[from..]
                .iter()
                .position(|&u| {
                    if u < 0x80 {
                        ASCII_CLASS[u as usize] & C_TPL != 0
                    } else {
                        (0xd800..=0xdfff).contains(&u) || u == 0x2028 || u == 0x2029
                    }
                })
                .unwrap_or(self.text.len() - from);
            if run > 0 {
                if !plain {
                    content.extend_from_slice(&self.text[from..from + run]);
                    raw.extend_from_slice(&self.text[from..from + run]);
                }
                self.pos += run;
                self.col += run as u32;
            }
            let at = self.pos;
            let unit = self.text.get(at).copied();
            let mut ch = self.next_ch(true, true).map_err(|e| {
                if e.eof {
                    self.parse_error("Unterminated template")
                } else {
                    e
                }
            })?;
            if ch.is_u(b'`' as u16) {
                break (at, true);
            }
            if ch.is_u(b'\r' as u16) {
                if self.peek_unit() == b'\n' as u16 {
                    self.pos += 1;
                }
                ch = JsCh::one(b'\n' as u16);
            } else if ch.is_u(b'$' as u16) && self.peek_unit() == b'{' as u16 {
                self.next_ch(true, true)?;
                self.brace_counter += 1;
                break (at, false);
            }
            // A carriage return reads as a line feed (`next_ch` already makes one of CR LF).
            if plain && (unit == Some(0x0d) || ch.is_u(b'\\' as u16)) {
                plain = false;
                content.extend_from_slice(&self.text[seg_start..at]);
                raw.extend_from_slice(&self.text[seg_start..at]);
            }
            if plain {
                continue;
            }
            raw.extend_from_slice(&ch.slice()[..ch.len as usize]);
            if ch.is_u(b'\\' as u16) {
                let tmp = self.pos;
                let prev_is_tag = self
                    .previous_token
                    .map(|p| {
                        let t = &self.tokens[p];
                        t.ty == TT::Name
                            || (t.ty == TT::Punc && matches!(t.value, TokVal::Static(")" | "]")))
                    })
                    .unwrap_or(false);
                let escaped = self
                    .read_escaped_char(true, !prev_is_tag, true)
                    .map_err(|e| {
                        if e.eof {
                            self.parse_error("Unterminated template")
                        } else {
                            e
                        }
                    })?;
                let end = self.pos.min(self.text.len());
                if tmp <= end {
                    raw.extend_from_slice(&self.text[tmp..end]);
                }
                content.extend_from_slice(&escaped.units[..escaped.len as usize]);
            } else {
                content.extend_from_slice(&ch.slice()[..ch.len as usize]);
            }
        };
        if template_end {
            self.template_braces.pop();
        }
        let (val, units, raw) = if plain {
            let a = self.byte_of(seg_start);
            let b = self.byte_of(seg_end);
            (
                TokVal::Src(a as u32, (b - a) as u32),
                None,
                self.src[a..b].to_string(),
            )
        } else {
            let (val, units) = Self::finish_units(content);
            (val, units, units_string(&raw))
        };
        let idx = self.push_token(ty, val, false, false);
        if let Some(units) = units {
            self.units.insert(idx, units);
        }
        self.template_raws.insert(idx, raw);
        self.tokens[idx].template_end = template_end;
        Ok(idx)
    }

    /// terser `read_name`. The plain case, ASCII identifier characters that end at another
    /// ASCII character, is a slice of the source: the range is returned and `Err` holds the
    /// name of every other case.
    fn read_name_range(&mut self) -> Result<Result<(usize, usize), String>, PErr> {
        let start = self.pos;
        let text = &self.text;
        if start < text.len() && is_ascii_id_start(text[start]) {
            let mut end = start + 1;
            while end < text.len() && is_ascii_id_char(text[end]) {
                end += 1;
            }
            if end >= text.len() || (text[end] < 0x80 && text[end] != b'\\' as u16) {
                self.pos = end;
                self.col += (end - start) as u32;
                return Ok(Ok((start, end)));
            }
        }
        Ok(Err(self.read_name_hard()?))
    }

    fn read_name(&mut self) -> Result<String, PErr> {
        Ok(match self.read_name_range()? {
            Ok((start, end)) => units_string(&self.text[start..end]),
            Err(name) => name,
        })
    }

    fn read_name_hard(&mut self) -> Result<String, PErr> {
        let mut name = String::new();
        let mut escaped = false;
        let ch = self.peek_ch();
        if ch.eq("\\") {
            escaped = true;
            self.next_ch(false, false)?;
            if !self.peek_ch().eq("u") {
                return Err(self.parse_error("Expecting UnicodeEscapeSequence -- uXXXX or u{XXXX}"));
            }
            let esc = self.read_escaped_char(false, true, false).map_err(|e| {
                if e.eof {
                    self.parse_error("Unterminated identifier name")
                } else {
                    e
                }
            })?;
            let s = Self::units_to_string(&esc.units[..esc.len as usize]);
            if !is_identifier_start(&string_to_jsch(&s)) {
                return Err(self.parse_error("First identifier char is an invalid identifier char"));
            }
            name.push_str(&s);
        } else if is_identifier_start(&ch) {
            let s = self.next_ch(false, false)?.as_string();
            name.push_str(&s);
        } else {
            return Ok(String::new());
        }
        loop {
            let Some(&u) = self.text.get(self.pos) else {
                break;
            };
            if u < 0x80 && u != b'\\' as u16 {
                if !is_ascii_id_char(u) {
                    break;
                }
                name.push(u as u8 as char);
                self.bump_ascii();
                continue;
            }
            let pk = self.peek_ch();
            if pk.eq("\\") {
                escaped = true;
                self.next_ch(false, false)?;
                if !self.peek_ch().eq("u") {
                    return Err(
                        self.parse_error("Expecting UnicodeEscapeSequence -- uXXXX or u{XXXX}")
                    );
                }
                let esc = self.read_escaped_char(false, true, false).map_err(|e| {
                    if e.eof {
                        self.parse_error("Unterminated identifier name")
                    } else {
                        e
                    }
                })?;
                let s = Self::units_to_string(&esc.units[..esc.len as usize]);
                if !is_identifier_char(&string_to_jsch(&s)) {
                    return Err(self.parse_error("Invalid escaped identifier char"));
                }
                name.push_str(&s);
            } else if !is_identifier_char(&pk) {
                break;
            } else {
                name.push_str(&self.next_ch(false, false)?.as_string());
            }
        }
        if is_reserved(&name) && escaped {
            return Err(self.parse_error("Escaped characters are not allowed in keywords"));
        }
        Ok(name)
    }

    fn read_regexp(&mut self, mut source: String) -> Result<usize, PErr> {
        let mut prev_backslash = false;
        let mut in_class = false;
        loop {
            let ch = self.next_ch(true, false).map_err(|e| {
                if e.eof {
                    self.parse_error("Unterminated regular expression")
                } else {
                    e
                }
            })?;
            if is_nl(&ch) {
                return Err(self.parse_error("Unexpected line terminator"));
            } else if prev_backslash {
                if ch.len == 1 && ch.units[0] <= 0x7f {
                    source.push('\\');
                    source.push_str(&ch.as_string());
                } else {
                    source.push_str(&ch.as_string());
                }
                prev_backslash = false;
            } else if ch.eq("[") {
                in_class = true;
                source.push('[');
            } else if ch.eq("]") && in_class {
                in_class = false;
                source.push(']');
            } else if ch.eq("/") && !in_class {
                break;
            } else if ch.eq("\\") {
                prev_backslash = true;
            } else {
                source.push_str(&ch.as_string());
            }
        }
        let flags = self.read_name()?;
        let value = format!("/{source}/{flags}");
        Ok(self.push_token(TT::Regexp, TokVal::Str(value.into()), false, false))
    }

    /// terser `read_operator`: `op` grows while the next character makes a longer operator.
    fn read_operator(&mut self, prefix: Option<&'static str>) -> Result<usize, PErr> {
        let mut op: &'static str = match prefix {
            Some(p) => p,
            None => {
                let u = self.text[self.pos];
                self.bump_ascii();
                static_word(&[u as u8]).unwrap_or("")
            }
        };
        loop {
            let u = self.peek_unit();
            if u == 0 || u >= 0x80 || op.len() >= 4 {
                break;
            }
            let mut buf = [0u8; 5];
            buf[..op.len()].copy_from_slice(op.as_bytes());
            buf[op.len()] = u as u8;
            match static_word(&buf[..op.len() + 1]) {
                Some(bigger) if is_operator_word(bigger) => {
                    self.bump_ascii();
                    op = bigger;
                }
                _ => break,
            }
        }
        Ok(self.push_token(
            TT::Operator,
            TokVal::Static(op),
            !is_unary_postfix(op),
            false,
        ))
    }

    fn handle_eq_sign(&mut self) -> Result<usize, PErr> {
        self.bump_ascii();
        if self.peek_unit() == b'>' as u16 {
            self.bump_ascii();
            Ok(self.push_token(TT::Arrow, TokVal::Static("=>"), true, false))
        } else {
            self.read_operator(Some("="))
        }
    }

    fn handle_dot(&mut self) -> Result<usize, PErr> {
        self.bump_ascii();
        let pk = self.peek_unit();
        if (48..=57).contains(&pk) {
            return self.read_num(true);
        }
        if pk == b'.' as u16 {
            self.bump_ascii();
            // terser: `next(); next();`, whatever the second character is.
            self.next_ch(false, false)?;
            return Ok(self.push_token(TT::Expand, TokVal::Static("..."), false, false));
        }
        Ok(self.push_token(TT::Punc, TokVal::Static("."), false, true))
    }

    #[inline(always)]
    fn word_token(&mut self, word: Result<(usize, usize), String>) -> usize {
        if !self.prev_was_dot {
            let mut buf = [0u8; 10];
            let bytes: &[u8] = match &word {
                Ok((start, end)) => {
                    let units = &self.text[*start..*end];
                    // The words `classify_word` knows: 2 to 10 letters, the first one of these.
                    const FIRST: u32 = {
                        let mut set = 0u32;
                        let letters = b"bcdefilnrstvw";
                        let mut i = 0;
                        while i < letters.len() {
                            set |= 1 << (letters[i] - b'a');
                            i += 1;
                        }
                        set
                    };
                    let first = units[0].wrapping_sub(b'a' as u16);
                    if units.len() >= 2
                        && units.len() <= buf.len()
                        && first < 26
                        && FIRST >> first & 1 != 0
                    {
                        for (b, &u) in buf.iter_mut().zip(units) {
                            *b = u as u8;
                        }
                        &buf[..units.len()]
                    } else {
                        &[]
                    }
                }
                Err(name) => name.as_bytes(),
            };
            if let Some((ty, s)) = classify_word(bytes) {
                let regex_allowed =
                    ty == TT::Operator || (ty == TT::Keyword && is_kw_before_expr(s));
                return self.push_token(ty, TokVal::Static(s), regex_allowed, false);
            }
        }
        let name = match word {
            // ASCII: as many bytes as units.
            Ok((start, end)) => TokVal::Src(self.byte_of(start) as u32, (end - start) as u32),
            Err(name) => TokVal::Str(name.into()),
        };
        self.push_token(TT::Name, name, false, false)
    }

    fn read_word(&mut self) -> Result<usize, PErr> {
        // The plain case of `read_name_range`, here so that the token is made in one go.
        let start = self.pos;
        let text = &self.text;
        if start < text.len() && is_ascii_id_start(text[start]) {
            let mut end = start + 1;
            while end < text.len() && is_ascii_id_char(text[end]) {
                end += 1;
            }
            if end >= text.len() || (text[end] < 0x80 && text[end] != b'\\' as u16) {
                self.pos = end;
                self.col += (end - start) as u32;
                return Ok(self.word_token(Ok((start, end))));
            }
        }
        let name = self.read_name_hard()?;
        Ok(self.word_token(Err(name)))
    }

    fn read_private_word(&mut self) -> Result<usize, PErr> {
        self.bump_ascii();
        let name = match self.read_name_range()? {
            Ok((start, end)) => self.src_val(start, end),
            Err(name) => TokVal::Str(name.into()),
        };
        Ok(self.push_token(TT::PrivateName, name, false, false))
    }

    fn is_option_chain_op(&self) -> bool {
        let b = if self.pos + 1 < self.text.len() {
            self.text[self.pos + 1]
        } else {
            return false;
        };
        if b != b'.' as u16 {
            return false;
        }
        let c = if self.pos + 2 < self.text.len() {
            self.text[self.pos + 2]
        } else {
            // charCodeAt past end is NaN; NaN < 48 || NaN > 57 is false
            return false;
        };
        !(48..=57).contains(&c)
    }

    /// terser `next_token(force_regexp)` with a regexp source: the rest of the literal.
    pub fn next_token(&mut self, force_regexp: Option<String>) -> Result<usize, PErr> {
        self.next_token_outer(force_regexp)
    }

    pub fn next_token_outer(&mut self, force_regexp: Option<String>) -> Result<usize, PErr> {
        match force_regexp {
            Some(src) => self.read_regexp(src),
            None => self.next_token_plain(),
        }
    }

    /// terser `next_token()`.
    pub fn next_token_plain(&mut self) -> Result<usize, PErr> {
        if self.pos == 0 && self.shebang && self.looking_at("#!") {
            self.start_token();
            self.forward(2)?;
            self.skip_line_comment("comment5");
        }
        loop {
            self.skip_whitespace();
            self.start_token();
            let Some(&u) = self.text.get(self.pos) else {
                return Ok(self.push_token(TT::Eof, TokVal::Undef, false, false));
            };
            if (u == b'<' as u16 || u == b'-' as u16) && self.html5_comments {
                if self.looking_at("<!--") {
                    self.forward(4)?;
                    self.skip_line_comment("comment3");
                    continue;
                }
                if self.looking_at("-->") && self.newline_before {
                    self.forward(3)?;
                    self.skip_line_comment("comment4");
                    continue;
                }
            }
            if u >= 0x80 {
                let ch = self.peek_ch();
                if is_identifier_start(&ch) {
                    return self.read_word();
                }
                return Err(self.parse_error(format!("Unexpected character '{}'", ch.as_string())));
            }
            let c = u as u8;
            match c {
                b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'\\' => return self.read_word(),
                b'"' | b'\'' => return self.read_string(),
                b'.' => return self.handle_dot(),
                b'/' => {
                    self.bump_ascii();
                    let pk = self.peek_unit();
                    if pk == b'/' as u16 {
                        self.bump_ascii();
                        self.skip_line_comment("comment1");
                        continue;
                    } else if pk == b'*' as u16 {
                        self.bump_ascii();
                        self.skip_multiline_comment()?;
                        continue;
                    } else if self.regex_allowed {
                        return self.read_regexp(String::new());
                    } else {
                        return self.read_operator(Some("/"));
                    }
                }
                b'=' => return self.handle_eq_sign(),
                b'?' => {
                    if self.is_option_chain_op() {
                        self.bump_ascii();
                        self.bump_ascii();
                        return Ok(self.push_token(TT::Punc, TokVal::Static("?."), false, true));
                    }
                    return self.read_operator(None);
                }
                b'`' => return self.read_template(true),
                b'0'..=b'9' => return self.read_num(false),
                b'{' => {
                    self.brace_counter += 1;
                    self.bump_ascii();
                    return Ok(self.push_token(TT::Punc, TokVal::Static("{"), true, false));
                }
                b'}' => {
                    self.brace_counter -= 1;
                    if self.template_braces.last().copied() == Some(self.brace_counter) {
                        return self.read_template(false);
                    }
                    self.bump_ascii();
                    return Ok(self.push_token(TT::Punc, TokVal::Static("}"), false, false));
                }
                b'[' | b']' | b'(' | b')' | b',' | b';' | b':' => {
                    self.bump_ascii();
                    let s = match c {
                        b'[' => "[",
                        b']' => "]",
                        b'(' => "(",
                        b')' => ")",
                        b',' => ",",
                        b';' => ";",
                        _ => ":",
                    };
                    return Ok(self.push_token(
                        TT::Punc,
                        TokVal::Static(s),
                        !matches!(c, b']' | b')'),
                        false,
                    ));
                }
                b'+' | b'-' | b'*' | b'&' | b'%' | b'<' | b'>' | b'!' | b'|' | b'~' | b'^' => {
                    return self.read_operator(None)
                }
                b'#' => return self.read_private_word(),
                _ => {
                    let ch = self.peek_ch();
                    return Err(
                        self.parse_error(format!("Unexpected character '{}'", ch.as_string()))
                    );
                }
            }
        }
    }

    fn skip_line_comment(&mut self, ty: &'static str) {
        let regex_allowed = self.regex_allowed;
        let end = self.find_eol().unwrap_or(self.text.len());
        let ret = self.src_string(self.pos.min(end), end);
        self.pos = end;
        self.col = self.tok_col + (self.pos as u32).saturating_sub(self.tokpos as u32);
        self.push_comment(ty, ret);
        self.regex_allowed = regex_allowed;
    }

    fn skip_multiline_comment(&mut self) -> Result<(), PErr> {
        let regex_allowed = self.regex_allowed;
        let i = match self.find_str("*/") {
            Some(i) => i,
            None => return Err(self.parse_error("Unterminated multiline comment")),
        };
        let mut text = self.src_string(self.pos, i);
        let raw = &self.text[self.pos..i];
        if raw.iter().any(|&u| u == 0x0d || u == 0x2028 || u == 0x2029) {
            text = text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\u{2028}', "\n")
                .replace('\u{2029}', "\n");
        }
        let n = full_char_length(&text) + 2;
        if self.forward(n).is_err() {
            return Err(self.parse_error("Unterminated multiline comment"));
        }
        let has_nl = text.contains('\n');
        self.push_comment("comment2", text);
        self.newline_before = self.newline_before || has_nl;
        self.regex_allowed = regex_allowed;
        Ok(())
    }

    pub fn add_directive(&mut self, directive: &str) {
        if let Some(frame) = self.directive_stack.last_mut() {
            frame.push(directive.to_string());
        }
        if directive == "use strict" {
            self.use_strict += 1;
        }
        *self.directives.entry(directive.to_string()).or_insert(0) += 1;
    }
    pub fn push_directives_stack(&mut self) {
        self.directive_stack.push(Vec::new());
    }
    pub fn pop_directives_stack(&mut self) {
        if let Some(frame) = self.directive_stack.pop() {
            for d in frame {
                if d == "use strict" {
                    self.use_strict -= 1;
                }
                if let Some(c) = self.directives.get_mut(&d) {
                    *c -= 1;
                }
            }
        }
    }
    pub fn has_directive(&self, directive: &str) -> bool {
        if directive == "use strict" {
            return self.use_strict > 0;
        }
        self.directives.get(directive).copied().unwrap_or(0) > 0
    }

    /// Share `dst`'s comments_before list with `src`'s (JS array alias).
    pub fn alias_comments_before(&mut self, dst: usize, src: usize) {
        self.epoch += 1;
        let list = self.tokens[src].comments_before;
        self.tokens[dst].comments_before = list;
        self.tokens[dst].snap_epoch = 0;
    }
    pub fn alias_comments_after(&mut self, dst: usize, src: usize) {
        self.epoch += 1;
        let list = self.tokens[src].comments_after;
        self.tokens[dst].comments_after = list;
        self.tokens[dst].snap_epoch = 0;
    }
    /// `inner.comments_before.unshift(...paren.comments_before); paren.comments_before = inner.comments_before`
    pub fn merge_comments_before(&mut self, paren: usize, inner: usize) -> usize {
        self.epoch += 1;
        let paren_list = self.tokens[paren].comments_before;
        let inner_list = self.tokens[inner].comments_before;
        let n = self.list(paren_list).len();
        if n > 0 {
            let mut merged = self.list(paren_list).to_vec();
            merged.append(self.list_mut(inner_list));
            *self.list_mut(inner_list) = merged;
        }
        self.tokens[paren].comments_before = inner_list;
        self.tokens[paren].snap_epoch = 0;
        n
    }

    /// `inner.comments_after.push(...end.comments_after); end.comments_after = inner.comments_after`
    pub fn merge_comments_after(&mut self, end_tok: usize, inner_tok: usize) {
        self.epoch += 1;
        let end_list = self.tokens[end_tok].comments_after;
        let inner_list = self.tokens[inner_tok].comments_after;
        if !self.list(end_list).is_empty() {
            let extra = self.list(end_list).to_vec();
            self.list_mut(inner_list).extend(extra);
        }
        self.tokens[end_tok].comments_after = inner_list;
        self.tokens[end_tok].snap_epoch = 0;
    }
    /// The token `tok` is a copy of: the one at its position that made it, else the first.
    pub fn index_of_tok(&self, tok: &Rc<Tok>) -> Option<usize> {
        let first = self.index_of_pos(tok.pos)?;
        let made = (first..self.tokens.len())
            .take_while(|&i| self.tokens[i].pos == tok.pos)
            .find(|&i| {
                self.tokens[i]
                    .snap
                    .as_ref()
                    .is_some_and(|s| Rc::ptr_eq(s, tok))
            });
        Some(made.unwrap_or(first))
    }

    /// The first token that starts at `pos`.
    pub fn index_of_pos(&self, pos: u32) -> Option<usize> {
        let mut i = (*self.pos_blocks.get(pos as usize >> POS_SHIFT)? as usize).checked_sub(1)?;
        loop {
            let at = self.tokens.get(i)?.pos;
            if at >= pos {
                return (at == pos).then_some(i);
            }
            i += 1;
        }
    }
    pub fn pos_of(&self, tok: usize) -> u32 {
        self.tokens[tok].pos
    }
    pub fn comments_after(&self, tok: usize) -> &[Comment] {
        self.list(self.tokens[tok].comments_after)
    }
    pub fn comments_before(&self, tok: usize) -> &[Comment] {
        self.list(self.tokens[tok].comments_before)
    }
    pub fn comments_after_len(&self, tok: usize) -> usize {
        self.comments_after(tok).len()
    }
    pub fn comments_before_len(&self, tok: usize) -> usize {
        self.comments_before(tok).len()
    }
    pub fn set_nlb(&mut self, tok: usize, nlb: bool) {
        self.epoch += 1;
        self.tokens[tok].nlb = nlb;
        self.tokens[tok].snap_epoch = 0;
    }
    pub fn set_first_comment_nlb(&mut self, tok: usize, nlb: bool) {
        self.epoch += 1;
        let list = self.tokens[tok].comments_before;
        if !self.list(list).is_empty() {
            self.list_mut(list)[0].nlb = nlb;
        }
    }
    pub fn first_comment_nlb(&self, tok: usize) -> Option<bool> {
        self.comments_before(tok).first().map(|c| c.nlb)
    }
}

fn full_char_length(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut i = 0;
    let mut n = 0;
    while i < units.len() {
        if is_high(units[i]) && i + 1 < units.len() && is_low(units[i + 1]) {
            i += 2;
        } else {
            i += 1;
        }
        n += 1;
    }
    n
}

fn string_to_jsch(s: &str) -> JsCh {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() == 1 {
        JsCh::one(units[0])
    } else if units.len() >= 2 {
        JsCh::two(units[0], units[1])
    } else {
        JsCh::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    /// The identifier tests on a full character: terser's Unicode 8.0 tables, not the
    /// runtime's.
    #[test]
    fn unicode_id() {
        assert!(
            is_identifier_start(&string_to_jsch("\u{1d49c}"))
                && !is_identifier_start(&JsCh::one(0xd835))
        );
        assert!(
            !is_identifier_start(&JsCh::two(0x61, 0x62)) && !is_identifier_start(&JsCh::empty())
        );
        assert!(
            !is_identifier_start(&JsCh::one(0x1c80)) && !is_identifier_start(&JsCh::one(0x860))
        );
        assert!(is_identifier_char(&JsCh::one(0x200c)) && !is_identifier_char(&JsCh::one(0x1c80)));
    }

    /// The number matchers against terser's regexps, on every string of up to five of the
    /// characters `read_num` can take.
    #[test]
    fn number_literals() {
        let cases: [(fn(&str) -> bool, &str); 6] = [
            (is_hex_literal, r"(?i)\A0x[0-9a-f]+\z"),
            (is_legacy_octal_literal, r"\A0[0-7]+\z"),
            (is_octal_literal, r"(?i)\A0o[0-7]+\z"),
            (is_binary_literal, r"(?i)\A0b[01]+\z"),
            (
                is_decimal_literal,
                r"(?i)\A\d*\.?\d*(?:e[+-]?\d*(?:\d\.?|\.?\d)\d*)?\z",
            ),
            (is_bigint_literal, r"(?i)\A(0[xob])?[0-9a-f]+n\z"),
        ];
        let cases: Vec<(fn(&str) -> bool, Regex)> = cases
            .into_iter()
            .map(|(f, re)| (f, Regex::new(re).unwrap()))
            .collect();
        let alphabet = b"0178.eE+-xXoObnNaF_g";
        let mut s = String::new();
        for len in 0..=5u32 {
            for mut i in 0..alphabet.len().pow(len) {
                s.clear();
                for _ in 0..len {
                    s.push(alphabet[i % alphabet.len()] as char);
                    i /= alphabet.len();
                }
                for (k, (f, re)) in cases.iter().enumerate() {
                    assert_eq!(f(&s), re.is_match(&s), "matcher {k} on {s:?}");
                }
            }
        }
    }
}
