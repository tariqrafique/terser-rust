//! Constant folding and the side-effect drops that depend on it.
//!
//! Values follow JavaScript number and truthiness rules. A folded form is
//! kept only when it is not longer than the original expression.

use ast::{Data, FuncKind, Key, Node, Seg, SymKind, N};
use std::rc::Rc;

use crate::syms::SymTable;
use crate::Cx;

#[derive(Clone, Debug)]
pub(crate) enum Lit {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Undef,
    /// terser `def_eval(AST_BigInt)` `BigInt(this.value)`. A literal or result outside
    /// `i128` is not evaluated.
    BigInt(i128),
    /// terser `def_eval(AST_RegExp)`: a `RegExp` object (source, flags in `flags` order).
    RegExp(String, String),
    /// `unsafe` values (`def_eval(AST_Array)`, `AST_Object`, `AST_Function`). Never a
    /// constant: `evaluate` gives the node back for them (`constant`).
    Array(Rc<Vec<Lit>>),
    /// Own enumerable properties in `Object.keys` order.
    Object(Rc<Vec<(String, Lit)>>),
    /// A function expression's value; its `toString()` is the node printed.
    Func(N),
}

impl Lit {
    pub(crate) fn truthy(&self) -> bool {
        match self {
            Lit::Num(n) => *n != 0.0 && !n.is_nan(),
            Lit::BigInt(n) => *n != 0,
            Lit::RegExp(..) | Lit::Array(_) | Lit::Object(_) | Lit::Func(_) => true,
            Lit::Str(s) => !s.is_empty(),
            Lit::Bool(b) => *b,
            Lit::Null | Lit::Undef => false,
        }
    }

    /// JavaScript `===`. `NaN === NaN` is false. `-0 === 0` is true.
    pub(crate) fn js_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Lit::Num(a), Lit::Num(b)) => a == b,
            (Lit::Str(a), Lit::Str(b)) => a == b,
            (Lit::Bool(a), Lit::Bool(b)) => a == b,
            (Lit::BigInt(a), Lit::BigInt(b)) => a == b,
            (Lit::Null, Lit::Null) | (Lit::Undef, Lit::Undef) => true,
            _ => false,
        }
    }
}

/// `BigInt(value)` of a literal's source digits (`10`, `0x1f`, `0o7`, `0b1`).
fn parse_bigint(value: &str) -> Option<i128> {
    // A folded negative result is a node holding `"-1"` (`make_node_from_constant`);
    // `BigInt("-1")` reads it.
    if let Some(digits) = value.strip_prefix('-') {
        if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
            return i128::from_str_radix(digits, 10)
                .ok()
                .and_then(i128::checked_neg);
        }
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let (digits, radix) = if let Some(d) = lower.strip_prefix("0x") {
        (d, 16)
    } else if let Some(d) = lower.strip_prefix("0o") {
        (d, 8)
    } else if let Some(d) = lower.strip_prefix("0b") {
        (d, 2)
    } else {
        (lower.as_str(), 10)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    i128::from_str_radix(digits, radix).ok()
}

/// V8's `BigInt::kMaxLengthBits`: a result with more bits throws `RangeError`.
const BIGINT_MAX_BITS: u128 = 1 << 30;

/// Bits of `|a|`.
fn bit_len(a: i128) -> u128 {
    u128::from(128 - a.unsigned_abs().leading_zeros())
}

/// `a ** b` for `b >= 0`. `None` when the result does not fit `i128` (a result V8 cannot
/// hold throws, as terser's `**` does).
fn bigint_pow(a: i128, b: i128) -> Option<i128> {
    match a {
        0 => Some(i128::from(b == 0)),
        1 => Some(1),
        -1 => Some(if b % 2 == 0 { 1 } else { -1 }),
        _ => {
            if (bit_len(a) - 1) * b.unsigned_abs() + 1 > BIGINT_MAX_BITS {
                crate::throws("RangeError", "Maximum BigInt size exceeded");
                return None;
            }
            a.checked_pow(u32::try_from(b).ok()?)
        }
    }
}

/// terser `def_eval(AST_Binary)` on two bigints: `>>>` and `/` by `0n` are not evaluated.
/// `% 0n`, `**` by a negative exponent and a result V8 cannot hold throw out of `minify`
/// (`RangeError`); so does unary `+` on a bigint (`TypeError`).
fn eval_bigint_bin(op: &str, a: i128, b: i128) -> Option<Lit> {
    Some(match op {
        "+" => Lit::BigInt(a.checked_add(b)?),
        "-" => Lit::BigInt(a.checked_sub(b)?),
        "*" => Lit::BigInt(a.checked_mul(b)?),
        "/" if b != 0 => Lit::BigInt(a.checked_div(b)?),
        "%" if b == 0 => {
            crate::throws("RangeError", "Division by zero");
            return None;
        }
        "%" => Lit::BigInt(a.checked_rem(b)?),
        "**" if b < 0 => {
            // The message of the V8 the oracle runs on (older ones say "Exponent must be non-negative").
            crate::throws("RangeError", "undefined must be positive");
            return None;
        }
        "**" => Lit::BigInt(bigint_pow(a, b)?),
        "|" => Lit::BigInt(a | b),
        "&" => Lit::BigInt(a & b),
        "^" => Lit::BigInt(a ^ b),
        "<<" | ">>" => {
            let left = (op == "<<") == (b >= 0);
            let by = b.unsigned_abs();
            if left {
                if a == 0 {
                    Lit::BigInt(0)
                } else if bit_len(a) + by > BIGINT_MAX_BITS {
                    crate::throws("RangeError", "Maximum BigInt size exceeded");
                    return None;
                } else if by >= 127 || (a << by) >> by != a {
                    return None;
                } else {
                    Lit::BigInt(a << by)
                }
            } else {
                Lit::BigInt(a >> by.min(127))
            }
        }
        "==" | "===" => Lit::Bool(a == b),
        "!=" | "!==" => Lit::Bool(a != b),
        "<" => Lit::Bool(a < b),
        "<=" => Lit::Bool(a <= b),
        ">" => Lit::Bool(a > b),
        ">=" => Lit::Bool(a >= b),
        _ => return None,
    })
}

/// terser `def_optimize` table. One arm per node type. A type that does not
/// define `optimize` returns the node, the same as `def_optimize(AST_Node)`.
pub fn fold(n: &N, cx: &Cx) -> N {
    if cx.in_asm() {
        return Rc::clone(n);
    }
    opt_table(n, cx).unwrap_or_else(|| Rc::clone(n))
}

fn opt_table(n: &N, cx: &Cx) -> Option<N> {
    // These three run before `evaluate`, matching the order already in this port.
    match &n.data {
        // terser `def_optimize(AST_UnaryPrefix)`.
        Data::Unary {
            op, prefix: true, ..
        } if matches!(
            op.as_str(),
            "!" | "typeof" | "void" | "delete" | "+" | "-" | "~"
        ) =>
        {
            return Some(crate::unary::optimize(n, cx));
        }
        // terser `def_optimize(AST_SymbolRef)`.
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => return rewrite_global(n, cx),
        // terser `def_optimize(AST_Boolean)`.
        Data::True | Data::False => return fold_bool(n, cx),
        // terser `def_optimize(AST_Infinity)`: a literal (`1e500`) is never an lhs; it is
        // `1/0` unless `keep_infinity`.
        Data::Infinity => {
            return if keep_infinity(n, cx) {
                None
            } else {
                Some(infinity(n, false))
            }
        }
        _ => {}
    }
    // terser calls `evaluate` from inside each optimizer. This port still does
    // it once, before the type body, which is the order the landed passes use.
    if let Data::Binary { op, left, right } = &n.data {
        if op == "+"
            && matches!(left.data, Data::String { .. })
            && matches!(right.data, Data::String { .. })
        {
            if let Some(operand) = drop_empty_string(n) {
                return Some(operand);
            }
        }
    }
    if cx.opts.evaluate {
        if let Some(rewritten) = fold_value(n, cx) {
            return Some(rewritten);
        }
    }
    match &n.data {
        Data::Array { .. } | Data::Object { .. } | Data::Prop { .. } | Data::RegExp { .. } => {
            if let Some(rewritten) = crate::object::optimize(n, cx) {
                return Some(rewritten);
            }
            if cx.opts.computed_props {
                fold_computed(n, cx)
            } else {
                None
            }
        }
        Data::Field { .. } if cx.opts.computed_props => fold_computed(n, cx),
        Data::Cond { .. } if cx.opts.conditionals => fold_cond(n, cx),
        // terser `def_optimize(AST_If)`.
        Data::If { .. } => optimize_if(n, cx),
        // terser `def_optimize(AST_Binary)`.
        Data::Binary { .. } => fold_binary(n, cx),
        // terser `def_optimize(AST_Assign)`.
        Data::Assign { .. } => crate::assign::optimize(n, cx),
        // terser `def_optimize(AST_DefaultAssign)`.
        Data::DefaultAssign { .. } => optimize_default_assign(n, cx),
        // terser `def_optimize(AST_Dot)` / `def_optimize(AST_Sub)`.
        // (`unsafe_proto` and `arguments` work without `properties` / `evaluate`.)
        Data::Dot { .. } | Data::Sub { .. } => fold_prop_access(n, cx),
        // terser `def_optimize(AST_Chain)`.
        Data::Chain { .. } => optimize_chain(n, cx),
        // terser `def_optimize(AST_UnaryPostfix)`.
        Data::Unary { prefix: false, .. } => optimize_postfix(n, cx),
        Data::While { .. }
        | Data::Do { .. }
        | Data::For { .. }
        | Data::ForIn { .. }
        | Data::ForOf { .. }
        | Data::Switch { .. }
        | Data::Try { .. }
        | Data::Catch { .. }
        | Data::Finally { .. } => crate::loops::optimize(n, cx),
        // terser `def_optimize(AST_Call)` / `def_optimize(AST_New)`.
        Data::Call { .. } => crate::call::optimize(n, cx),
        // terser `def_optimize(AST_SimpleStatement)`, `negate_iife`, `void`.
        Data::Simple { .. } => optimize_simple(n, cx),
        // terser `def_optimize(AST_Sequence)`.
        Data::Seq { .. } if cx.opts.side_effects => crate::sequence::optimize(n, cx),
        // terser `def_optimize(AST_Return)` / `def_optimize(AST_Yield)`.
        Data::Return { .. } => optimize_return(n, cx),
        Data::Yield { .. } => optimize_yield(n, cx),
        // terser `def_optimize(AST_TemplateString)`.
        Data::Template { .. } => optimize_template(n, cx),
        // terser `def_optimize(AST_VarDef)` / `def_optimize(AST_Definitions)`.
        Data::VarDef { .. } => optimize_vardef(n, cx),
        Data::Defs { .. } => optimize_defs(n),
        // terser `def_optimize(AST_LabeledStatement)`.
        Data::Labeled { .. } => crate::loops::optimize_labeled(n, cx),
        // terser `def_optimize(AST_Function)` (`opt_AST_Lambda` ran with the body).
        Data::Func {
            kind: FuncKind::Expr,
            ..
        } => crate::object::unsafe_arrow(n, cx),
        // terser `def_optimize(AST_Destructuring)`.
        Data::Destructuring { .. } => optimize_destructuring(n, cx),
        _ => None,
    }
}

/// terser `def_optimize(AST_Destructuring)`: with `pure_getters: true` and `unused`,
/// an object pattern drops the `key: name` entries whose binding nothing reads
/// (not in an `export` declaration, nor before a rest element).
fn optimize_destructuring(n: &N, cx: &Cx) -> Option<N> {
    let Data::Destructuring {
        array: false,
        names,
    } = &n.data
    else {
        return None;
    };
    if cx.opts.pure_getters != crate::PureGetters::On || !cx.opts.unused {
        return None;
    }
    if names
        .last()
        .is_some_and(|l| matches!(l.data, Data::Spread { .. }))
        || destructuring_export_decl(cx)
    {
        return None;
    }
    let table = cx.syms.as_ref()?;
    let keep: Vec<N> = names
        .iter()
        .filter(|elem| {
            let Data::Prop {
                method: None,
                key: Key::Static { .. },
                value,
                ..
            } = &elem.data
            else {
                return true;
            };
            let Data::Symbol { kind, .. } = &value.data else {
                return true;
            };
            if matches!(kind, SymKind::Ref) {
                return true;
            }
            let Some(id) = table.def_of(value) else {
                return true;
            };
            should_retain(&table.defs[id], cx)
        })
        .cloned()
        .collect();
    if keep.len() == names.len() {
        return None;
    }
    Some(n.rebuild(Data::Destructuring {
        array: false,
        names: keep,
    }))
}

/// `is_destructuring_export_decl`: `[Destructuring...] VarDef, Const|Let|Var, Export`.
fn destructuring_export_decl(cx: &Cx) -> bool {
    let mut stage = 0;
    for parent in cx.parents.iter().rev().skip(1) {
        if stage == 3 {
            return true;
        }
        if stage == 0 && matches!(parent.data, Data::Destructuring { .. }) {
            continue;
        }
        let ok = match stage {
            0 => matches!(parent.data, Data::VarDef { .. }),
            1 => matches!(
                parent.data,
                Data::Defs {
                    kind: ast::DefKind::Const | ast::DefKind::Let | ast::DefKind::Var,
                    ..
                }
            ),
            _ => matches!(parent.data, Data::Export { .. }),
        };
        if !ok {
            return false;
        }
        stage += 1;
    }
    stage == 3
}

/// `should_retain` in `def_optimize(AST_Destructuring)`.
fn should_retain(def: &crate::syms::SymbolDef, cx: &Cx) -> bool {
    if def.ref_count() > 0 {
        return true;
    }
    if !def.global {
        return false;
    }
    if cx.opts.toplevel_vars {
        return cx
            .opts
            .top_retain
            .as_ref()
            .is_some_and(|t| t.retains(&def.name));
    }
    true
}

fn optimize_simple(n: &N, cx: &Cx) -> Option<N> {
    // `negate_iife` is the child's (`call.rs`, `def_optimize(AST_Call)`); this
    // statement's `drop_side_effect_free` then runs on `!call`.
    if cx.opts.side_effects {
        if let Some(rewritten) = unwrap_void_statement(n, cx) {
            return Some(rewritten);
        }
        if let Some(rewritten) = drop_statement(n, cx) {
            return Some(rewritten);
        }
    }
    None
}

/// terser `def_optimize(AST_UnaryPostfix)`: `lift_sequences`.
fn optimize_postfix(n: &N, cx: &Cx) -> Option<N> {
    if cx.opts.sequences_limit <= 0 {
        return None;
    }
    let Data::Unary {
        op,
        expr,
        prefix: false,
    } = &n.data
    else {
        return None;
    };
    let Data::Seq { exprs } = &expr.data else {
        return None;
    };
    if exprs.is_empty() {
        return None;
    }
    let mut parts = exprs.clone();
    let tail = parts.pop().unwrap();
    parts.push(atom(
        n,
        Data::Unary {
            op: op.clone(),
            expr: tail,
            prefix: false,
        },
    ));
    Some(crate::sequence::make_and_optimize(n, parts, cx))
}

/// terser `def_optimize(AST_Chain)`.
fn optimize_chain(n: &N, cx: &Cx) -> Option<N> {
    let Data::Chain { expr } = &n.data else {
        return None;
    };
    if is_nullish(expr, cx) {
        if cx
            .parent()
            .is_some_and(|p| matches!(&p.data, Data::Unary { op, .. } if op == "delete"))
        {
            return Some(num(n, 0.0));
        }
        return Some(void0(n));
    }
    if matches!(
        expr.data,
        Data::Dot { .. } | Data::Sub { .. } | Data::Call { .. }
    ) {
        None
    } else {
        Some(Rc::clone(expr))
    }
}

/// terser `def_optimize(AST_Return)`.
fn optimize_return(n: &N, cx: &Cx) -> Option<N> {
    let Data::Return { value: Some(value) } = &n.data else {
        return None;
    };
    if is_undefined_value(value, cx) {
        // keep: `self.value = null` (index.js 3866).
        Some(edit(n, Data::Return { value: None }))
    } else {
        None
    }
}

/// terser `def_optimize(AST_Yield)`.
fn optimize_yield(n: &N, cx: &Cx) -> Option<N> {
    let Data::Yield {
        expr: Some(expr),
        star,
    } = &n.data
    else {
        return None;
    };
    if *star || !is_undefined_value(expr, cx) {
        return None;
    }
    // keep: `self.expression = null` (index.js 3909).
    Some(edit(
        n,
        Data::Yield {
            expr: None,
            star: false,
        },
    ))
}

/// terser `def_optimize(AST_DefaultAssign)`.
fn optimize_default_assign(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.evaluate {
        return None;
    }
    let Data::DefaultAssign { left, right } = &n.data else {
        return None;
    };
    let lit = eval(right, cx)?;
    if matches!(lit, Lit::Undef) {
        // `[x = undefined] = foo` to `[x] = foo`. A parameter keeps its
        // default with `keep_fargs` unless its lambda is an IIFE's callee.
        let keep = match cx.parent() {
            Some(lambda) if matches!(lambda.data, Data::Func { .. }) && !cx.opts.keep_fargs => {
                false
            }
            Some(lambda) if matches!(lambda.data, Data::Func { .. }) => {
                let len = cx.parents.len();
                let iife = if len >= 3 {
                    cx.parents.get(len - 3)
                } else {
                    None
                };
                !iife.is_some_and(|c| matches!(&c.data, Data::Call { expr, is_new: false, .. } if expr.id() == lambda.id()))
            }
            _ => false,
        };
        return (!keep).then(|| Rc::clone(left));
    }
    // `self.right = best_of_expression(make_node_from_constant(..), self.right)`.
    let folded = lit_node(right, lit, cx);
    let best = crate::size::best_of_expression(&folded, right);
    if Rc::ptr_eq(&best, right) {
        return None;
    }
    // keep: `self.right = ..` (index.js 3141).
    Some(edit(
        n,
        Data::DefaultAssign {
            left: Rc::clone(left),
            right: best,
        },
    ))
}

/// terser `def_optimize(AST_VarDef)`.
fn optimize_vardef(n: &N, cx: &Cx) -> Option<N> {
    let Data::VarDef {
        name,
        value: Some(value),
    } = &n.data
    else {
        return None;
    };
    let Data::Symbol {
        kind: SymKind::Let, ..
    } = &name.data
    else {
        return None;
    };
    if is_undefined_value(value, cx) {
        // keep: `self.value = null` (index.js 1684).
        Some(edit(
            n,
            Data::VarDef {
                name: Rc::clone(name),
                value: None,
            },
        ))
    } else {
        None
    }
}

/// terser `def_optimize(AST_Definitions)`.
fn optimize_defs(n: &N) -> Option<N> {
    let Data::Defs { defs, .. } = &n.data else {
        return None;
    };
    if defs.is_empty() {
        Some(atom(n, Data::Empty))
    } else {
        None
    }
}

/// terser `def_optimize(AST_TemplateString)`.
fn optimize_template(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.evaluate {
        return None;
    }
    if cx
        .parent()
        .is_some_and(|p| matches!(p.data, Data::TaggedTemplate { .. }))
    {
        return None;
    }
    let Data::Template { segments } = &n.data else {
        return None;
    };
    let mut out: Vec<Seg> = Vec::new();
    let mut i = 0;
    while i < segments.len() {
        let seg = &segments[i];
        let Seg::Expr(expr) = seg else {
            out.push(seg.clone());
            i += 1;
            continue;
        };
        if let Data::Template { segments: inner } = &expr.data {
            if let Some(Seg::Cooked { value, raw, units }) = out.last_mut() {
                if let Some(Seg::Cooked {
                    value: head,
                    raw: head_raw,
                    ..
                }) = inner.first()
                {
                    value.push_str(head);
                    raw.push_str(head_raw);
                    *units = None;
                }
                for part in inner.iter().skip(1) {
                    out.push(part.clone());
                }
                i += 1;
                continue;
            }
        }
        // `segment.evaluate(compressor)` (a string longer than the segment's size stays), then
        // `(result + "").length <= segment.size() + "${}".length`.
        let lit = eval_raw(expr, cx).filter(|lit| match lit {
            Lit::Str(s) => {
                utf16_len(s) + 2 <= crate::size::size_in(expr, std::slice::from_ref(n), true)
            }
            _ => true,
        });
        if let Some(lit) = lit {
            let text = lit_text(&lit);
            if utf16_len(&text) <= crate::size::size(expr) + 3 {
                if let Some(Seg::Cooked { value, raw, units }) = out.last_mut() {
                    let next = segments.get(i + 1);
                    if let Some(Seg::Cooked {
                        value: tail,
                        raw: tail_raw,
                        ..
                    }) = next
                    {
                        value.push_str(&text);
                        value.push_str(tail);
                        raw.push_str(&text);
                        raw.push_str(tail_raw);
                        *units = None;
                        i += 2;
                        continue;
                    }
                }
            }
        }
        out.push(seg.clone());
        i += 1;
    }
    if out.len() == 1 {
        if let Seg::Cooked { value, units, .. } = &out[0] {
            return Some(atom(
                n,
                Data::String {
                    value: value.clone(),
                    quote: '"',
                    units: units.clone(),
                },
            ));
        }
    }
    // `foo${bar}` => "foo" + bar, `${bar}baz` => bar + "baz".
    if out.len() == 3 {
        if let (
            Seg::Cooked {
                value: head,
                units: hu,
                ..
            },
            Seg::Expr(mid),
            Seg::Cooked {
                value: tail,
                units: tu,
                ..
            },
        ) = (&out[0], &out[1], &out[2])
        {
            if is_string(mid)
                || is_number_or_bigint(mid)
                || is_nullish_node(mid, cx)
                || cx.opts.unsafe_opt
            {
                let string = |v: &String, u: &Option<Vec<u16>>| {
                    atom(
                        n,
                        Data::String {
                            value: v.clone(),
                            quote: '"',
                            units: u.clone(),
                        },
                    )
                };
                if tail.is_empty() {
                    return Some(binary(n, "+", string(head, hu), Rc::clone(mid)));
                }
                if head.is_empty() {
                    return Some(binary(n, "+", Rc::clone(mid), string(tail, tu)));
                }
            }
        }
    }
    if out.len() == segments.len() && out.iter().zip(segments).all(|(a, b)| seg_eq(a, b)) {
        return None;
    }
    // keep: `self.segments = segments` (index.js 3950).
    Some(edit(n, Data::Template { segments: out }))
}

fn lit_text(lit: &Lit) -> String {
    crate::natives::to_string(lit)
}

fn seg_eq(a: &Seg, b: &Seg) -> bool {
    match (a, b) {
        (Seg::Expr(x), Seg::Expr(y)) => Rc::ptr_eq(x, y),
        (
            Seg::Cooked {
                value: x, raw: xr, ..
            },
            Seg::Cooked {
                value: y, raw: yr, ..
            },
        ) => x == y && xr == yr,
        _ => false,
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_SymbolRef)`.
///
/// Undeclared `undefined` / `NaN` / `Infinity` fold first (`AST_Undefined`,
/// `AST_NaN`, `AST_Infinity`). The constant half of `inline_into_symbolref`
/// follows. A lambda is not inlined here.
fn rewrite_global(n: &N, cx: &Cx) -> Option<N> {
    let Data::Symbol {
        name,
        kind: ast::SymKind::Ref,
        ..
    } = &n.data
    else {
        return None;
    };
    // The name is tested first: the other conditions only matter for these three.
    if matches!(name.as_str(), "undefined" | "NaN" | "Infinity")
        && !cx.opts.ie8
        && is_undeclared_ref(n, name, cx)
        && !inside_with(cx)
    {
        match name.as_str() {
            "undefined" | "NaN" | "Infinity" => {
                // Direct lhs stays the identifier (`is_atomic`). `keep_infinity`
                // defaults off, so a value use of `Infinity` is `1/0`.
                if symbol_is_lhs(cx) {
                    return None;
                }
                return Some(match name.as_str() {
                    // `make_node(AST_Undefined).optimize()`: `unsafe_undefined_ref`.
                    "undefined" => {
                        crate::unary::unsafe_undefined_ref(n, cx).unwrap_or_else(|| void0(n))
                    }
                    "NaN" => nan_node(n, cx),
                    _ if keep_infinity(n, cx) => atom(n, Data::Infinity),
                    _ => infinity(n, false),
                });
            }
            _ => {}
        }
    }
    // terser `compressor.is_lhs()` looks at the direct parent only: the `o`
    // in `o.q = 1` is a read.
    let lhs = cx.in_lhs
        && !cx.parent().is_some_and(|p| {
            matches!(
                p.data,
                Data::Dot { .. } | Data::Sub { .. } | Data::Call { .. }
            )
        });
    if cx.opts.reduce_vars && !lhs {
        if !crate::trace::on() {
            return inline_symbolref(n, name, cx);
        }
        // Trace: every inlining, and every read of a single-use definition.
        let single = cx.syms.as_ref().is_some_and(|table| {
            table.def_of(n).is_some_and(|id| {
                matches!(
                    table.defs[id].single_use,
                    crate::syms::SingleUse::Yes | crate::syms::SingleUse::Modified
                )
            })
        });
        let slot = crate::trace::reserve();
        let out = inline_symbolref(n, name, cx);
        let event = (out.is_some() || single).then(|| {
            (
                "inline",
                crate::trace::fields!(
                    name = name,
                    single = single,
                    out = out.as_ref().map(crate::trace::code)
                ),
            )
        });
        crate::trace::fill(slot, event);
        return out;
    }
    None
}

/// terser `inline.js` `inline_into_symbolref` (with `reduce_vars`, not an lhs).
fn inline_symbolref(n: &N, name: &str, cx: &Cx) -> Option<N> {
    // `inline_ref` gives nothing for a reference without a definition or a fixed value: its
    // context (loop, computed key) is not worked out for those.
    let fixed = |table: &crate::syms::SymTable| {
        table.def_of(n).is_some_and(|id| {
            let def = &table.defs[id];
            def.fixed.is_some() && !def.suppress_fixed.get()
        })
    };
    if let Some(table) = cx.syms.as_ref().filter(|table| fixed(table)) {
        if let Some(value) = crate::reduce_vars::inline_ref(
            n,
            table,
            &crate::reduce_vars::At {
                env: &crate::reduce_vars::Env {
                    unused: cx.opts.unused,
                    evaluate: cx.opts.evaluate,
                    toplevel_vars: cx.opts.toplevel_vars,
                    toplevel_funcs: cx.opts.toplevel_funcs,
                },
                parents: &cx.parents,
                in_loop: cx.in_loop(),
                reduce_funcs: cx.opts.reduce_funcs,
                in_computed_key: cx.in_computed_key(),
                top_retain: cx.opts.top_retain.as_ref(),
                copy_flags: &|old, new| cx.copy_flags(old, new),
            },
        ) {
            // terser `fixed.optimize(compressor)`: a lambda that was not yet
            // optimized gets its one `tighten_body` now.
            let optimized = cx.is_optimized(&value);
            if matches!(value.data, Data::Func { .. }) && !optimized {
                cx.pre_tighten.borrow_mut().insert(value.id());
            }
            // A single-use value not optimized yet in this pass (an IIFE argument,
            // read in the body before the arguments are descended) is optimized here,
            // at the reference (`fixed.optimize(compressor)`): a `NaN` from the last
            // pass is `0/0` under a parameter `NaN` (`def_optimize(AST_NaN)`'s
            // `find_variable`), a global `undefined` is `void 0`.
            // (A constant for several reads is `make_node_from_constant`'s new node, which
            // terser returns unoptimized.)
            let single = table
                .def_of(n)
                .and_then(|id| table.defs[id].fixed.as_ref())
                .is_some_and(|f| Rc::ptr_eq(f, &value));
            if single && !optimized {
                if let Some(out) = optimize_atom(&value, cx) {
                    return Some(out);
                }
            }
            return Some(value);
        }
    }
    if let Some(value) = cx.const_value(name) {
        return Some(Rc::clone(value));
    }
    None
}

/// terser `.optimize(compressor)` of a value `inline_into_symbolref` moves, for the
/// nodes whose optimizer reads the reference's scope or place: `AST_SymbolRef`, `AST_NaN`
/// (the port's `NaN` number) and `AST_Infinity`.
fn optimize_atom(value: &N, cx: &Cx) -> Option<N> {
    match &value.data {
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        } => rewrite_global(value, cx),
        Data::Number { value: v, .. } if v.is_nan() => {
            let out = nan_node(value, cx);
            (!matches!(out.data, Data::Number { .. })).then_some(out)
        }
        Data::Infinity => (!keep_infinity(value, cx)).then(|| infinity(value, false)),
        // `literals_in_boolean_context` reads the reference's place: `if (a)` with `a` the
        // array `[1]` is `if (1)`.
        Data::Array { .. } | Data::Object { .. } | Data::RegExp { .. } => {
            crate::object::optimize(value, cx)
        }
        _ => None,
    }
}

/// terser `def_optimize(AST_SymbolRef)` on an assignment target: an undeclared
/// `undefined`, `NaN` or `Infinity` outside `with` becomes the atom (`AST_Undefined`,
/// `AST_NaN`, `AST_Infinity`, kept as is there by `is_atomic`), an `AST_Constant`. The
/// port keeps the reference; this says it stands for that atom.
pub(crate) fn global_atom_ref(n: &N, cx: &Cx) -> bool {
    let Data::Symbol {
        name,
        kind: ast::SymKind::Ref,
        ..
    } = &n.data
    else {
        return false;
    };
    matches!(name.as_str(), "undefined" | "NaN" | "Infinity")
        && !cx.opts.ie8
        && is_undeclared_ref(n, name, cx)
        && !inside_with(cx)
}

/// terser `inference.js` `is_undeclared_ref`.
fn is_undeclared_ref(n: &N, name: &str, cx: &Cx) -> bool {
    if let Some(table) = &cx.syms {
        if let Some(id) = table.def_of(n) {
            return table.defs[id].undeclared;
        }
    }
    !cx.shadowed(name)
}

/// terser `TreeWalker.find_parent(AST_With)`. The `with` node is already on the
/// stack while its expression is compressed, so `with (undefined)` stays.
fn inside_with(cx: &Cx) -> bool {
    cx.parents
        .iter()
        .any(|p| matches!(p.data, Data::With { .. }))
}

/// terser `inference.js` `is_lhs`: `delete` / `++` / `--`, assignment left, `for in` / `for of` init.
fn symbol_is_lhs(cx: &Cx) -> bool {
    let len = cx.parents.len();
    if len < 2 {
        return false;
    }
    let self_n = &cx.parents[len - 1];
    let parent = &cx.parents[len - 2];
    match &parent.data {
        Data::Unary { op, expr, .. }
            if matches!(op.as_str(), "delete" | "++" | "--") && Rc::ptr_eq(expr, self_n) =>
        {
            true
        }
        Data::Assign { left, .. } if Rc::ptr_eq(left, self_n) => true,
        Data::ForIn { init, .. } | Data::ForOf { init, .. } if Rc::ptr_eq(init, self_n) => true,
        _ => false,
    }
}

/// terser `lib/compress/index.js` `opt_AST_Lambda`.
///
/// `def_optimize(AST_Lambda)`, `def_optimize(AST_Defun)`, and `def_optimize(AST_Arrow)`
/// share this. `AST_Function` calls it and may then build an arrow; that step is not here.
///
/// A body that is only the active `"use strict"` is cleared when `side_effects` is on.
/// An `if` / `switch` / `while` / `do` can leave a statement terser has not dropped yet
/// (`if (0) x()` becomes `0;`), so the directive stays when the original body had one.
pub(crate) fn opt_ast_lambda(original: &[N], body: Vec<N>, cx: &Cx) -> Vec<N> {
    if !cx.opts.side_effects || body.len() != 1 || !active_strict(&body[0], cx) {
        return body;
    }
    if original.iter().any(may_leave_remnant) {
        return body;
    }
    Vec::new()
}

fn active_strict(n: &N, cx: &Cx) -> bool {
    let Data::Directive { value, .. } = &n.data else {
        return false;
    };
    value == "use strict" && cx.lookup("use strict") == Some(Rc::as_ptr(n) as usize)
}

fn may_leave_remnant(n: &N) -> bool {
    match &n.data {
        Data::If { .. } | Data::Switch { .. } | Data::While { .. } | Data::Do { .. } => true,
        Data::Block { body } => body.iter().any(may_leave_remnant),
        Data::Labeled { body, .. } | Data::With { body, .. } => may_leave_remnant(body),
        _ => false,
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_Boolean)`.
///
/// Boolean context and a parent `==` / `!=` become `1` / `0`. Otherwise
/// `true` is `!0` and `false` is `!1` when `booleans` is on.
fn fold_bool(n: &N, cx: &Cx) -> Option<N> {
    let value = match &n.data {
        Data::True => true,
        Data::False => false,
        _ => return None,
    };
    let out = crate::unary::optimize_bool(value, n, cx);
    match &out.data {
        Data::True if value => None,
        Data::False if !value => None,
        _ => Some(out),
    }
}

fn fold_computed(n: &N, cx: &Cx) -> Option<N> {
    match &n.data {
        Data::Prop {
            method,
            key,
            value,
            static_,
            private,
            generator,
            async_,
        } => {
            let lifted = lift_key(key, cx)?;
            // A computed key becomes a symbol whose end token belongs to
            // the optimized expression, not the original bracketed syntax.
            let mut prop = edit(
                n,
                Data::Prop {
                    method: *method,
                    key: lifted,
                    value: Rc::clone(value),
                    static_: *static_,
                    private: *private,
                    generator: *generator,
                    async_: *async_,
                },
            );
            if let (Some(_), Key::Computed(expr)) = (method, key) {
                if let Some(token) = Rc::get_mut(&mut prop).and_then(|p| p.start.as_mut()) {
                    Rc::make_mut(token).method_key = expr.end.clone();
                }
            }
            Some(prop)
        }
        Data::Field {
            key,
            value,
            static_,
            private,
        } => {
            let key = lift_key(key, cx)?;
            Some(edit(
                n,
                Data::Field {
                    key,
                    value: value.clone(),
                    static_: *static_,
                    private: *private,
                },
            ))
        }
        _ => None,
    }
}

/// terser `lib/compress/index.js` `lift_key`.
/// `["p"]:1` to `p:1`, `[42]:1` to `42:1`. `__proto__` and a class `constructor` stay computed.
pub(crate) fn lift_key(key: &Key, cx: &Cx) -> Option<Key> {
    let Key::Computed(expr) = key else {
        return None;
    };
    let (name, quote) = match &expr.data {
        Data::Number { value, .. } if value.is_finite() => (codegen::js_number(*value), None),
        Data::String { value, quote, .. } => (value.clone(), Some(*quote)),
        _ => return None,
    };
    if name == "__proto__" {
        return None;
    }
    if name == "constructor"
        && cx
            .parent()
            .is_some_and(|p| matches!(p.data, Data::Class { .. }))
    {
        return None;
    }
    Some(Key::Static { name, quote })
}

/// terser `evaluate.js` `AST_Node.evaluate`, then `make_node_from_constant` and `best_of`.
///
/// `&&` / `||` / `??` and conditionals stay with their own optimizers. Folding
/// them here would drop a side-effecting arm when the other arm is constant.
/// Prefix operators already ran `evaluate` in `def_optimize(AST_UnaryPrefix)`.
fn fold_value(n: &N, cx: &Cx) -> Option<N> {
    if let Data::Binary { op, .. } = &n.data {
        if matches!(op.as_str(), "&&" | "||" | "??") {
            return None;
        }
    }
    if matches!(n.data, Data::Cond { .. } | Data::Unary { prefix: true, .. }) {
        return None;
    }
    // `def_optimize(AST_Dot)` / `AST_Sub` call `evaluate` last (after `is_lhs`,
    // `flatten_object`, ..); `def_optimize(AST_TemplateString)` never does.
    if matches!(
        n.data,
        Data::Dot { .. } | Data::Sub { .. } | Data::Template { .. }
    ) {
        return None;
    }
    // A literal has no `def_optimize` in terser: it stays the same node, so the
    // parent it sits in is not rebuilt (and optimized again).
    if matches!(
        n.data,
        Data::Number { .. }
            | Data::String { .. }
            | Data::BigInt { .. }
            | Data::Null
            | Data::RegExp { .. }
    ) {
        return None;
    }
    // `def_optimize(AST_Call)` with `unsafe`: `x.toString()` becomes `"" + x` before the call
    // is evaluated (`inline_into_call` ends with `evaluate`), and that binary is evaluated
    // against its own, smaller, size.
    if let Data::Call {
        expr,
        args,
        is_new: false,
        ..
    } = &n.data
    {
        if cx.opts.unsafe_opt && args.is_empty() && !crate::call::contains_optional(expr) {
            if let Data::Dot {
                expr: recv, prop, ..
            } = &expr.data
            {
                if prop == "toString" && !may_throw_on_access(recv, cx) {
                    return None;
                }
            }
        }
    }
    if let Some(folded) = fold_surrogate_concat(n, cx) {
        return Some(folded);
    }
    finish_constant(n, eval_raw(n, cx)?, cx)
}

/// terser `evaluate` of `"\ud83d" + "\ude00"`: JavaScript strings are UTF-16,
/// so two string literals join unit by unit and a surrogate pair can form (the
/// port's `String` cannot hold a lone surrogate, which `units` keeps). Only a
/// `+` of two string literals, one of them with lone surrogates.
fn fold_surrogate_concat(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.evaluate {
        return None;
    }
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    let (
        Data::String {
            value: lv,
            units: lu,
            ..
        },
        Data::String {
            value: rv,
            units: ru,
            ..
        },
    ) = (&left.data, &right.data)
    else {
        return None;
    };
    if op != "+" || (lu.is_none() && ru.is_none()) {
        return None;
    }
    let units_of =
        |v: &String, u: &Option<Vec<u16>>| u.clone().unwrap_or_else(|| v.encode_utf16().collect());
    let mut units = units_of(lv, lu);
    units.extend(units_of(rv, ru));
    // `val.length + 2 > this.size(compressor)`.
    if units.len() + 2 > crate::size::size_in(n, std::slice::from_ref(n), true) {
        return None;
    }
    let (value, units) = match String::from_utf16(&units) {
        Ok(v) => (v, None),
        Err(_) => (String::from_utf16_lossy(&units), Some(units)),
    };
    let quote = if value.contains('"') && !value.contains('\'') {
        '\''
    } else {
        '"'
    };
    let folded = atom(
        n,
        Data::String {
            value,
            quote,
            units,
        },
    );
    let best = crate::size::best_of(crate::unary::first_in_statement(cx), &folded, n);
    if Rc::ptr_eq(&best, n) {
        None
    } else {
        Some(folded)
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_Conditional)`.
fn fold_cond(n: &N, cx: &Cx) -> Option<N> {
    crate::conditional::optimize(n, cx)
}

pub(crate) fn known_truth(n: &N, cx: &Cx) -> Option<bool> {
    let lit = eval(n, cx)?;
    // A reference is a read of its fixed value when it evaluates (`AST_SymbolRef._eval`).
    fn pure(n: &N, cx: &Cx) -> bool {
        match &n.data {
            Data::Symbol {
                kind: SymKind::Ref, ..
            } => eval(n, cx).is_some(),
            Data::Unary {
                op,
                expr,
                prefix: true,
            } => matches!(op.as_str(), "!" | "~" | "-" | "+" | "void" | "typeof") && pure(expr, cx),
            Data::Binary { op, left, right } => !is_assign(op) && pure(left, cx) && pure(right, cx),
            Data::Cond { cond, cons, alt } => pure(cond, cx) && pure(cons, cx) && pure(alt, cx),
            Data::Seq { exprs } => exprs.iter().all(|e| pure(e, cx)),
            Data::Array { elements } => elements.iter().all(|e| pure(e, cx)),
            Data::BigInt { .. } => true,
            _ => is_pure(n),
        }
    }
    if !pure(n, cx) {
        return None;
    }
    Some(lit.truthy())
}

/// terser `lib/compress/index.js` `def_optimize(AST_If)`.
fn optimize_if(n: &N, cx: &Cx) -> Option<N> {
    let Data::If { cond, body, alt } = &n.data else {
        return None;
    };
    let orig_cond = Rc::clone(cond);
    let orig_body = Rc::clone(body);
    let orig_alt = alt.clone();
    let mut cond = Rc::clone(cond);
    let mut body = Rc::clone(body);
    // `is_empty(self.alternative)` clears an empty else before the option check.
    let mut alt = alt.clone().filter(|a| !is_empty_stmt(a));
    // keep: `self.alternative = null` (index.js 1099), and the edits below up to the nested
    // `if` (index.js 1143-1146, 1223-1233). Once that is merged, `self` is a new node
    // (index.js 1206) and `remade` is set.
    if !cx.opts.conditionals {
        return alt_changed(&orig_alt, &alt).then(|| edit(n, Data::If { cond, body, alt }));
    }
    let mut remade = false;
    if !cx.opts.dead_code {
        if let Some(lit) = eval_if_cond(&cond, cx) {
            let made = fold(&lit_node(&cond, lit, cx), cx);
            // `best_of_expression(made.transform(compressor), orig)`.
            if crate::size::size(&made) <= crate::size::size(&cond) {
                cond = made;
            }
        }
    }
    if cx.opts.dead_code {
        let lit = eval_if_cond(&cond, cx).or_else(|| eval_if_cond(tail_node(&cond), cx));
        if let Some(lit) = lit {
            return Some(dead_if(n, &cond, &body, alt.as_ref(), lit.truthy(), cx));
        }
    }
    let negated = negate_expr(&cond, cx);
    let self_len = crate::size::size(&cond);
    let neg_len = crate::size::size(&negated);
    let mut negated_is_best = neg_len < self_len;
    if alt.is_some() && negated_is_best {
        negated_is_best = false;
        let new_body = alt.take().unwrap();
        alt = Some(body);
        body = new_body;
        cond = Rc::clone(&negated);
    }
    let body_kind = stmt_kind(&body);
    let alt_kind = match &alt {
        None => StmtClass::Empty,
        Some(a) => stmt_kind(a),
    };
    match (body_kind, alt_kind) {
        (StmtClass::Empty, StmtClass::Empty) => {
            // new: `self.condition.clone()`, a copy without the optimizer flags, so a later
            // descend optimizes it.
            let copy = atom(&cond, cond.data.clone());
            if let Some(table) = &cx.syms {
                table.copy_binding(&cond, &copy);
            }
            return Some(simple_opt(n, copy, cx));
        }
        (StmtClass::Expr(cons), StmtClass::Expr(alt_expr)) => {
            // terser `def_optimize(AST_If)` builds the conditional and runs
            // `AST_Conditional.optimize`. Call factoring is that optimizer's,
            // and it keeps a condition with side effects and a spread argument.
            let made = atom(
                n,
                Data::Cond {
                    cond: Rc::clone(&cond),
                    cons,
                    alt: alt_expr,
                },
            );
            let expr = crate::conditional::optimize(&made, cx).unwrap_or(made);
            // `def_optimize(AST_Conditional)` flags its return value. The
            // assignment it builds must not run `AST_Assign.optimize` later,
            // or `x = (y, 2)` is lifted to `y, x = 2`.
            if matches!(expr.data, Data::Assign { .. }) {
                cx.set_optimized(&expr);
            }
            return Some(simple_opt(n, expr, cx));
        }
        (StmtClass::Expr(expr), StmtClass::Empty) => {
            let mut use_neg = negated_is_best;
            if self_len == neg_len && !use_neg && is_or(&cond) {
                // `||` needs parens as the left of `&&`; the negated form does not.
                // terser `index.js` `def_optimize(AST_If)` (UglifyJS2 #979).
                use_neg = true;
            }
            // terser `make_node(AST_Binary)` under `SimpleStatement.optimize()`:
            // the binary itself has no flags, so a later descend optimizes it
            // (the one after the scope's `drop_unused` when `tighten_body`
            // transformed this `if`).
            let expr = if use_neg {
                binary(n, "||", Rc::clone(&negated), expr)
            } else {
                binary(n, "&&", Rc::clone(&cond), expr)
            };
            return Some(simple_opt(n, expr, cx));
        }
        (StmtClass::Empty, StmtClass::Expr(expr)) => {
            let expr = binary(n, "||", Rc::clone(&cond), expr);
            return Some(simple_opt(n, expr, cx));
        }
        _ => {}
    }
    if let (Some(left), Some(right)) = (as_exit(&body), alt.as_ref().and_then(as_exit)) {
        if left.kind == right.kind {
            return Some(exit_conditional(n, &cond, left, right, cx));
        }
    }
    if alt.is_none() {
        if let Data::If {
            cond: inner_cond,
            body: inner_body,
            alt: None,
        } = &body.data
        {
            cond = binary(n, "&&", cond, Rc::clone(inner_cond));
            body = Rc::clone(inner_body);
            remade = true;
        }
    }
    let if_out = |cond, body, alt| {
        if remade {
            if_node(n, cond, body, alt)
        } else {
            edit(n, Data::If { cond, body, alt })
        }
    };
    if aborts(&body) {
        if let Some(alt_stmt) = alt.take() {
            let iff = if_out(cond, body, None);
            return Some(finish_block(n, vec![iff, alt_stmt], cx));
        }
    }
    if alt.as_ref().is_some_and(|a| aborts(a)) {
        let orig_body = body;
        body = alt.take().unwrap();
        cond = if negated_is_best {
            Rc::clone(&negated)
        } else {
            negate_expr(&cond, cx)
        };
        let iff = if_out(cond, body, None);
        return Some(finish_block(n, vec![iff, orig_body], cx));
    }
    if Rc::ptr_eq(&cond, &orig_cond)
        && Rc::ptr_eq(&body, &orig_body)
        && !alt_changed(&orig_alt, &alt)
    {
        None
    } else {
        Some(if_out(cond, body, alt))
    }
}

enum StmtClass {
    Empty,
    Expr(N),
    Other,
}

fn stmt_kind(n: &N) -> StmtClass {
    match &n.data {
        Data::Empty => StmtClass::Empty,
        Data::Block { body } if body.iter().all(|s| matches!(s.data, Data::Empty)) => {
            StmtClass::Empty
        }
        Data::Simple { body } => StmtClass::Expr(Rc::clone(body)),
        _ => StmtClass::Other,
    }
}

pub(crate) fn simple(span: &N, body: N) -> N {
    atom(span, Data::Simple { body })
}

pub(crate) fn binary(span: &N, op: &str, left: N, right: N) -> N {
    atom(
        span,
        Data::Binary {
            op: op.into(),
            left,
            right,
        },
    )
}

fn alt_changed(orig: &Option<N>, now: &Option<N>) -> bool {
    match (orig, now) {
        (None, None) => false,
        (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
        _ => true,
    }
}

pub(crate) fn is_empty_stmt(n: &N) -> bool {
    match &n.data {
        Data::Empty => true,
        Data::Block { body } if body.is_empty() => true,
        _ => false,
    }
}

fn is_or(n: &N) -> bool {
    matches!(&n.data, Data::Binary { op, .. } if op == "||")
}

fn if_node(span: &N, cond: N, body: N, alt: Option<N>) -> N {
    atom(span, Data::If { cond, body, alt })
}

fn tail_node(n: &N) -> &N {
    match &n.data {
        Data::Seq { exprs } if !exprs.is_empty() => exprs.last().unwrap(),
        _ => n,
    }
}

/// terser `evaluate.js` `AST_Node.evaluate`: a constant, or nothing when the
/// expression is not a value (or the string would print longer).
pub(crate) fn eval_if_cond(n: &N, cx: &Cx) -> Option<Lit> {
    if !cx.opts.evaluate {
        return None;
    }
    eval(n, cx)
}

fn dead_if(span: &N, cond: &N, body: &N, alt: Option<&N>, truthy: bool, cx: &Cx) -> N {
    let mut stmts = Vec::new();
    if !truthy {
        extract_unreachable(body, &mut stmts, cx, true);
        stmts.push(simple(span, Rc::clone(cond)));
        if let Some(alt) = alt {
            stmts.push(Rc::clone(alt));
        }
    } else {
        stmts.push(simple(span, Rc::clone(cond)));
        stmts.push(Rc::clone(body));
        if let Some(alt) = alt {
            extract_unreachable(alt, &mut stmts, cx, true);
        }
    }
    finish_block(span, stmts, cx)
}

/// terser `make_node(AST_BlockStatement, self, { body }).optimize(compressor)`: the block's
/// `tighten_body` runs when `transform` takes the result (`pre_tighten`).
fn finish_block(span: &N, body: Vec<N>, cx: &Cx) -> N {
    let block = atom(span, Data::Block { body });
    cx.pre_tighten.borrow_mut().insert(block.id());
    block
}

/// terser `make_node(AST_SimpleStatement, ...).optimize(compressor)`: the
/// statement's own optimizer, `drop_side_effect_free(body, true)`.
fn simple_opt(span: &N, body: N, cx: &Cx) -> N {
    if !cx.opts.side_effects {
        return simple(span, body);
    }
    if statement_pure(&body, cx) {
        return empty(span);
    }
    statement_from_drop(span, &body, cx).unwrap_or_else(|| simple(span, body))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExitKind {
    Return,
    Throw,
}

struct ExitPair {
    kind: ExitKind,
    value: N,
}

fn as_exit(n: &N) -> Option<ExitPair> {
    match &n.data {
        Data::Return { value } => Some(ExitPair {
            kind: ExitKind::Return,
            value: value.clone().unwrap_or_else(|| void0(n)),
        }),
        Data::Throw { value } => Some(ExitPair {
            kind: ExitKind::Throw,
            value: Rc::clone(value),
        }),
        _ => None,
    }
}

fn exit_conditional(span: &N, cond: &N, left: ExitPair, right: ExitPair, cx: &Cx) -> N {
    let cons = left.value;
    let alt = right.value;
    let value = fold(
        &atom(
            span,
            Data::Cond {
                cond: Rc::clone(cond),
                cons,
                alt,
            },
        ),
        cx,
    );
    // `.transform(compressor)`: `def_optimize` flags the conditional's result
    // `OPTIMIZED`, so a later descend does not optimize it again (a `!a&&(!b&&c)`
    // stays right-nested).
    cx.set_optimized(&value);
    match left.kind {
        ExitKind::Return => {
            let value = if is_undefined_like(&value) {
                None
            } else {
                Some(value)
            };
            atom(span, Data::Return { value })
        }
        ExitKind::Throw => atom(span, Data::Throw { value }),
    }
}

fn is_undefined_like(n: &N) -> bool {
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" && is_pure(expr) => true,
        _ => false,
    }
}

/// terser `inference.js` `aborts`.
pub(crate) fn aborts(n: &N) -> bool {
    match &n.data {
        Data::Return { .. } | Data::Throw { .. } | Data::Break { .. } | Data::Continue { .. } => {
            true
        }
        Data::Block { body } | Data::StaticBlock { body } => body.iter().any(aborts),
        Data::If { body, alt, .. } => alt.as_ref().is_some_and(|a| aborts(body) && aborts(a)),
        Data::Class { props, .. } => props
            .iter()
            .any(|p| matches!(p.data, Data::StaticBlock { .. }) && aborts(p)),
        _ => false,
    }
}

/// terser `tighten-body.js` `extract_from_unreachable_code`.
pub(crate) fn extract_unreachable(stat: &N, target: &mut Vec<N>, cx: &Cx, is_root: bool) {
    match &stat.data {
        Data::Defs {
            kind: ast::DefKind::Var,
            defs,
            ..
        } => {
            if let Some(node) = strip_var_inits(stat, defs) {
                target.push(node);
            }
        }
        Data::Func {
            kind: ast::FuncKind::Decl,
            name,
            ..
        } => {
            if is_root || cx.lookup("use strict").is_none() {
                if is_root {
                    target.push(Rc::clone(stat));
                } else if let Some(name) = name {
                    target.push(var_from_name(stat, name));
                }
            }
        }
        Data::Export { .. } | Data::Import { .. } => target.push(Rc::clone(stat)),
        Data::Func { .. }
        | Data::Class { .. }
        | Data::StaticBlock { .. }
        | Data::Toplevel { .. } => {}
        Data::Block { body } | Data::Default { body } => {
            for stmt in body {
                extract_unreachable(stmt, target, cx, false);
            }
        }
        Data::If { body, alt, .. } => {
            extract_unreachable(body, target, cx, false);
            if let Some(alt) = alt {
                extract_unreachable(alt, target, cx, false);
            }
        }
        Data::Labeled { body, .. }
        | Data::While { body, .. }
        | Data::Do { body, .. }
        | Data::With { body, .. }
        | Data::Finally { body } => extract_unreachable(body, target, cx, false),
        Data::For { init, body, .. } => {
            if let Some(init) = init {
                extract_unreachable(init, target, cx, false);
            }
            extract_unreachable(body, target, cx, false);
        }
        Data::ForIn { init, body, .. } | Data::ForOf { init, body, .. } => {
            extract_unreachable(init, target, cx, false);
            extract_unreachable(body, target, cx, false);
        }
        Data::Switch { body, .. } => {
            for arm in body {
                extract_unreachable(arm, target, cx, false);
            }
        }
        Data::Case { body, .. } => {
            for stmt in body {
                extract_unreachable(stmt, target, cx, false);
            }
        }
        Data::Try {
            body,
            catch,
            finally,
        } => {
            extract_unreachable(body, target, cx, false);
            if let Some(catch) = catch {
                extract_unreachable(catch, target, cx, false);
            }
            if let Some(finally) = finally {
                extract_unreachable(finally, target, cx, false);
            }
        }
        Data::Catch { body, .. } => extract_unreachable(body, target, cx, false),
        _ => {}
    }
}

fn strip_var_inits(span: &N, defs: &[N]) -> Option<N> {
    let mut out = Vec::new();
    for def in defs {
        let Data::VarDef { name, .. } = &def.data else {
            continue;
        };
        // keep: `remove_initializers` sets `def.value = null` on a plain name (tb 180); a
        // destructuring gives new definitions (tb 184), and the `var` is new (tb 191).
        if matches!(name.data, Data::Symbol { .. }) {
            out.push(edit(
                def,
                Data::VarDef {
                    name: Rc::clone(name),
                    value: None,
                },
            ));
            continue;
        }
        let mut syms = Vec::new();
        binding_symbols(name, &mut syms);
        for sym in syms {
            out.push(atom(
                def,
                Data::VarDef {
                    name: sym,
                    value: None,
                },
            ));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(atom(
            span,
            Data::Defs {
                kind: ast::DefKind::Var,
                defs: out,
                await_: false,
            },
        ))
    }
}

fn binding_symbols(n: &N, out: &mut Vec<N>) {
    match &n.data {
        Data::Symbol { .. } => out.push(Rc::clone(n)),
        Data::Destructuring { names, .. } => {
            for name in names {
                binding_symbols(name, out);
            }
        }
        Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => {
            binding_symbols(left, out)
        }
        Data::Prop { value, .. } => binding_symbols(value, out),
        Data::Hole => {}
        _ => {}
    }
}

fn var_from_name(span: &N, name_node: &N) -> N {
    let sym = match &name_node.data {
        Data::Symbol { name, quote, .. } => atom(
            name_node,
            Data::Symbol {
                name: name.clone(),
                kind: ast::SymKind::Var,
                quote: *quote,
            },
        ),
        _ => Rc::clone(name_node),
    };
    atom(
        span,
        Data::Defs {
            kind: ast::DefKind::Var,
            defs: vec![atom(
                span,
                Data::VarDef {
                    name: sym,
                    value: None,
                },
            )],
            await_: false,
        },
    )
}

/// terser `inference.js` `negate`. `first_in_statement` is false for an `if` test.
pub(crate) fn negate_expr(n: &N, cx: &Cx) -> N {
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "!" => Rc::clone(expr),
        Data::Seq { exprs } if exprs.len() >= 2 => {
            let mut exprs = exprs.clone();
            let last = exprs.pop().unwrap();
            exprs.push(negate_expr(&last, cx));
            sequence(n, exprs)
        }
        Data::Cond { cond, cons, alt } => {
            let flipped = atom(
                n,
                Data::Cond {
                    cond: Rc::clone(cond),
                    cons: negate_expr(cons, cx),
                    alt: negate_expr(alt, cx),
                },
            );
            best_expr(&basic_negate(n), &flipped)
        }
        Data::Binary { op, left, right } => match op.as_str() {
            "==" => binary(n, "!=", Rc::clone(left), Rc::clone(right)),
            "!=" => binary(n, "==", Rc::clone(left), Rc::clone(right)),
            "===" => binary(n, "!==", Rc::clone(left), Rc::clone(right)),
            "!==" => binary(n, "===", Rc::clone(left), Rc::clone(right)),
            "&&" | "||" => {
                let nop = if op == "&&" { "||" } else { "&&" };
                let flipped = binary(n, nop, negate_expr(left, cx), negate_expr(right, cx));
                best_expr(&basic_negate(n), &flipped)
            }
            _ => basic_negate(n),
        },
        _ => basic_negate(n),
    }
}

fn basic_negate(n: &N) -> N {
    unary(n, "!", Rc::clone(n))
}

fn best_expr(a: &N, b: &N) -> N {
    crate::size::best_of_expression(a, b)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// terser `lib/compress/index.js` `def_optimize(AST_Binary)`.
///
/// Comparisons, `&&` / `||` / `??`, the commutative lhs swap, and `===` → `==`.
/// String-concat, bitwise De Morgan, and template joins stay out of this pass.
fn fold_binary(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { .. } = &n.data else {
        return None;
    };
    let mut cur = apply_lhs(n, cx);
    // terser `lib/compress/index.js` `AST_Binary.lift_sequences`.
    if let Some(lifted) = crate::sequence::lift_binary(&cur, cx) {
        return Some(lifted);
    }
    if cx.opts.comparisons || cx.opts.lhs_constants {
        if let Some(next) = fold_compare(&cur, cx) {
            if !matches!(next.data, Data::Binary { .. }) {
                return Some(next);
            }
            cur = next;
        }
    }
    // terser `def_optimize(AST_Binary)`: `"x" + y` and `y + "x"` are truthy in a
    // boolean context (`make_sequence(self, [y, true]).optimize(compressor)`).
    if let Data::Binary { op, left, right } = &cur.data {
        if op == "+" && in_boolean_context(cx) {
            let nonempty = |x: &N| matches!(eval(x, cx), Some(Lit::Str(s)) if !s.is_empty());
            let kept = if nonempty(left) {
                Some(right)
            } else if nonempty(right) {
                Some(left)
            } else {
                None
            };
            if let Some(kept) = kept {
                return Some(tighten_seq(&cur, vec![Rc::clone(kept), num(&cur, 1.0)], cx));
            }
        }
    }
    // terser `def_optimize(AST_Binary)`: a boolean binary outside another binary
    // becomes `!negate(self)` when that is shorter. The result is no longer a binary.
    if cx.opts.comparisons
        && is_boolean(&cur)
        && !cx
            .parents
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|p| matches!(p.data, Data::Binary { .. }))
    {
        let negated = unary(
            &cur,
            "!",
            crate::unary::negate(&cur, cx, crate::unary::first_in_statement(cx)),
        );
        let best = crate::unary::best_of(cx, &cur, &negated);
        if Rc::ptr_eq(&best, &negated) {
            return Some(negated);
        }
    }
    if let Some(next) = unsafe_comp_reverse(&cur, cx) {
        cur = next;
    }
    if let Some(next) = drop_empty_string(&cur) {
        return Some(next);
    }
    if cx.opts.evaluate {
        if let Some(next) = eval_logical(&cur, cx) {
            return Some(next);
        }
        if let Some(next) = plus_strings(&cur, cx) {
            return Some(next);
        }
        if let Some(next) = plus_to_minus(&cur, cx) {
            return Some(next);
        }
        if let Some(next) = numeric_swap(&cur, cx) {
            cur = next;
        }
        if let Some(next) = reassociate(&cur, cx) {
            cur = next;
        }
        match bitwise_ops(&cur, cx) {
            Some(Ok(done)) => return Some(done),
            Some(Err(next)) => cur = next,
            None => {}
        }
    }
    if let Some(next) = reassoc_lazy(&cur, cx) {
        cur = next;
    }
    if Rc::ptr_eq(&cur, n) {
        None
    } else {
        Some(cur)
    }
}

/// terser `def_optimize(AST_Binary)` `if (self.operator == "+")`: an empty
/// string next to a string operand adds nothing.
fn drop_empty_string(n: &N) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    if op != "+" {
        return None;
    }
    let empty = |x: &N| matches!(&x.data, Data::String { value, .. } if value.is_empty());
    if empty(right) && is_string(left) {
        return Some(Rc::clone(left));
    }
    if empty(left) && is_string(right) {
        return Some(Rc::clone(right));
    }
    if let Data::Binary {
        op: lop,
        left: ll,
        right: lr,
    } = &left.data
    {
        if lop == "+" && empty(ll) && is_string(right) {
            // keep: `self.left = self.left.right; return self` (index.js 2454).
            return Some(edit(
                n,
                Data::Binary {
                    op: op.clone(),
                    left: Rc::clone(lr),
                    right: Rc::clone(right),
                },
            ));
        }
    }
    None
}

fn is_constant_node(n: &N) -> bool {
    matches!(
        n.data,
        Data::Number { .. }
            | Data::String { .. }
            | Data::BigInt { .. }
            | Data::True
            | Data::False
            | Data::Null
            | Data::RegExp { .. }
    )
}

/// terser `def_optimize(AST_Binary)` `case "+"`: string and template joins.
fn plus_strings(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    if op != "+" {
        return None;
    }
    // terser `binary.optimize(compressor)` on the two middle operands: a constant
    // pair evaluates, a template takes the constant (`` `a${b}c` + 1 ``).
    let join = |a: &N, b: &N| opt_table(&binary(n, "+", Rc::clone(a), Rc::clone(b)), cx);
    // `self = make_node(..)`: the rules below see the rewritten node.
    let mut cur: Option<N> = None;
    // (x + "foo") + "bar" => x + "foobar"
    if is_constant_node(right) {
        if let Data::Binary {
            op: lop,
            left: ll,
            right: lr,
        } = &left.data
        {
            if lop == "+" && is_string(left) {
                if let Some(m) = join(lr, right) {
                    cur = Some(binary(n, "+", Rc::clone(ll), m));
                }
            }
        }
    }
    let base = cur.clone().unwrap_or_else(|| Rc::clone(n));
    let Data::Binary { left, right, .. } = &base.data else {
        return cur;
    };
    // (x + "foo") + ("bar" + y) => (x + "foobar") + y
    if let (
        Data::Binary {
            op: lop,
            left: ll,
            right: lr,
        },
        Data::Binary {
            op: rop,
            left: rl,
            right: rr,
        },
    ) = (&left.data, &right.data)
    {
        if lop == "+" && rop == "+" && is_string(left) && is_string(right) {
            if let Some(m) = join(lr, rl) {
                return Some(binary(
                    n,
                    "+",
                    binary(left, "+", Rc::clone(ll), m),
                    Rc::clone(rr),
                ));
            }
        }
    }
    if cur.is_some() {
        // The `a + -b` / `-a + b` rules do not apply to a string; the template rules do.
        return template_plus(left, right, cx).or(cur);
    }
    template_plus(left, right, cx)
}

/// The template rules of terser `def_optimize(AST_Binary)` `+`.
fn template_plus(left: &N, right: &N, cx: &Cx) -> Option<N> {
    let lit_str = |l: Lit| -> String { js_str(&l) };
    // `foo${bar}baz` + 1 => `foo${bar}baz1`
    if let Data::Template { segments } = &left.data {
        if let Some(r) = eval(right, cx) {
            let mut segs = segments.clone();
            if let Some(Seg::Cooked { value, raw, units }) = segs.last_mut() {
                let add = lit_str(r);
                value.push_str(&add);
                raw.push_str(&add);
                *units = None;
                // keep: terser edits the template's segments and returns it (index.js 2636-2662).
                return Some(edit(left, Data::Template { segments: segs }));
            }
        }
    }
    // 1 + `foo${bar}baz` => `1foo${bar}baz`
    if let Data::Template { segments } = &right.data {
        if let Some(l) = eval(left, cx) {
            let mut segs = segments.clone();
            if let Some(Seg::Cooked { value, raw, units }) = segs.first_mut() {
                let add = lit_str(l);
                *value = format!("{add}{value}");
                *raw = format!("{add}{raw}");
                *units = None;
                return Some(edit(right, Data::Template { segments: segs }));
            }
        }
    }
    // `1${bar}2` + `foo${bar}baz` => `1${bar}2foo${bar}baz`
    if let (Data::Template { segments: ls }, Data::Template { segments: rs }) =
        (&left.data, &right.data)
    {
        let mut segs = ls.clone();
        if let (
            Some(Seg::Cooked { value, raw, units }),
            Some(Seg::Cooked {
                value: rv, raw: rr, ..
            }),
        ) = (segs.last_mut(), rs.first())
        {
            value.push_str(rv);
            raw.push_str(rr);
            *units = None;
            segs.extend(rs.iter().skip(1).cloned());
            return Some(edit(left, Data::Template { segments: segs }));
        }
    }
    None
}

/// terser `def_optimize(AST_Binary)` `lhs_constants` + `commutativeOperators`.
fn apply_lhs(n: &N, cx: &Cx) -> N {
    let Data::Binary { op, left, right } = &n.data else {
        return Rc::clone(n);
    };
    if !(cx.opts.lhs_constants && commutative(op) && is_constant(right) && !is_constant(left)) {
        return Rc::clone(n);
    }
    let blocked = match &left.data {
        Data::Binary { op: left_op, .. } => prec(left_op) >= prec(op),
        _ => false,
    };
    if blocked {
        Rc::clone(n)
    } else {
        // keep: `reverse()` swaps `self.left` / `self.right` (index.js 2263-2268).
        edit(
            n,
            Data::Binary {
                op: op.clone(),
                left: Rc::clone(right),
                right: Rc::clone(left),
            },
        )
    }
}

/// terser `lib/compress/common.js` `make_sequence` then `def_optimize(AST_Sequence)`.
pub(crate) fn tighten_seq(span: &N, exprs: Vec<N>, cx: &Cx) -> N {
    crate::sequence::make_and_optimize(span, exprs, cx)
}

/// terser `common.js` `maintain_this_binding`.
fn maintain_this(cx: &Cx, val: N) -> N {
    let len = cx.stack.len();
    if len < 2 {
        return val;
    }
    let self_n = &cx.stack[len - 1];
    let parent = &cx.stack[len - 2];
    let needs = match &parent.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "delete" && expr.id() == self_n.id() => true,
        Data::Call { expr, .. } if expr.id() == self_n.id() => match &val.data {
            Data::Chain { .. } | Data::Dot { .. } | Data::Sub { .. } => true,
            Data::Symbol {
                name,
                kind: ast::SymKind::Ref,
                ..
            } if name == "eval" => true,
            _ => false,
        },
        _ => false,
    };
    if needs {
        let zero = num(self_n, 0.0);
        atom(
            self_n,
            Data::Seq {
                exprs: vec![zero, val],
            },
        )
    } else {
        val
    }
}

/// terser `Compressor.in_boolean_context`.
fn in_boolean_context(cx: &Cx) -> bool {
    if !cx.opts.booleans || cx.stack.len() < 2 {
        return false;
    }
    let mut self_n = cx.stack.last().unwrap().clone();
    for i in (0..cx.stack.len() - 1).rev() {
        let parent = &cx.stack[i];
        if bool_producer(parent, &self_n) {
            return true;
        }
        if bool_continues(parent, &self_n) {
            self_n = Rc::clone(parent);
        } else {
            return false;
        }
    }
    false
}

fn bool_producer(parent: &N, self_n: &N) -> bool {
    match &parent.data {
        Data::Simple { body } => body.id() == self_n.id(),
        Data::Cond { cond, .. }
        | Data::Do { cond, .. }
        | Data::While { cond, .. }
        | Data::If { cond, .. } => cond.id() == self_n.id(),
        Data::For {
            cond: Some(cond), ..
        } => cond.id() == self_n.id(),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "!" => expr.id() == self_n.id(),
        _ => false,
    }
}

fn bool_continues(parent: &N, self_n: &N) -> bool {
    match &parent.data {
        // terser 5.46.2 treats `??` as a boolean operator here (later versions do not).
        Data::Binary { op, .. } if op == "&&" || op == "||" || op == "??" => true,
        Data::Cond { .. } => true,
        Data::Seq { exprs } => exprs.last().is_some_and(|e| e.id() == self_n.id()),
        _ => false,
    }
}

fn left_of(cx: &Cx, op: &str) -> bool {
    let len = cx.stack.len();
    if len < 2 {
        return false;
    }
    let self_n = &cx.stack[len - 1];
    match &cx.stack[len - 2].data {
        Data::Binary { op: pop, left, .. } => pop == op && left.id() == self_n.id(),
        _ => false,
    }
}

/// terser `def_optimize(AST_Binary)` `evaluate` switch for `&&`, `||`, and `??`.
fn eval_logical(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    match op.as_str() {
        "&&" => eval_and(n, left, right, cx),
        "||" => eval_or(n, left, right, cx),
        "??" => eval_nullish(n, left, right, cx),
        _ => None,
    }
}

fn eval_and(span: &N, left: &N, right: &N, cx: &Cx) -> Option<N> {
    // `has_flag(self.left, TRUTHY) ? true : has_flag(self.left, FALSY) ? false : evaluate`.
    if let Some(ll) = cx
        .truth_flag(left)
        .or_else(|| eval(left, cx).map(|l| l.truthy()))
    {
        if !ll {
            return Some(maintain_this(cx, Rc::clone(left)));
        }
        return Some(tighten_seq(
            span,
            vec![Rc::clone(left), Rc::clone(right)],
            cx,
        ));
    }
    if let Some(rr) = eval(right, cx) {
        if !rr.truthy() {
            if in_boolean_context(cx) {
                return Some(tighten_seq(span, vec![Rc::clone(left), num(span, 0.0)], cx));
            }
            cx.set_truth_flag(span, false);
        } else if left_of(cx, "&&") || in_boolean_context(cx) {
            return Some(maintain_this(cx, Rc::clone(left)));
        }
    }
    // `(x || false) && y` => `x ? y : false`
    if let Data::Binary {
        op,
        left: ll,
        right: lr,
    } = &left.data
    {
        if op == "||" {
            if let Some(v) = eval(lr, cx) {
                if !v.truthy() {
                    let node = atom(
                        span,
                        Data::Cond {
                            cond: Rc::clone(ll),
                            cons: Rc::clone(right),
                            alt: Rc::clone(lr),
                        },
                    );
                    return Some(fold_cond(&node, cx).unwrap_or(node));
                }
            }
        }
    }
    None
}

fn eval_or(span: &N, left: &N, right: &N, cx: &Cx) -> Option<N> {
    if let Some(ll) = cx
        .truth_flag(left)
        .or_else(|| eval(left, cx).map(|l| l.truthy()))
    {
        if !ll {
            return Some(tighten_seq(
                span,
                vec![Rc::clone(left), Rc::clone(right)],
                cx,
            ));
        }
        return Some(maintain_this(cx, Rc::clone(left)));
    }
    if let Some(rr) = eval(right, cx) {
        if !rr.truthy() {
            if left_of(cx, "||") || in_boolean_context(cx) {
                return Some(maintain_this(cx, Rc::clone(left)));
            }
        } else if in_boolean_context(cx) {
            return Some(tighten_seq(span, vec![Rc::clone(left), num(span, 1.0)], cx));
        } else {
            cx.set_truth_flag(span, true);
        }
    }
    // `(x && true) || y` => `x ? true : y`
    if let Data::Binary {
        op,
        left: ll,
        right: lr,
    } = &left.data
    {
        if op == "&&" {
            if let Some(v) = eval(lr, cx) {
                if v.truthy() {
                    let node = atom(
                        span,
                        Data::Cond {
                            cond: Rc::clone(ll),
                            cons: Rc::clone(lr),
                            alt: Rc::clone(right),
                        },
                    );
                    return Some(fold_cond(&node, cx).unwrap_or(node));
                }
            }
        }
    }
    None
}

fn eval_nullish(span: &N, left: &N, right: &N, cx: &Cx) -> Option<N> {
    let _ = span;
    if is_nullish_node(left, cx) {
        return Some(Rc::clone(right));
    }
    if let Some(ll) = eval(left, cx) {
        return Some(if matches!(ll, Lit::Null | Lit::Undef) {
            Rc::clone(right)
        } else {
            Rc::clone(left)
        });
    }
    if in_boolean_context(cx) {
        if let Some(rr) = eval(right, cx) {
            if !rr.truthy() {
                return Some(Rc::clone(left));
            }
        }
    }
    None
}

fn is_nullish_node(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Null => true,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" => !has_side(expr, cx),
        Data::Symbol {
            name,
            kind: ast::SymKind::Ref,
            ..
        } if name == "undefined" => !cx.declared_ref(n, name),
        _ => false,
    }
}

/// terser `def_optimize(AST_Binary)` `a + -b => a - b` and `-a + b => b - a`.
fn plus_to_minus(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    if op != "+" {
        return None;
    }
    if let Data::Unary {
        op: uop,
        expr,
        prefix: true,
    } = &right.data
    {
        if uop == "-" && is_number_or_bigint(left) {
            return Some(binary(n, "-", Rc::clone(left), Rc::clone(expr)));
        }
    }
    if let Data::Unary {
        op: uop,
        expr,
        prefix: true,
    } = &left.data
    {
        if uop == "-" && reversible(left, right, cx) && is_number_or_bigint(right) {
            return Some(binary(n, "-", Rc::clone(right), Rc::clone(expr)));
        }
    }
    None
}

/// terser `def_optimize(AST_Binary)` "bitwise ops". `Ok` is a returned
/// replacement, `Err` the rewritten node that the optimizer goes on with.
fn bitwise_ops(n: &N, cx: &Cx) -> Option<Result<N, N>> {
    use crate::unary::{bitwise_negate, in_32_bit_context_of, is_32_bit_integer};
    let Data::Binary { op, .. } = &n.data else {
        return None;
    };
    if !matches!(op.as_str(), "<<" | ">>" | "&" | "|" | "^") {
        return None;
    }
    let num_of = |x: &N| match eval(x, cx) {
        Some(Lit::Num(v)) => Some(v),
        _ => None,
    };
    let mut cur = Rc::clone(n);
    // De Morgan: z & (X | y) => z & X when y & z is 0, else z & X | (y & z).
    if let Data::Binary { op, left, right } = &cur.data {
        if op == "&" {
            if let Data::Binary {
                op: rop,
                left: rl,
                right: rr,
            } = &right.data
            {
                if rop == "|" {
                    if let Some(z) = num_of(left) {
                        let found = match num_of(rr) {
                            Some(y) => Some((y, rl, rr)),
                            None => num_of(rl).map(|y| (y, rr, rl)),
                        };
                        if let Some((y, x_node, y_node)) = found {
                            let yz = to_int32(y) & to_int32(z);
                            let next = if yz == 0 {
                                binary(&cur, "&", Rc::clone(left), Rc::clone(x_node))
                            } else {
                                let reordered = binary(
                                    &cur,
                                    "|",
                                    binary(&cur, "&", Rc::clone(x_node), Rc::clone(left)),
                                    num(y_node, yz as f64),
                                );
                                crate::conditional::best_of(cx, &cur, &reordered)
                            };
                            cur = next;
                        }
                    }
                }
            }
        }
    }
    let Data::Binary { op, left, right } = &cur.data else {
        return Some(Ok(cur));
    };
    let (mut op, mut left, right) = (op.clone(), Rc::clone(left), Rc::clone(right));
    // x | x => 0 | x, x & x => 0 | x
    if (op == "|" || op == "&")
        && equivalent(&left, &right)
        && !crate::conditional::has_side_effects(&left, cx)
        && in_32_bit_context_of(cx, true)
    {
        left = num(&cur, 0.0);
        op = "|".into();
    }
    // ~x ^ ~y => x ^ y
    if op == "^" {
        if let (
            Data::Unary {
                op: a,
                expr: x,
                prefix: true,
            },
            Data::Unary {
                op: b,
                expr: y,
                prefix: true,
            },
        ) = (&left.data, &right.data)
        {
            if a == "~" && b == "~" {
                let next = binary(&cur, "^", Rc::clone(x), Rc::clone(y));
                return Some(Err(next));
            }
        }
    }
    // {anything} << 0 / >> 0 => {anything} | 0
    let is_zero = |x: &N| matches!(x.data, Data::Number { value, .. } if value == 0.0);
    if (op == "<<" || op == ">>") && is_zero(&right) {
        op = "|".into();
    }
    let rebuilt = |op: &str, left: &N, right: &N| -> N {
        if let Data::Binary {
            op: o,
            left: l,
            right: r,
        } = &cur.data
        {
            if o == op && Rc::ptr_eq(l, left) && Rc::ptr_eq(r, right) {
                return Rc::clone(&cur);
            }
        }
        // keep: `x | x` and the shifts by 0 edit `self.left` / `self.operator` (index.js 2817-2845).
        edit(
            &cur,
            Data::Binary {
                op: op.into(),
                left: Rc::clone(left),
                right: Rc::clone(right),
            },
        )
    };
    let zero = if is_zero(&right) {
        Some((&right, &left))
    } else if is_zero(&left) {
        Some((&left, &right))
    } else {
        None
    };
    if let Some((zero_side, other)) = zero {
        if (op == "|" || op == "^")
            && (is_32_bit_integer(other, cx) || in_32_bit_context_of(cx, true))
        {
            return Some(Ok(Rc::clone(other)));
        }
        if op == "&"
            && !crate::conditional::has_side_effects(other, cx)
            && is_32_bit_integer(other, cx)
        {
            return Some(Ok(Rc::clone(zero_side)));
        }
    }
    let full_mask = |x: &N| match &x.data {
        Data::Number { value, .. } => *value == -1.0,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => op == "-" && matches!(expr.data, Data::Number { value, .. } if value == 1.0),
        _ => false,
    };
    let mask = if full_mask(&right) {
        Some(&left)
    } else if full_mask(&left) {
        Some(&right)
    } else {
        None
    };
    if let Some(other) = mask {
        if op == "&" && (is_32_bit_integer(other, cx) || in_32_bit_context_of(cx, true)) {
            return Some(Ok(Rc::clone(other)));
        }
        if op == "^" && (is_32_bit_integer(other, cx) || in_32_bit_context_of(cx, true)) {
            return Some(Ok(bitwise_negate(
                other,
                in_32_bit_context_of(cx, false),
                cx,
            )));
        }
    }
    let out = rebuilt(&op, &left, &right);
    if Rc::ptr_eq(&out, n) {
        None
    } else {
        Some(Err(out))
    }
}

/// terser `def_optimize(AST_Binary)` `a + +b => +b + a` (`best_of` on `+ * & | ^`).
fn numeric_swap(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    if !matches!(op.as_str(), "+" | "*" | "&" | "|" | "^") {
        return None;
    }
    if !(is_number_or_bigint(left) && is_number_or_bigint(right) && reversible(left, right, cx)) {
        return None;
    }
    let blocked = match &left.data {
        Data::Binary { op: lop, .. } if lop != op && prec(lop) >= prec(op) => true,
        _ => false,
    };
    if blocked {
        return None;
    }
    let reversed = binary(n, op, Rc::clone(right), Rc::clone(left));
    let first = crate::unary::first_in_statement(cx);
    let pick = if is_constant(right) && !is_constant(left) {
        crate::size::best_of(first, &reversed, n)
    } else {
        crate::size::best_of(first, n, &reversed)
    };
    if Rc::ptr_eq(&pick, n) {
        None
    } else {
        Some(pick)
    }
}

/// terser `def_optimize(AST_Binary)` `associative`: `+` and `*` with `unsafe_math`,
/// `&`, `|` and `^` always, when the whole is a number. The new inner binaries are
/// not optimized here; the second descend folds their constants.
fn reassociate(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, .. } = &n.data else {
        return None;
    };
    let associative = match op.as_str() {
        "+" | "*" => cx.opts.unsafe_math,
        "&" | "|" | "^" => true,
        _ => return None,
    };
    if !associative || !is_number_or_bigint(n) {
        return None;
    }
    // `instanceof AST_Constant` (atoms included).
    let constant = |x: &N| is_constant_node(x) || matches!(x.data, Data::Infinity | Data::Hole);
    let same_op = |x: &N| matches!(&x.data, Data::Binary { op: o, .. } if o == op);
    let parts = |x: &N| match &x.data {
        Data::Binary { left, right, .. } => (Rc::clone(left), Rc::clone(right)),
        _ => unreachable!(),
    };
    let mut cur = Rc::clone(n);
    // a + (b + c) => (a + b) + c
    {
        let (left, right) = parts(&cur);
        if same_op(&right) {
            let (rl, rr) = parts(&right);
            cur = binary(&cur, op, binary(&left, op, left.clone(), rl), rr);
        }
    }
    // (n + 2) + 3 => 5 + n, (2 * n) * 3 => 6 * n
    {
        let (left, right) = parts(&cur);
        if constant(&right) && same_op(&left) {
            let (ll, lr) = parts(&left);
            if constant(&ll) {
                cur = binary(&cur, op, binary(&ll, op, ll.clone(), right), lr);
            } else if constant(&lr) {
                cur = binary(&cur, op, binary(&lr, op, lr.clone(), right), ll);
            }
        }
    }
    // (a | 1) | (2 | d) => (3 | a) | b
    {
        let (left, right) = parts(&cur);
        if same_op(&left) && same_op(&right) {
            let (ll, lr) = parts(&left);
            let (rl, rr) = parts(&right);
            if constant(&lr) && constant(&rl) {
                cur = binary(
                    &cur,
                    op,
                    binary(&left, op, binary(&ll, op, lr, rl), ll.clone()),
                    rr,
                );
            }
        }
    }
    if Rc::ptr_eq(&cur, n) {
        None
    } else {
        Some(cur)
    }
}

/// terser `def_optimize(AST_Binary)` `unsafe_comps` reversal of `<` / `<=`.
fn unsafe_comp_reverse(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.comparisons || !cx.opts.unsafe_comps || !is_boolean_node(n) {
        return None;
    }
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    let flipped = match op.as_str() {
        "<" => ">",
        "<=" => ">=",
        _ => return None,
    };
    if !reversible(left, right, cx) {
        return None;
    }
    // keep: `reverse(">")` (index.js 2443-2446).
    Some(edit(
        n,
        Data::Binary {
            op: flipped.into(),
            left: Rc::clone(right),
            right: Rc::clone(left),
        },
    ))
}

fn reversible(left: &N, right: &N, cx: &Cx) -> bool {
    is_constant(left) || is_constant(right) || (!has_side(left, cx) && !has_side(right, cx))
}

/// `x && (y && z)` => `(x && y) && z`, and the same for `||` and `??`.
fn reassoc_lazy(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    let Data::Binary {
        op: rop,
        left: rl,
        right: rr,
    } = &right.data
    else {
        return None;
    };
    if rop != op {
        return None;
    }
    // x + ("y" + z)  ==>  x + "y" + z
    // "x" + (y + "z")==>  "x" + y + "z"
    let lazy = matches!(op.as_str(), "&&" | "||" | "??");
    if !lazy && !(op == "+" && (is_string(rl) || (is_string(left) && is_string(rr)))) {
        return None;
    }
    // keep: `self.left = make_node(..); self.right = ..; return self.transform(..)`
    // (index.js 2925-2931). terser spans the new left on `self.left`, the port on `n`.
    // From `transform`, the new left is left unoptimized and `transform` runs on the
    // result: it optimizes the new left with `self` as its parent (no boolean negation,
    // `left_of`), then `self` again, which reassociates the next level.
    if cx.reassoc_at.get() == Some(n.id()) {
        cx.retransform.set(true);
        return Some(edit(
            n,
            Data::Binary {
                op: op.clone(),
                left: binary(n, op, Rc::clone(left), Rc::clone(rl)),
                right: Rc::clone(rr),
            },
        ));
    }
    // Elsewhere (an optimizer's `make_node(..).optimize(compressor)`), the new left is
    // optimized here, under the stack of `self`. Each round of the loop is
    // `self.transform`'s optimize of `self` again.
    let new_left = |l: N, r: N| {
        let made = binary(n, op, l, r);
        let out = fold(&made, cx);
        cx.transformed(&made, &out);
        out
    };
    // `self.left.transform(compressor)`: a left that no optimizer has seen yet (an
    // optimizer's new binary, as `join` builds) is optimized first; a squeezed one is
    // left alone (`Compressor.before`).
    let transformed_left = if matches!(left.data, Data::Binary { .. })
        && !cx.is_squeezed(left)
        && !cx.is_optimized(left)
    {
        let out = fold(left, cx);
        cx.transformed(left, &out);
        out
    } else {
        Rc::clone(left)
    };
    let mut cur_left = new_left(transformed_left, Rc::clone(rl));
    let mut cur_right = Rc::clone(rr);
    while let Data::Binary {
        op: rop,
        left: rl,
        right: rr,
    } = &cur_right.data
    {
        if rop != op || !lazy && !(is_string(rl) || (is_string(&cur_left) && is_string(rr))) {
            break;
        }
        cur_left = new_left(cur_left, Rc::clone(rl));
        cur_right = Rc::clone(rr);
    }
    Some(edit(
        n,
        Data::Binary {
            op: op.clone(),
            left: cur_left,
            right: cur_right,
        },
    ))
}

fn is_boolean_node(n: &N) -> bool {
    is_boolean(n)
}

/// terser `def_optimize(AST_Binary)` object identity and 32-bit `== 0` / mask checks.
fn fold_cmp_bits(span: &N, op: &str, left: &N, right: &N, cx: &Cx) -> Option<N> {
    if same_object_ref(left, right, cx) {
        return Some(bool_value(span, op.starts_with('='), cx));
    }
    if is_32_bit(left) && is_32_bit(right) {
        // Constant comparisons belong to evaluate. `0 == 0` => `!0` here
        // leaves a switch-built `if` unchanged, so `fold_if` never runs.
        if eval(left, cx).is_some() && eval(right, cx).is_some() {
            return None;
        }
        if num_is_zero(left) {
            return Some(booleanify(span, Rc::clone(right), op.starts_with('!'), cx));
        }
        if num_is_zero(right) {
            return Some(booleanify(span, Rc::clone(left), op.starts_with('!'), cx));
        }
        if let Some(masked) = mask_bits(span, op, left, right, cx) {
            // `best_of(compressor, optimized, self)`.
            let best = crate::size::best_of(crate::unary::first_in_statement(cx), &masked, span);
            if Rc::ptr_eq(&best, &masked) {
                return Some(masked);
            }
        }
    }
    None
}

fn same_object_ref(left: &N, right: &N, cx: &Cx) -> bool {
    let (
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        },
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        },
    ) = (&left.data, &right.data)
    else {
        return false;
    };
    let Some(table) = &cx.syms else {
        return false;
    };
    let Some(idl) = table.def_of(left) else {
        return false;
    };
    let Some(idr) = table.def_of(right) else {
        return false;
    };
    if idl != idr || table.unfixed_ref(left) || table.unfixed_ref(right) {
        return false;
    }
    let Some(fixed) = table.defs.get(idl).and_then(|d| d.fixed.as_ref()) else {
        return false;
    };
    matches!(
        fixed.data,
        Data::Array { .. } | Data::Object { .. } | Data::Func { .. } | Data::Class { .. }
    )
}

fn bool_value(span: &N, truth: bool, cx: &Cx) -> N {
    if cx.opts.booleans && in_boolean_context(cx) {
        num(span, if truth { 1.0 } else { 0.0 })
    } else if cx.opts.booleans {
        unary(span, "!", num(span, if truth { 0.0 } else { 1.0 }))
    } else if truth {
        atom(span, Data::True)
    } else {
        atom(span, Data::False)
    }
}

fn booleanify(span: &N, node: N, truthy: bool, cx: &Cx) -> N {
    if truthy {
        if in_boolean_context(cx) {
            node
        } else {
            unary(span, "!", unary(span, "!", node))
        }
    } else {
        unary(span, "!", node)
    }
}

fn num_is_zero(n: &N) -> bool {
    match &n.data {
        Data::Number { value, .. } => *value == 0.0 && !value.is_nan(),
        _ => false,
    }
}

fn is_32_bit(n: &N) -> bool {
    match &n.data {
        Data::Number { value, .. } => *value == to_int32(*value) as f64,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "~" => is_number(expr),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "+" => is_32_bit(expr),
        Data::Binary { op, left, right }
            if matches!(op.as_str(), "&" | "|" | "^" | "<<" | ">>" | ">>>" | "~") =>
        {
            is_number(left) || is_number(right)
        }
        _ => false,
    }
}

fn mask_bits(span: &N, op: &str, left: &N, right: &N, cx: &Cx) -> Option<N> {
    let (and_op, mask) = if matches!(&left.data, Data::Binary { .. }) {
        (left, right)
    } else if matches!(&right.data, Data::Binary { .. }) {
        (right, left)
    } else {
        return None;
    };
    let Data::Binary {
        op: aop,
        left: al,
        right: ar,
    } = &and_op.data
    else {
        return None;
    };
    if aop != "&" {
        return None;
    }
    let Data::Number { value, .. } = &mask.data else {
        return None;
    };
    if *value != to_int32(*value) as f64 {
        return None;
    }
    let x = if equivalent(al, mask) {
        ar
    } else if equivalent(ar, mask) {
        al
    } else {
        return None;
    };
    let inner = binary(span, "&", Rc::clone(mask), unary(span, "~", Rc::clone(x)));
    Some(booleanify(span, inner, op.starts_with('!'), cx))
}

pub(crate) fn has_side(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Hole
        | Data::This
        | Data::Infinity
        | Data::RegExp { .. } => false,
        Data::Func { .. } => false,
        Data::Array { elements } => elements.iter().any(|e| has_side(e, cx)),
        Data::Object { props } => props.iter().any(|p| prop_side(p, cx)),
        Data::Class { extends, props, .. } => {
            extends.as_ref().is_some_and(|e| has_side(e, cx))
                || props.iter().any(|p| prop_side(p, cx))
        }
        // inference.js `AST_SymbolRef.has_side_effects`: `!is_declared() &&
        // !pure_prop_access_globals.has(name)`.
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        } => !read_is_pure(n, cx),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => matches!(op.as_str(), "delete" | "++" | "--") || has_side(expr, cx),
        Data::Unary { .. } => true,
        Data::Binary { op, left, right } if !is_assign(op) => {
            has_side(left, cx) || has_side(right, cx)
        }
        Data::Seq { exprs } => exprs.iter().any(|e| has_side(e, cx)),
        Data::Cond { cond, cons, alt } => {
            has_side(cond, cx) || has_side(cons, cx) || has_side(alt, cx)
        }
        // `AST_Call`: a pure callee or a pure native method leaves its arguments' effects.
        Data::Call { expr, args, .. }
            if crate::call::is_callee_pure(n)
                || crate::natives::callee_pure_by_options(n, cx)
                || (crate::natives::is_call_pure(expr, cx) && !has_side(expr, cx)) =>
        {
            args.iter().any(|a| has_side(a, cx))
        }
        Data::Spread { expr } => has_side(expr, cx),
        _ => true,
    }
}

fn prop_side(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Prop { key, value, .. } => key_side(key, cx) || has_side(value, cx),
        Data::Field { key, value, .. } => {
            key_side(key, cx) || value.as_ref().is_some_and(|v| has_side(v, cx))
        }
        Data::Spread { expr } => has_side(expr, cx),
        _ => true,
    }
}

fn key_side(key: &ast::Key, cx: &Cx) -> bool {
    match key {
        ast::Key::Computed(expr) => has_side(expr, cx),
        _ => false,
    }
}

fn fold_compare(n: &N, cx: &Cx) -> Option<N> {
    let Data::Binary { op, left, right } = &n.data else {
        return None;
    };
    if cx.opts.comparisons && matches!(op.as_str(), "&&" | "||") {
        if let Some(rewritten) = fold_nullish(n, op, left, right, cx) {
            return Some(rewritten);
        }
    }
    let mut op_s = op.clone();
    let mut left_n = Rc::clone(left);
    let mut right_n = Rc::clone(right);
    if cx.opts.lhs_constants && commutative(&op_s) && is_constant(&right_n) && !is_constant(&left_n)
    {
        let blocked = match &left_n.data {
            Data::Binary { op: left_op, .. } => prec(left_op) >= prec(&op_s),
            _ => false,
        };
        if !blocked {
            std::mem::swap(&mut left_n, &mut right_n);
        }
    }
    if cx.opts.comparisons {
        let strict = op_s == "===" || op_s == "!==";
        if strict && (same_compare_type(&left_n, &right_n) || equivalent(&left_n, &right_n)) {
            op_s.truncate(2);
        }
        let still_strict = op_s.len() == 3 && (op_s == "===" || op_s == "!==");
        if matches!(op_s.as_str(), "==" | "!=" | "===" | "!==") {
            let mut took = false;
            if !still_strict && is_undefined_value(&left_n, cx) {
                left_n = atom(n, Data::Null);
                took = true;
            } else if !still_strict && is_undefined_value(&right_n, cx) {
                right_n = atom(n, Data::Null);
                took = true;
            } else if cx.opts.typeofs {
                if let Some((left, right, op)) = fold_typeof(&left_n, &right_n, &op_s, cx) {
                    left_n = left;
                    right_n = right;
                    op_s = op;
                    took = true;
                }
            }
            // terser `def_optimize(AST_Binary)` `==` / `!=` fall-through:
            // same object ref, and 32-bit compares with `0` or a full mask.
            if !took {
                if let Some(done) = fold_cmp_bits(n, &op_s, &left_n, &right_n, cx) {
                    return Some(done);
                }
            }
        }
    }
    if op_s == *op && Rc::ptr_eq(&left_n, left) && Rc::ptr_eq(&right_n, right) {
        None
    } else {
        // keep: the comparison edits `self.operator` / `self.left` / `self.right` in place
        // (index.js 2271-2333). Its new `null` / `void 0` are spanned on `n` here, on the
        // replaced operand in terser.
        Some(edit(
            n,
            Data::Binary {
                op: op_s,
                left: left_n,
                right: right_n,
            },
        ))
    }
}

fn fold_nullish(span: &N, op: &str, left: &N, right: &N, cx: &Cx) -> Option<N> {
    let want = if op == "&&" { "!==" } else { "===" };
    let (chain, cmp_l): (Option<N>, &N) = match &left.data {
        Data::Binary {
            op: chain_op,
            left: chain_left,
            right: chain_right,
        } if chain_op == op => (Some(Rc::clone(chain_left)), chain_right),
        _ => (None, left),
    };
    let Data::Binary {
        op: left_op,
        left: left_l,
        right: left_r,
    } = &cmp_l.data
    else {
        return None;
    };
    let Data::Binary {
        op: right_op,
        left: right_l,
        right: right_r,
    } = &right.data
    else {
        return None;
    };
    if left_op != want
        || right_op != want
        || crate::conditional::has_side_effects(left_r, cx)
        || !equivalent(left_r, right_r)
    {
        return None;
    }
    let paired = is_undefined_value(left_l, cx) && matches!(right_l.data, Data::Null)
        || matches!(left_l.data, Data::Null) && is_undefined_value(right_l, cx);
    if !paired {
        return None;
    }
    let combined_op = if want == "===" { "==" } else { "!=" };
    let combined = binary(span, combined_op, atom(span, Data::Null), Rc::clone(left_r));
    Some(match chain {
        Some(chain) => binary(span, op, chain, combined),
        None => combined,
    })
}

fn fold_typeof(left: &N, right: &N, op: &str, cx: &Cx) -> Option<(N, N, String)> {
    let strict = if op.len() == 2 {
        format!("{op}=")
    } else {
        op.to_string()
    };
    if let Data::String { value, .. } = &left.data {
        if value == "undefined" {
            if let Data::Unary {
                op: top,
                expr,
                prefix: true,
            } = &right.data
            {
                if top == "typeof" && typeof_target_ok(expr, cx) {
                    return Some((void0(left), Rc::clone(expr), strict));
                }
            }
        }
    }
    if let Data::Unary {
        op: top,
        expr,
        prefix: true,
    } = &left.data
    {
        if top == "typeof" {
            if let Data::String { value, .. } = &right.data {
                if value == "undefined" && typeof_target_ok(expr, cx) {
                    return Some((Rc::clone(expr), void0(right), strict));
                }
            }
        }
    }
    None
}

fn typeof_target_ok(expr: &N, cx: &Cx) -> bool {
    match &expr.data {
        Data::Symbol {
            name,
            kind: ast::SymKind::Ref,
            ..
        } => cx.declared_ref(expr, name),
        Data::Dot { .. } | Data::Sub { .. } => !cx.opts.ie8,
        _ => true,
    }
}

fn commutative(op: &str) -> bool {
    matches!(op, "==" | "===" | "!=" | "!==" | "*" | "&" | "|" | "^")
}

fn prec(op: &str) -> i32 {
    match op {
        "**" => 15,
        "*" | "/" | "%" => 14,
        "+" | "-" => 13,
        "<<" | ">>" | ">>>" => 12,
        "<" | "<=" | ">" | ">=" | "in" | "instanceof" => 11,
        "==" | "!=" | "===" | "!==" => 10,
        "&" => 9,
        "^" => 8,
        "|" => 7,
        "&&" => 6,
        "||" | "??" => 5,
        _ => 0,
    }
}

pub(crate) fn is_constant(n: &N) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity => true,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => matches!(op.as_str(), "!" | "~" | "-" | "+" | "void") && is_constant(expr),
        _ => false,
    }
}

fn is_undefined_value(n: &N, cx: &Cx) -> bool {
    if crate::unary::has_undefined_flag(n) {
        return true;
    }
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" && is_pure(expr) => true,
        Data::Symbol {
            name,
            kind: ast::SymKind::Ref,
            ..
        } if name == "undefined" && !cx.declared_ref(n, name) => true,
        _ => false,
    }
}

fn read_is_pure(n: &N, cx: &Cx) -> bool {
    match &n.data {
        // inference.js `AST_SymbolRef.has_side_effects`: a declared name, or
        // one of `pure_prop_access_globals`, is pure.
        Data::Symbol {
            name,
            kind: ast::SymKind::Ref,
            ..
        } => {
            if let Some(table) = &cx.syms {
                if let Some(id) = table.def_of(n) {
                    return !table.defs[id].undeclared
                        || ["Number", "String", "Array", "Object", "Function", "Promise"]
                            .contains(&name.as_str())
                        || crate::natives::declared_global(name, cx);
                }
            }
            cx.shadowed(name)
        }
        _ => is_pure(n),
    }
}

fn same_compare_type(left: &N, right: &N) -> bool {
    is_string(left) && is_string(right)
        || is_number(left) && is_number(right)
        || is_bigint(left) && is_bigint(right)
        || is_boolean(left) && is_boolean(right)
}

/// terser `inference.js` `is_boolean`.
fn is_boolean(n: &N) -> bool {
    match &n.data {
        Data::True | Data::False => true,
        Data::Unary {
            op, prefix: true, ..
        } => matches!(op.as_str(), "!" | "delete"),
        Data::Binary { op, left, right } => {
            matches!(
                op.as_str(),
                "in" | "instanceof" | "==" | "!=" | "===" | "!==" | "<" | "<=" | ">" | ">="
            ) || matches!(op.as_str(), "&&" | "||" | "??") && is_boolean(left) && is_boolean(right)
        }
        Data::Cond { cons, alt, .. } => is_boolean(cons) && is_boolean(alt),
        Data::Assign {
            op,
            logical: false,
            right,
            ..
        } if op == "=" => is_boolean(right),
        Data::Seq { exprs } => exprs.last().is_some_and(is_boolean),
        _ => false,
    }
}

/// terser `is_boolean()`.
pub(crate) fn is_boolean_expr(n: &N) -> bool {
    is_boolean(n)
}

pub(crate) fn is_number(n: &N) -> bool {
    match &n.data {
        Data::Number { .. } => true,
        Data::Unary { op, expr, .. } => {
            matches!(op.as_str(), "+" | "-" | "~" | "++" | "--") && is_number(expr)
        }
        Data::Binary { op, left, right } => {
            if op == "+" {
                is_number(left) && is_number_or_bigint(right)
                    || is_number(right) && is_number_or_bigint(left)
            } else if matches!(
                op.as_str(),
                "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>"
            ) {
                is_number(left) || is_number(right)
            } else {
                false
            }
        }
        Data::Assign { op, right, .. } => {
            (op == "="
                || matches!(
                    op.strip_suffix('='),
                    Some("-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>")
                ))
                && is_number(right)
        }
        Data::Seq { exprs } => exprs.last().is_some_and(is_number),
        Data::Cond { cons, alt, .. } => is_number(cons) && is_number(alt),
        _ => false,
    }
}

/// terser `inference.js` `is_number_or_bigint`.
fn is_number_or_bigint(n: &N) -> bool {
    const NUMERIC: &[&str] = &["-", "*", "/", "%", "&", "|", "^", "<<", ">>"];
    match &n.data {
        Data::Number { .. } | Data::BigInt { .. } => true,
        Data::Unary { op, .. } => matches!(op.as_str(), "+" | "-" | "~" | "++" | "--"),
        Data::Binary { op, left, right } => {
            if op == "+" {
                is_number_or_bigint(left) && is_number_or_bigint(right)
            } else {
                NUMERIC.contains(&op.as_str())
            }
        }
        Data::Assign { op, right, .. } => {
            NUMERIC.contains(&op.trim_end_matches('=')) && op != "="
                || op == "=" && is_number_or_bigint(right)
        }
        Data::Seq { exprs } => exprs.last().is_some_and(is_number_or_bigint),
        Data::Cond { cons, alt, .. } => is_number_or_bigint(cons) && is_number_or_bigint(alt),
        _ => false,
    }
}

fn is_bigint(n: &N) -> bool {
    matches!(n.data, Data::BigInt { .. })
}

/// terser `inference.js` `is_string`.
pub(crate) fn is_string(n: &N) -> bool {
    match &n.data {
        Data::String { .. } | Data::Template { .. } => true,
        Data::Unary {
            op, prefix: true, ..
        } => op == "typeof",
        Data::Binary { op, left, right } if op == "+" => is_string(left) || is_string(right),
        Data::Assign { op, right, .. } => (op == "=" || op == "+=") && is_string(right),
        Data::Seq { exprs } => exprs.last().is_some_and(is_string),
        Data::Cond { cons, alt, .. } => is_string(cons) && is_string(alt),
        _ => false,
    }
}

fn equivalent(a: &N, b: &N) -> bool {
    equivalent_to(a, b)
}

/// terser `lib/equivalent-to.js` `equivalent_to`: both trees walked in
/// `_children_backwards` order, each pair of nodes compared by `shallow_cmp`.
pub(crate) fn equivalent_to(a: &N, b: &N) -> bool {
    let mut s1: Vec<N> = vec![Rc::clone(a)];
    let mut s2: Vec<N> = vec![Rc::clone(b)];
    while let (Some(n1), Some(n2)) = (s1.pop(), s2.pop()) {
        if !shallow_cmp(&n1, &n2) {
            return false;
        }
        ast::children_backwards(&n1, &mut |c| s1.push(Rc::clone(c)));
        ast::children_backwards(&n2, &mut |c| s2.push(Rc::clone(c)));
        if s1.len() != s2.len() {
            return false;
        }
    }
    s1.is_empty() && s2.is_empty()
}

/// terser `equivalent-to.js` `shallow_cmp`: the same `TYPE`, then the node's own fields.
/// A field holding a node (`AST_If.alternative`, `AST_VarDef.value`, ...) compares by
/// identity there.
fn shallow_cmp(a: &N, b: &N) -> bool {
    if ast::terser_type(a) != ast::terser_type(b) {
        return false;
    }
    let same = |x: &Option<N>, y: &Option<N>| match (x, y) {
        (None, None) => true,
        (Some(x), Some(y)) => x.id() == y.id(),
        _ => false,
    };
    let same_list = |x: &Option<Vec<N>>, y: &Option<Vec<N>>| match (x, y) {
        (None, None) => true,
        (Some(x), Some(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| x.id() == y.id()),
        _ => false,
    };
    match (&a.data, &b.data) {
        (Data::Directive { value: v1, .. }, Data::Directive { value: v2, .. }) => v1 == v2,
        (Data::Labeled { label: l1, .. }, Data::Labeled { label: l2, .. }) => {
            sym_name(l1) == sym_name(l2)
        }
        (
            Data::For {
                init: i1,
                cond: c1,
                step: t1,
                ..
            },
            Data::For {
                init: i2,
                cond: c2,
                step: t2,
                ..
            },
        ) => same(i1, i2) && same(c1, c2) && same(t1, t2),
        (
            Data::Func {
                async_: a1,
                generator: g1,
                ..
            },
            Data::Func {
                async_: a2,
                generator: g2,
                ..
            },
        ) => a1 == a2 && g1 == g2,
        (Data::Destructuring { array: a1, .. }, Data::Destructuring { array: a2, .. }) => a1 == a2,
        // `AST_TemplateSegment` is `Seg::Cooked` data here: its `value` is compared in place.
        (Data::Template { segments: s1 }, Data::Template { segments: s2 }) => {
            s1.len() == s2.len()
                && s1.iter().zip(s2).all(|pair| match pair {
                    (Seg::Cooked { value: v1, .. }, Seg::Cooked { value: v2, .. }) => v1 == v2,
                    (Seg::Expr(_), Seg::Expr(_)) => true,
                    _ => false,
                })
        }
        (Data::Yield { star: s1, .. }, Data::Yield { star: s2, .. }) => s1 == s2,
        (Data::If { alt: a1, .. }, Data::If { alt: a2, .. }) => same(a1, a2),
        (
            Data::Try {
                body: b1,
                catch: c1,
                finally: f1,
            },
            Data::Try {
                body: b2,
                catch: c2,
                finally: f2,
            },
        ) => b1.id() == b2.id() && same(c1, c2) && same(f1, f2),
        (Data::Catch { arg: a1, .. }, Data::Catch { arg: a2, .. }) => same(a1, a2),
        (Data::VarDef { value: v1, .. }, Data::VarDef { value: v2, .. }) => same(v1, v2),
        (
            Data::Import {
                imported_name: n1,
                imported_names: l1,
                attributes: t1,
                ..
            },
            Data::Import {
                imported_name: n2,
                imported_names: l2,
                attributes: t2,
                ..
            },
        ) => same(n1, n2) && same_list(l1, l2) && same(t1, t2),
        (
            Data::Export {
                is_default: d1,
                names: n1,
                value: v1,
                definition: f1,
                module_name: m1,
                attributes: t1,
            },
            Data::Export {
                is_default: d2,
                names: n2,
                value: v2,
                definition: f2,
                module_name: m2,
                attributes: t2,
            },
        ) => {
            d1 == d2
                && same_list(n1, n2)
                && same(v1, v2)
                && same(f1, f2)
                && same(m1, m2)
                && same(t1, t2)
        }
        (
            Data::Dot {
                prop: p1,
                quote: q1,
                private: false,
                ..
            },
            Data::Dot {
                prop: p2,
                quote: q2,
                private: false,
                ..
            },
        ) => p1 == p2 && q1.is_some() == q2.is_some(),
        (Data::Dot { prop: p1, .. }, Data::Dot { prop: p2, .. }) => p1 == p2,
        (Data::Unary { op: o1, .. }, Data::Unary { op: o2, .. })
        | (Data::Binary { op: o1, .. }, Data::Binary { op: o2, .. })
        | (Data::Assign { op: o1, .. }, Data::Assign { op: o2, .. }) => o1 == o2,
        (
            Data::Prop {
                method: None,
                key: k1,
                ..
            },
            Data::Prop {
                method: None,
                key: k2,
                ..
            },
        ) => match (k1, k2) {
            // `this.key === other.key && this.quote === other.quote`: a computed key is a node.
            (
                Key::Static {
                    name: n1,
                    quote: q1,
                },
                Key::Static {
                    name: n2,
                    quote: q2,
                },
            ) => n1 == n2 && q1 == q2,
            (Key::Computed(x), Key::Computed(y)) => x.id() == y.id(),
            (Key::Private(n1), Key::Private(n2)) => n1 == n2,
            _ => false,
        },
        // Getter, setter, concise and private methods: `static`; the `AST_SymbolMethod` key
        // is a child in terser and `Key::Static` data here.
        (
            Data::Prop {
                key: k1,
                static_: s1,
                ..
            },
            Data::Prop {
                key: k2,
                static_: s2,
                ..
            },
        ) => {
            s1 == s2
                && match (k1, k2) {
                    (Key::Static { name: n1, .. }, Key::Static { name: n2, .. })
                    | (Key::Private(n1), Key::Private(n2)) => n1 == n2,
                    (Key::Computed(_), Key::Computed(_)) => true,
                    _ => false,
                }
        }
        (
            Data::Class {
                name: n1,
                extends: e1,
                ..
            },
            Data::Class {
                name: n2,
                extends: e2,
                ..
            },
        ) => same(n1, n2) && same(e1, e2),
        (
            Data::Field {
                key: k1,
                static_: s1,
                ..
            },
            Data::Field {
                key: k2,
                static_: s2,
                ..
            },
        ) => {
            s1 == s2
                && match (k1, k2) {
                    (Key::Static { name: n1, .. }, Key::Static { name: n2, .. }) => n1 == n2,
                    _ => true,
                }
        }
        (Data::Symbol { name: n1, .. }, Data::Symbol { name: n2, .. }) => n1 == n2,
        (Data::String { value: v1, .. }, Data::String { value: v2, .. }) => v1 == v2,
        // `AST_NaN` is an atom (always equal); a folded `NaN` is a `Number` here.
        (Data::Number { value: v1, .. }, Data::Number { value: v2, .. }) => {
            v1 == v2 || v1.is_nan() && v2.is_nan()
        }
        (Data::BigInt { value: v1 }, Data::BigInt { value: v2 }) => v1 == v2,
        (
            Data::RegExp {
                source: s1,
                flags: f1,
            },
            Data::RegExp {
                source: s2,
                flags: f2,
            },
        ) => s1 == s2 && f1 == f2,
        _ => true,
    }
}

fn sym_name(n: &N) -> Option<&str> {
    match &n.data {
        Data::Symbol { name, .. } => Some(name),
        _ => None,
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_Dot)` and `def_optimize(AST_Sub)`.
fn fold_prop_access(n: &N, cx: &Cx) -> Option<N> {
    match &n.data {
        Data::Sub { .. } => fold_sub(n, cx, 0),
        Data::Dot { .. } => fold_dot(n, cx, 0),
        _ => None,
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_Sub)`.
fn fold_sub(n: &N, cx: &Cx, depth: u8) -> Option<N> {
    if depth > 6 {
        return None;
    }
    let Data::Sub {
        expr,
        prop,
        optional,
    } = &n.data
    else {
        return None;
    };
    let mut prop_node = Rc::clone(prop);
    let mut evaluated = false;
    let mut property = String::new();
    if cx.opts.properties && cx.opts.evaluate {
        if let Some(lit) = eval(prop, cx) {
            // Only a string key goes through `parseFloat`; a bigint or a `RegExp` stays that
            // value (`make_node_from_constant(key, prop)`), its string is `"" + key`.
            let (constant, key_string) = if matches!(lit, Lit::BigInt(_) | Lit::RegExp(..)) {
                (lit_node(prop, lit.clone(), cx), lit_text(&lit))
            } else {
                let key = normalize_prop_key(lit);
                (
                    lit_node(prop, prop_key_lit(&key), cx),
                    prop_key_string(&key),
                )
            };
            prop_node = crate::size::best_of_expression(prop, &constant);
            property = key_string;
            evaluated = true;
            if is_basic_ident(&property) && property.len() <= crate::size::size(&prop_node) + 1 {
                let quote = match &prop_node.data {
                    Data::String { quote, .. } => Some(*quote),
                    _ => None,
                };
                let dot = atom(
                    n,
                    Data::Dot {
                        expr: Rc::clone(expr),
                        prop: property,
                        optional: *optional,
                        quote,
                        private: false,
                    },
                );
                return Some(fold_dot(&dot, cx, depth + 1).unwrap_or(dot));
            }
        }
    }
    if let Some(sym) = crate::unary::opt_arguments(n, expr, &prop_node, cx) {
        return Some(sym);
    }
    if cx.in_lhs {
        return changed_sub(n, expr, &prop_node, *optional, prop);
    }
    if evaluated && cx.opts.properties {
        if let Some(flat) = flatten_object(expr, &property, n, cx) {
            return Some(fold_sub(&flat, cx, depth + 1).unwrap_or(flat));
        }
    }
    if let Some(extracted) = extract_array(n, expr, &prop_node, cx) {
        return Some(extracted);
    }
    // `var ev = self.evaluate(compressor)`, then `make_node_from_constant` and `best_of`.
    let changed = changed_sub(n, expr, &prop_node, *optional, prop);
    if cx.opts.evaluate {
        let cur = changed.clone().unwrap_or_else(|| Rc::clone(n));
        if let Some(folded) = eval_raw(&cur, cx).and_then(|lit| finish_constant(&cur, lit, cx)) {
            return Some(folded);
        }
    }
    changed
}

fn changed_sub(span: &N, expr: &N, prop: &N, optional: bool, orig_prop: &N) -> Option<N> {
    if Rc::ptr_eq(prop, orig_prop) {
        return None;
    }
    // keep: `self.property = best_of_expression(..)` (def_optimize(AST_Sub)).
    Some(edit(
        span,
        Data::Sub {
            expr: Rc::clone(expr),
            prop: Rc::clone(prop),
            optional,
        },
    ))
}

/// terser `lib/compress/index.js` `def_optimize(AST_Dot)`.
fn fold_dot(n: &N, cx: &Cx, depth: u8) -> Option<N> {
    if depth > 6 {
        return None;
    }
    let Data::Dot { expr, private, .. } = &n.data else {
        return None;
    };
    if cx.in_lhs || *private {
        return None;
    }
    // `unsafe_proto`: `Array.prototype.x` is `[].x` (the expression is replaced in place).
    let proto = unsafe_proto(expr, cx);
    let edited = proto.as_ref().map(|e| {
        let Data::Dot {
            prop,
            optional,
            quote,
            private,
            ..
        } = &n.data
        else {
            unreachable!()
        };
        edit(
            n,
            Data::Dot {
                expr: Rc::clone(e),
                prop: prop.clone(),
                optional: *optional,
                quote: *quote,
                private: *private,
            },
        )
    });
    let n = edited.as_ref().unwrap_or(n);
    let Data::Dot { expr, prop, .. } = &n.data else {
        return None;
    };
    if cx.opts.properties && !skip_flatten(cx) {
        if let Some(flat) = flatten_object(expr, prop, n, cx) {
            return Some(fold_sub(&flat, cx, depth + 1).unwrap_or(flat));
        }
    }
    // A chain `a.b.c` evaluates at the outer access. The middle read stays.
    if expr.is_prop_access() && cx.parent().is_some_and(|p| p.is_prop_access()) {
        return edited;
    }
    if cx.opts.evaluate {
        if let Some(folded) = eval_raw(n, cx).and_then(|lit| finish_constant(n, lit, cx)) {
            return Some(folded);
        }
    }
    edited
}

/// terser `def_optimize(AST_Dot)` `unsafe_proto`: the new expression for
/// `<Global>.prototype`.
fn unsafe_proto(expr: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.unsafe_proto {
        return None;
    }
    let Data::Dot {
        expr: global, prop, ..
    } = &expr.data
    else {
        return None;
    };
    if prop != "prototype" {
        return None;
    }
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &global.data
    else {
        return None;
    };
    if cx.declared_ref(global, name) {
        return None;
    }
    Some(match name.as_str() {
        "Array" => atom(
            expr,
            Data::Array {
                elements: Vec::new(),
            },
        ),
        // `make_empty_function`.
        "Function" => atom(
            expr,
            Data::Func {
                kind: FuncKind::Expr,
                name: None,
                args: Vec::new(),
                body: Vec::new(),
                async_: false,
                generator: false,
            },
        ),
        "Number" => num(expr, 0.0),
        "Object" => atom(expr, Data::Object { props: Vec::new() }),
        "RegExp" => atom(
            expr,
            Data::RegExp {
                source: "t".into(),
                flags: String::new(),
            },
        ),
        "String" => string(expr, String::new()),
        _ => return None,
    })
}

/// terser `lib/compress/index.js` `AST_PropAccess.flatten_object`.
fn flatten_object(expr: &N, key: &str, span: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.properties || key == "__proto__" {
        return None;
    }
    let Data::Object { props } = &expr.data else {
        return None;
    };
    // `arrows`: a concise method that is not a generator is flattenable too.
    let arrows = cx.opts.unsafe_arrows && cx.opts.ecma >= 2015;
    let flattenable = |p: &N| {
        plain_keyval(p)
            || arrows
                && matches!(&p.data, Data::Prop { method: Some(ast::MethodKind::Method), key: Key::Static { .. }, generator: false, value, .. }
                    if !matches!(value.data, Data::Func { generator: true, .. }))
    };
    if props.is_empty() || !props.iter().all(flattenable) {
        return None;
    }
    let mut found = None;
    for (i, prop) in props.iter().enumerate().rev() {
        let Data::Prop { key: prop_key, .. } = &prop.data else {
            return None;
        };
        let Key::Static { name, .. } = prop_key else {
            return None;
        };
        if name == key {
            found = Some(i);
            break;
        }
    }
    let i = found?;
    let Data::Prop { value, .. } = &props[i].data else {
        return None;
    };
    if !safe_to_flatten(value, cx) {
        return None;
    }
    let elements = props
        .iter()
        .map(|prop| match &prop.data {
            // `v instanceof AST_Accessor`: `make_node(AST_Function, v, v)`.
            Data::Prop {
                method: Some(_),
                value,
                async_,
                ..
            } => match &value.data {
                Data::Func {
                    args,
                    body,
                    async_: fn_async,
                    ..
                } => {
                    let f = atom(
                        value,
                        Data::Func {
                            kind: FuncKind::Expr,
                            name: None,
                            args: args.clone(),
                            body: body.clone(),
                            async_: *fn_async || *async_,
                            generator: false,
                        },
                    );
                    if let Some(table) = cx.syms.as_ref() {
                        table.copy_binding(value, &f);
                    }
                    f
                }
                _ => Rc::clone(value),
            },
            Data::Prop { value, .. } => Rc::clone(value),
            _ => unreachable!(),
        })
        .collect();
    Some(atom(
        span,
        Data::Sub {
            expr: atom(expr, Data::Array { elements }),
            prop: num(span, i as f64),
            optional: false,
        },
    ))
}

fn plain_keyval(n: &N) -> bool {
    matches!(
        n.data,
        Data::Prop {
            method: None,
            key: Key::Static { .. },
            ..
        }
    )
}

/// terser `lib/compress/index.js` `safe_to_flatten`.
fn safe_to_flatten(value: &N, cx: &Cx) -> bool {
    let resolved = if matches!(
        value.data,
        Data::Symbol {
            kind: SymKind::Ref,
            ..
        }
    ) {
        match fixed_of(value, cx) {
            Some(v) => v,
            None => return false,
        }
    } else {
        value
    };
    if matches!(resolved.data, Data::Func { .. }) && contains_this(resolved) {
        return cx
            .parent()
            .is_some_and(|p| matches!(p.data, Data::Call { is_new: true, .. }));
    }
    true
}

fn fixed_of<'a>(n: &N, cx: &'a Cx) -> Option<&'a N> {
    let table = cx.syms.as_ref()?;
    let id = table.def_of(n)?;
    if table.unfixed_ref(n) {
        return None;
    }
    table.defs.get(id)?.fixed.as_ref()
}

/// terser `lib/compress/inference.js` `contains_this`. Nested functions hide their own `this`.
pub(crate) fn contains_this(root: &N) -> bool {
    fn rec(n: &N) -> bool {
        match &n.data {
            // `AST_Super` is an `AST_This`.
            Data::This | Data::Super => return true,
            Data::Func { kind, .. } if *kind != FuncKind::Arrow => return false,
            Data::Class { .. } => return false,
            _ => {}
        }
        any_child(n, rec)
    }
    match &root.data {
        // `walk(this, ..)` reaches the parameters: a default value can read `this`.
        Data::Func { args, body, .. } => args.iter().any(rec) || body.iter().any(rec),
        Data::Class { .. } => false,
        _ => rec(root),
    }
}

fn any_child(n: &N, mut f: impl FnMut(&N) -> bool) -> bool {
    let mut hit = false;
    let mut go = |c: &N| {
        if !hit {
            hit = f(c);
        }
    };
    match &n.data {
        Data::Toplevel { body }
        | Data::Block { body }
        | Data::StaticBlock { body }
        | Data::Default { body } => {
            body.iter().for_each(&mut go);
        }
        Data::Simple { body }
        | Data::Throw { value: body }
        | Data::Spread { expr: body }
        | Data::Chain { expr: body }
        | Data::Await { expr: body }
        | Data::Unary { expr: body, .. }
        | Data::Dot { expr: body, .. }
        | Data::Finally { body } => go(body),
        Data::Return { value } | Data::Yield { expr: value, .. } => {
            if let Some(v) = value {
                go(v);
            }
        }
        Data::Labeled { label, body } => {
            go(label);
            go(body);
        }
        Data::Do { body, cond }
        | Data::While {
            cond: body,
            body: cond,
        } => {
            go(body);
            go(cond);
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(v) = init {
                go(v);
            }
            if let Some(v) = cond {
                go(v);
            }
            if let Some(v) = step {
                go(v);
            }
            go(body);
        }
        Data::ForIn { init, object, body }
        | Data::ForOf {
            init, object, body, ..
        } => {
            go(init);
            go(object);
            go(body);
        }
        Data::With { expr, body } => {
            go(expr);
            go(body);
        }
        Data::Catch { arg, body } => {
            if let Some(arg) = arg {
                go(arg);
            }
            go(body);
        }
        Data::If { cond, body, alt } => {
            go(cond);
            go(body);
            if let Some(a) = alt {
                go(a);
            }
        }
        Data::Switch { expr, body } => {
            go(expr);
            body.iter().for_each(&mut go);
        }
        Data::Case { expr, body } => {
            go(expr);
            body.iter().for_each(&mut go);
        }
        Data::Try {
            body,
            catch,
            finally,
        } => {
            go(body);
            if let Some(v) = catch {
                go(v);
            }
            if let Some(v) = finally {
                go(v);
            }
        }
        Data::Defs { defs, .. } => defs.iter().for_each(&mut go),
        Data::VarDef { name, value } => {
            go(name);
            if let Some(v) = value {
                go(v);
            }
        }
        Data::Func {
            name, args, body, ..
        } => {
            if let Some(name) = name {
                go(name);
            }
            args.iter().for_each(&mut go);
            body.iter().for_each(&mut go);
        }
        Data::Class {
            name,
            extends,
            props,
            ..
        } => {
            if let Some(name) = name {
                go(name);
            }
            if let Some(e) = extends {
                go(e);
            }
            props.iter().for_each(&mut go);
        }
        Data::Array { elements } | Data::Seq { exprs: elements } => {
            elements.iter().for_each(&mut go);
        }
        Data::Object { props } => props.iter().for_each(&mut go),
        Data::Prop { key, value, .. } => {
            if let Key::Computed(e) = key {
                go(e);
            }
            go(value);
        }
        Data::Field { key, value, .. } => {
            if let Key::Computed(e) = key {
                go(e);
            }
            if let Some(v) = value {
                go(v);
            }
        }
        Data::Sub { expr, prop, .. } => {
            go(expr);
            go(prop);
        }
        Data::Call { expr, args, .. } => {
            go(expr);
            args.iter().for_each(&mut go);
        }
        Data::Binary { left, right, .. }
        | Data::Assign { left, right, .. }
        | Data::DefaultAssign { left, right }
        | Data::PrivateIn {
            key: left,
            value: right,
        } => {
            go(left);
            go(right);
        }
        Data::Cond { cond, cons, alt } => {
            go(cond);
            go(cons);
            go(alt);
        }
        Data::Template { segments } => {
            for seg in segments {
                if let Seg::Expr(e) = seg {
                    go(e);
                }
            }
        }
        Data::TaggedTemplate { tag, template } => {
            go(tag);
            go(template);
        }
        Data::Destructuring { names, .. } => names.iter().for_each(&mut go),
        _ => {}
    }
    hit
}

/// terser `lib/compress/index.js` `def_optimize(AST_Sub)` array-index arm.
/// terser `def_optimize(AST_Sub)` `FLATTEN`: `[a, b, c][1]`. The elements after the index
/// keep their side effects; when none has any the result is the sequence of the earlier
/// side effects and the element, else an array of what is left indexed again.
fn extract_array(span: &N, expr: &N, prop: &N, cx: &Cx) -> Option<N> {
    use crate::conditional::has_side_effects;
    use crate::unary::drop_side_effect_free;
    if !(cx.opts.properties && cx.opts.side_effects) {
        return None;
    }
    let Data::Number { value, .. } = &prop.data else {
        return None;
    };
    let Data::Array { elements } = &expr.data else {
        return None;
    };
    let index = array_index(*value).filter(|i| *i < elements.len())?;
    let ret_value = &elements[index];
    if !safe_to_flatten(ret_value, cx) {
        return None;
    }
    let mut flatten = true;
    let mut values: std::collections::VecDeque<N> = std::collections::VecDeque::new();
    for el in elements[index + 1..].iter().rev() {
        if let Some(value) = drop_side_effect_free(el, cx, false) {
            if flatten && has_side_effects(&value, cx) {
                flatten = false;
            }
            values.push_front(value);
        }
    }
    if matches!(ret_value.data, Data::Spread { .. }) {
        return None;
    }
    let ret_value = if matches!(ret_value.data, Data::Hole) {
        void0(ret_value)
    } else {
        Rc::clone(ret_value)
    };
    if !flatten {
        values.push_front(Rc::clone(&ret_value));
    }
    let mut new_index = index;
    for el in elements[..index].iter().rev() {
        if matches!(el.data, Data::Spread { .. }) {
            return None;
        }
        match drop_side_effect_free(el, cx, false) {
            Some(value) => values.push_front(value),
            None => new_index -= 1,
        }
    }
    if flatten {
        values.push_back(ret_value);
        return Some(crate::sequence::make_and_optimize(
            span,
            values.into_iter().collect(),
            cx,
        ));
    }
    let array = atom(
        expr,
        Data::Array {
            elements: values.into_iter().collect(),
        },
    );
    Some(atom(
        span,
        Data::Sub {
            expr: array,
            prop: num(prop, new_index as f64),
            optional: false,
        },
    ))
}

fn array_index(n: f64) -> Option<usize> {
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > usize::MAX as f64 {
        return None;
    }
    let i = n as usize;
    if i as f64 == n {
        Some(i)
    } else {
        None
    }
}

fn make_seq(span: &N, exprs: Vec<N>) -> N {
    let mut flat = Vec::new();
    for e in exprs {
        if let Data::Seq { exprs } = &e.data {
            flat.extend(exprs.iter().cloned());
        } else {
            flat.push(e);
        }
    }
    sequence(span, flat)
}

fn skip_flatten(cx: &Cx) -> bool {
    cx.parent()
        .is_some_and(|p| matches!(p.data, Data::Call { .. }) && has_noinline(p))
}

fn has_noinline(n: &N) -> bool {
    n.has_annotation(ast::ANN_NOINLINE)
}

enum PropKey {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Undef,
}

/// terser `lib/compress/index.js` `def_optimize(AST_Sub)` string-key rewrite.
fn normalize_prop_key(lit: Lit) -> PropKey {
    match lit {
        Lit::Str(s) if s == "undefined" => PropKey::Undef,
        Lit::Str(s) => {
            if let Some(n) = canonical_number(&s) {
                PropKey::Num(n)
            } else {
                PropKey::Str(s)
            }
        }
        Lit::Num(n) => PropKey::Num(n),
        Lit::Bool(b) => PropKey::Bool(b),
        Lit::Null => PropKey::Null,
        Lit::Undef => PropKey::Undef,
        Lit::BigInt(n) => normalize_prop_key(Lit::Str(n.to_string())),
        lit @ (Lit::RegExp(..) | Lit::Array(_) | Lit::Object(_) | Lit::Func(_)) => {
            normalize_prop_key(Lit::Str(crate::natives::to_string(&lit)))
        }
    }
}

fn prop_key_lit(key: &PropKey) -> Lit {
    match key {
        PropKey::Str(s) => Lit::Str(s.clone()),
        PropKey::Num(n) => Lit::Num(*n),
        PropKey::Bool(b) => Lit::Bool(*b),
        PropKey::Null => Lit::Null,
        PropKey::Undef => Lit::Undef,
    }
}

fn prop_key_string(key: &PropKey) -> String {
    match key {
        PropKey::Str(s) => s.clone(),
        PropKey::Num(n) => js_num_tostring(*n),
        PropKey::Bool(true) => "true".into(),
        PropKey::Bool(false) => "false".into(),
        PropKey::Null => "null".into(),
        PropKey::Undef => "undefined".into(),
    }
}

/// `parseFloat(key).toString() == key`.
fn canonical_number(key: &str) -> Option<f64> {
    if key.is_empty() {
        return None;
    }
    let n: f64 = key.parse().ok()?;
    if js_num_tostring(n) == key {
        Some(n)
    } else {
        None
    }
}

/// JavaScript `Number.prototype.toString`.
pub(crate) fn js_num_tostring(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity".into()
        } else {
            "Infinity".into()
        };
    }
    let neg = n.is_sign_negative();
    let mut buf = ryu::Buffer::new();
    let body = reformat_ryu(buf.format_finite(n.abs()));
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

fn reformat_ryu(raw: &str) -> String {
    let (mant, exp10) = match raw.split_once('e') {
        Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
        None => (raw, 0),
    };
    let mut digits = String::new();
    let mut point = None;
    for c in mant.chars() {
        if c == '.' {
            point = Some(digits.len());
        } else if c.is_ascii_digit() {
            digits.push(c);
        }
    }
    if digits.is_empty() {
        return "0".into();
    }
    let point = point.unwrap_or(digits.len());
    let mut exp = exp10 - (digits.len() as i32 - point as i32);
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
        exp += 1;
    }
    let leading = digits.chars().take_while(|c| *c == '0').count();
    if leading > 0 {
        if leading == digits.len() {
            return "0".into();
        }
        digits = digits[leading..].to_string();
    }
    let k = digits.len() as i32;
    let n = exp + k;
    if k <= n && n <= 21 {
        let mut out = digits;
        for _ in 0..(n - k) {
            out.push('0');
        }
        return out;
    }
    if n > 0 && n <= 21 {
        let n = n as usize;
        let mut out = String::new();
        out.push_str(&digits[..n]);
        out.push('.');
        out.push_str(&digits[n..]);
        return out;
    }
    if n > -6 && n <= 0 {
        let mut out = String::from("0.");
        for _ in 0..(-n) {
            out.push('0');
        }
        out.push_str(&digits);
        return out;
    }
    let exp_s = format_exp(n - 1);
    if k == 1 {
        format!("{digits}{exp_s}")
    } else {
        format!("{}.{}{exp_s}", &digits[..1], &digits[1..])
    }
}

fn format_exp(exp: i32) -> String {
    if exp >= 0 {
        format!("e+{exp}")
    } else {
        format!("e{exp}")
    }
}

fn list_overhead(len: usize) -> usize {
    len.saturating_sub(1)
}

/// terser `lib/compress/inference.js` `has_side_effects` for receivers and array elements.
fn expr_has_side_effects(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::BigInt { .. }
        | Data::RegExp { .. }
        | Data::This
        | Data::Func { .. } => false,
        Data::Hole | Data::Spread { .. } => true,
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => !symbol_read_pure(n, name, cx),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => matches!(op.as_str(), "delete" | "++" | "--") || expr_has_side_effects(expr, cx),
        Data::Unary { .. } => true,
        Data::Binary { op, left, right } => {
            is_assign(op) || expr_has_side_effects(left, cx) || expr_has_side_effects(right, cx)
        }
        Data::Seq { exprs } | Data::Array { elements: exprs } => {
            exprs.iter().any(|e| expr_has_side_effects(e, cx))
        }
        Data::Object { props } => props.iter().any(|p| match &p.data {
            Data::Prop {
                key, value, method, ..
            } => {
                method.is_some()
                    || matches!(key, Key::Computed(e) if expr_has_side_effects(e, cx))
                    || expr_has_side_effects(value, cx)
            }
            _ => true,
        }),
        Data::Cond { cond, cons, alt } => {
            expr_has_side_effects(cond, cx)
                || expr_has_side_effects(cons, cx)
                || expr_has_side_effects(alt, cx)
        }
        Data::Dot { expr, optional, .. } => {
            (!*optional && may_throw_on_access(expr, cx)) || expr_has_side_effects(expr, cx)
        }
        Data::Sub {
            expr,
            prop,
            optional,
        } => {
            (!*optional && may_throw_on_access(expr, cx))
                || expr_has_side_effects(expr, cx)
                || expr_has_side_effects(prop, cx)
        }
        // `AST_Call`: a pure callee or a pure native method leaves the arguments.
        Data::Call { expr, args, .. }
            if crate::natives::callee_pure_by_options(n, cx)
                || (crate::natives::is_call_pure(expr, cx) && !expr_has_side_effects(expr, cx)) =>
        {
            args.iter().any(|a| expr_has_side_effects(a, cx))
        }
        _ => true,
    }
}

fn symbol_read_pure(n: &N, name: &str, cx: &Cx) -> bool {
    if cx.in_with {
        return false;
    }
    cx.is_declared(n, name)
        || matches!(
            name,
            "Number" | "String" | "Array" | "Object" | "Function" | "Promise"
        )
}

/// terser `lib/compress/inference.js` `may_throw_on_access`: `!pure_getters || _dot_throw`.
pub(crate) fn may_throw_on_access(n: &N, cx: &Cx) -> bool {
    cx.opts.pure_getters == crate::PureGetters::Off || dot_throw(n, cx)
}

/// terser `inference.js` `_dot_throw`: the node may be null, undefined or hold a getter.
/// `is_strict` is `pure_getters` `"strict"`; the default `AST_Node` answer is `is_strict`.
pub(crate) fn dot_throw(n: &N, cx: &Cx) -> bool {
    let strict = cx.opts.pure_getters == crate::PureGetters::Strict;
    match &n.data {
        Data::Null => true,
        // `AST_Constant` (atoms included) and `AST_Array`.
        Data::Number { .. }
        | Data::String { .. }
        | Data::True
        | Data::False
        | Data::BigInt { .. }
        | Data::Infinity
        | Data::RegExp { .. }
        | Data::Hole
        | Data::Array { .. } => false,
        Data::Object { props } => strict && props.iter().rev().any(|p| dot_throw(p, cx)),
        // Classes are not held to the object rule (terser issue 724).
        Data::Class { .. } => false,
        Data::Prop {
            method: Some(ast::MethodKind::Get),
            ..
        } => true,
        Data::Prop { .. } => false,
        Data::Spread { expr } | Data::Chain { expr } => dot_throw(expr, cx),
        // `AST_Function` and `AST_Arrow`; a declaration or an accessor is `AST_Node`.
        Data::Func {
            kind: FuncKind::Expr | FuncKind::Arrow,
            ..
        } => false,
        Data::Unary { prefix: false, .. } => false,
        Data::Unary { op, .. } => op == "void",
        Data::Binary { op, left, right } => {
            matches!(op.as_str(), "&&" | "||" | "??")
                && (dot_throw(left, cx) || dot_throw(right, cx))
        }
        Data::Assign { logical: true, .. } => true,
        Data::Assign { op, right, .. } => op == "=" && dot_throw(right, cx),
        Data::Cond { cons, alt, .. } => dot_throw(cons, cx) || dot_throw(alt, cx),
        Data::Dot { expr, prop, .. } => {
            if !strict {
                return false;
            }
            if prop == "prototype" {
                return !matches!(
                    expr.data,
                    Data::Func {
                        kind: FuncKind::Expr | FuncKind::Arrow,
                        ..
                    } | Data::Class { .. }
                );
            }
            true
        }
        Data::Seq { exprs } => exprs.last().is_some_and(|e| dot_throw(e, cx)),
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => {
            if name == "arguments" && scope_is_lambda(n, cx) {
                return false;
            }
            if !strict {
                return false;
            }
            if !cx.declared_ref(n, name) && crate::natives::declared_global(name, cx) {
                return false;
            }
            let Some(table) = &cx.syms else { return true };
            let Some(id) = table.def_of(n) else {
                return true;
            };
            // `is_undeclared_ref(this) && this.is_declared(compressor)`.
            if table.defs[id].undeclared && cx.is_declared(n, name) {
                return false;
            }
            if symbol_is_immutable(table, id) {
                return false;
            }
            let def = &table.defs[id];
            if def.suppress_fixed.get() {
                return true;
            }
            // `!fixed || fixed._dot_throw(compressor)`
            if table.unfixed_ref(n) {
                return true;
            }
            match &def.fixed {
                Some(fixed) => dot_throw(fixed, cx),
                None => true,
            }
        }
        _ => strict,
    }
}

/// terser `inference.js` `is_nullish`: `is_null_or_undefined` or a short-circuited `?.` chain.
pub(crate) fn is_nullish(n: &N, cx: &Cx) -> bool {
    is_null_or_undefined(n, cx) || is_nullish_shortcircuited(n, cx)
}

pub(crate) fn is_nullish_shortcircuited(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Dot { expr, optional, .. }
        | Data::Sub { expr, optional, .. }
        | Data::Call { expr, optional, .. } => {
            (*optional && is_null_or_undefined(expr, cx)) || is_nullish_shortcircuited(expr, cx)
        }
        Data::Chain { expr } => is_nullish_shortcircuited(expr, cx),
        _ => false,
    }
}

/// terser `inference.js` `is_null_or_undefined`: `null`, `is_undefined`, or a reference
/// whose fixed value `is_nullish`.
fn is_null_or_undefined(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Null => true,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" => !crate::unary::may_side_effect(expr, cx),
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => {
            if name == "undefined" && !cx.declared_ref(n, name) {
                return true;
            }
            fixed_of(n, cx).is_some_and(|f| is_nullish(f, cx))
        }
        _ => false,
    }
}

/// terser `AST_SymbolRef.is_immutable`: the only declaration is a function expression's
/// own name (`AST_SymbolLambda`).
fn symbol_is_immutable(table: &crate::syms::SymTable, id: usize) -> bool {
    let def = &table.defs[id];
    if def.orig_count != 1 {
        return false;
    }
    match def.init.as_ref().map(|i| &i.data) {
        Some(Data::Func {
            kind: FuncKind::Expr,
            name: Some(name),
            ..
        }) => table.def_of(name) == Some(id),
        _ => false,
    }
}

/// terser `symbol.scope instanceof AST_Lambda` for a symbol in an expression under
/// `cx.parents` that does not name a block declaration: its scope is the defun scope
/// (`scope.js` `get_defun_scope`), so blocks and loops are skipped.
/// terser `this.scope instanceof AST_Lambda` for a reference: the scope it was bound
/// in (lifted out of block scopes), which stays with the node when an optimizer
/// moves it out of its function; the stack when the table does not know it.
fn scope_is_lambda(n: &N, cx: &Cx) -> bool {
    if let Some(table) = &cx.syms {
        if let Some(mut s) = table.ref_scope_of(n) {
            while table.fn_of.get(s).is_some_and(|&f| f != s) && !table.class_scopes.contains(&s) {
                match table.scope_parent.get(s).copied().flatten() {
                    Some(p) => s = p,
                    None => break,
                }
            }
            return s != 0 && !table.class_scopes.contains(&s);
        }
    }
    for p in cx.parents.iter().rev() {
        match &p.data {
            Data::Func { .. } => return true,
            Data::Toplevel { .. } | Data::Class { .. } => return false,
            _ => {}
        }
    }
    false
}

fn is_basic_ident(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// terser `drop-side-effect-free.js` `drop_side_effect_free(AST_Unary)` for `void`,
/// from `def_optimize(AST_SimpleStatement)` with `first_in_statement`.
fn unwrap_void_statement(n: &N, cx: &Cx) -> Option<N> {
    let Data::Simple { body } = &n.data else {
        return None;
    };
    let Data::Unary {
        op, prefix: true, ..
    } = &body.data
    else {
        return None;
    };
    if op != "void" {
        return None;
    }
    statement_from_drop(n, body, cx)
}

fn walk_children(data: &Data, mut f: impl FnMut(&N) -> bool) -> bool {
    let mut hit = false;
    let mut go = |n: &N| {
        if !hit {
            hit = f(n);
        }
    };
    match data {
        Data::Simple { body }
        | Data::Throw { value: body }
        | Data::Spread { expr: body }
        | Data::Unary { expr: body, .. }
        | Data::Await { expr: body }
        | Data::Return { value: Some(body) }
        | Data::Chain { expr: body }
        | Data::Dot { expr: body, .. } => go(body),
        Data::Binary { left, right, .. }
        | Data::Assign { left, right, .. }
        | Data::DefaultAssign { left, right }
        | Data::PrivateIn {
            key: left,
            value: right,
        } => {
            go(left);
            go(right);
        }
        Data::Sub { expr, prop, .. } => {
            go(expr);
            go(prop);
        }
        Data::Cond { cond, cons, alt } => {
            go(cond);
            go(cons);
            go(alt);
        }
        Data::Call { expr, args, .. } => {
            go(expr);
            args.iter().for_each(&mut go);
        }
        Data::Array { elements } | Data::Seq { exprs: elements } => {
            elements.iter().for_each(&mut go)
        }
        Data::Object { props } => props.iter().for_each(&mut go),
        Data::Prop { key, value, .. } => {
            if let Key::Computed(expr) = key {
                go(expr);
            }
            go(value);
        }
        Data::Template { segments } => {
            for seg in segments {
                if let Seg::Expr(expr) = seg {
                    go(expr);
                }
            }
        }
        Data::TaggedTemplate { tag, template } => {
            go(tag);
            go(template);
        }
        Data::If { cond, body, alt } => {
            go(cond);
            go(body);
            if let Some(alt) = alt {
                go(alt);
            }
        }
        Data::Yield { expr, .. } => {
            if let Some(expr) = expr {
                go(expr);
            }
        }
        _ => {}
    }
    hit
}

fn sequence(span: &N, exprs: Vec<N>) -> N {
    if exprs.len() == 1 {
        return exprs.into_iter().next().unwrap();
    }
    atom(span, Data::Seq { exprs })
}

pub(crate) fn is_iife_call(n: &N) -> bool {
    let Data::Call {
        expr,
        is_new: false,
        ..
    } = &n.data
    else {
        return false;
    };
    match &expr.data {
        Data::Func {
            kind: ast::FuncKind::Expr,
            ..
        } => true,
        Data::Call { .. } => is_iife_call(expr),
        _ => false,
    }
}

pub(crate) fn drop_trailing_return(mut body: Vec<N>, cx: &Cx) -> Vec<N> {
    let Some(last) = body.last() else {
        return body;
    };
    let Data::Return { value } = &last.data else {
        return body;
    };
    match value {
        None => {
            body.pop();
            body
        }
        Some(v) => {
            let Data::Unary {
                op,
                expr,
                prefix: true,
            } = &v.data
            else {
                return body;
            };
            if op != "void" {
                return body;
            }
            let expr = Rc::clone(expr);
            body.pop();
            if !statement_pure(&expr, cx) {
                let stmt = simple(&expr, Rc::clone(&expr));
                body.push(stmt);
            }
            body
        }
    }
}

/// terser `lib/compress/index.js` `def_optimize(AST_SimpleStatement)`.
///
/// `body.drop_side_effect_free(compressor, true)`. Nothing left becomes an
/// empty statement. A trimmed body replaces the statement expression.
fn drop_statement(n: &N, cx: &Cx) -> Option<N> {
    let Data::Simple { body } = &n.data else {
        return None;
    };
    statement_from_drop(n, body, cx)
}

fn statement_from_drop(span: &N, body: &N, cx: &Cx) -> Option<N> {
    match crate::unary::drop_side_effect_free(body, cx, true) {
        None => Some(empty(span)),
        Some(node) if Rc::ptr_eq(&node, body) => None,
        Some(node) => Some(simple(span, node)),
    }
}

/// terser `lib/compress/index.js` `AST_Scope.process_expression`.
///
/// `insert` turns the completion statement into `return`. The reverse turns
/// that `return` back into a statement. When `cx` is set, the returned value
/// is `drop_side_effect_free`'d first (an unused IIFE).
pub(crate) fn process_expression(scope: &N, insert: bool, cx: Option<&Cx>) -> N {
    let scope_ptr = Rc::as_ptr(scope) as usize;
    rewrite_completion(scope, insert, cx, scope_ptr)
}

fn rewrite_completion(n: &N, insert: bool, cx: Option<&Cx>, scope_ptr: usize) -> N {
    if Rc::as_ptr(n) as usize != scope_ptr && is_nested_scope(n) {
        return Rc::clone(n);
    }
    if insert {
        if let Data::Simple { body } = &n.data {
            return atom(
                n,
                Data::Return {
                    value: Some(Rc::clone(body)),
                },
            );
        }
    } else if let Data::Return { value } = &n.data {
        return return_to_statement(n, value.as_ref(), cx);
    }
    match &n.data {
        Data::Toplevel { body }
        | Data::Block { body }
        | Data::StaticBlock { body }
        | Data::Func { body, .. } => rewrite_last(n, body, insert, cx, scope_ptr),
        Data::If { cond, body, alt } => {
            let body2 = rewrite_completion(body, insert, cx, scope_ptr);
            let alt2 = alt
                .as_ref()
                .map(|a| rewrite_completion(a, insert, cx, scope_ptr));
            let alt_same = match (alt, &alt2) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            if Rc::ptr_eq(&body2, body) && alt_same {
                Rc::clone(n)
            } else {
                // keep: `process_expression` edits in place (index.js 606-617).
                edit(
                    n,
                    Data::If {
                        cond: Rc::clone(cond),
                        body: body2,
                        alt: alt2,
                    },
                )
            }
        }
        Data::With { expr, body } => {
            let body2 = rewrite_completion(body, insert, cx, scope_ptr);
            if Rc::ptr_eq(&body2, body) {
                Rc::clone(n)
            } else {
                edit(
                    n,
                    Data::With {
                        expr: Rc::clone(expr),
                        body: body2,
                    },
                )
            }
        }
        _ => Rc::clone(n),
    }
}

fn is_nested_scope(n: &N) -> bool {
    matches!(
        n.data,
        Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. }
    )
}

fn rewrite_last(span: &N, body: &[N], insert: bool, cx: Option<&Cx>, scope_ptr: usize) -> N {
    let Some(last) = body.last() else {
        return Rc::clone(span);
    };
    let rewritten = rewrite_completion(last, insert, cx, scope_ptr);
    if Rc::ptr_eq(&rewritten, last) {
        return Rc::clone(span);
    }
    let mut next = body.to_vec();
    let idx = next.len() - 1;
    next[idx] = rewritten;
    replace_stmt_list(span, next)
}

/// keep: `node.body[index] = ..` (index.js 608).
fn replace_stmt_list(span: &N, body: Vec<N>) -> N {
    match &span.data {
        Data::Toplevel { .. } => edit(span, Data::Toplevel { body }),
        Data::Block { .. } => edit(span, Data::Block { body }),
        Data::StaticBlock { .. } => edit(span, Data::StaticBlock { body }),
        Data::Func {
            kind,
            name,
            args,
            async_,
            generator,
            ..
        } => edit(
            span,
            Data::Func {
                kind: *kind,
                name: name.clone(),
                args: args.clone(),
                body,
                async_: *async_,
                generator: *generator,
            },
        ),
        _ => Rc::clone(span),
    }
}

fn return_to_statement(span: &N, value: Option<&N>, cx: Option<&Cx>) -> N {
    if let Some(cx) = cx {
        let Some(value) = value else {
            return empty(span);
        };
        return match crate::unary::drop_side_effect_free(value, cx, true) {
            Some(kept) => simple(span, kept),
            None => empty(span),
        };
    }
    match value {
        Some(v) => simple(span, Rc::clone(v)),
        None => simple(span, void0(span)),
    }
}

pub(crate) fn statement_pure(n: &N, cx: &Cx) -> bool {
    if cx.in_with {
        return is_pure(n);
    }
    match &n.data {
        Data::Symbol {
            name,
            kind: ast::SymKind::Ref,
            ..
        } => cx.declared_ref(n, name),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if matches!(op.as_str(), "!" | "~" | "-" | "+" | "void" | "typeof") => {
            statement_pure(expr, cx)
        }
        Data::Binary { op, left, right } if !is_assign(op) => {
            statement_pure(left, cx) && statement_pure(right, cx)
        }
        Data::Seq { exprs } => exprs.iter().all(|e| statement_pure(e, cx)),
        Data::Cond { cond, cons, alt } => {
            statement_pure(cond, cx) && statement_pure(cons, cx) && statement_pure(alt, cx)
        }
        _ => is_pure(n),
    }
}

/// What `_eval` reads besides the node: the symbol table for fixed values (`None`
/// without `reduce_vars`), and the compressor when there is one (`is_undeclared_ref`,
/// `has_side_effects`).
#[derive(Clone, Copy)]
struct Ev<'a> {
    table: Option<&'a SymTable>,
    cx: Option<&'a Cx>,
}

/// The compressor options `_eval` reads, for the evaluation running now.
#[derive(Clone, Copy)]
struct EvalOpts {
    unsafe_: bool,
    unsafe_regexp: bool,
    typeofs: bool,
}

thread_local! {
    static EVAL_OPTS: std::cell::Cell<EvalOpts> = const {
        std::cell::Cell::new(EvalOpts { unsafe_: false, unsafe_regexp: false, typeofs: true })
    };
}

/// The options of the compressor `compress_pass` runs (`unsafe`, `typeofs`).
pub(crate) fn set_options(unsafe_: bool, unsafe_regexp: bool, typeofs: bool) {
    EVAL_OPTS.with(|o| {
        o.set(EvalOpts {
            unsafe_,
            unsafe_regexp,
            typeofs,
        })
    });
}

/// terser `unsafe_regexp` (`inline_into_symbolref` inlines an evaluated `RegExp`).
pub(crate) fn unsafe_regexp() -> bool {
    eval_opts().unsafe_regexp
}

fn eval_opts() -> EvalOpts {
    EVAL_OPTS.with(|o| o.get())
}

fn eval_in(n: &N, ev: Ev) -> Option<Lit> {
    eval_at(n, ev, 1)
}

/// terser `is_undeclared_ref` for `_eval`: the reference's name when it is one.
fn undeclared_name<'n>(n: &'n N, ev: Ev) -> Option<&'n str> {
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &n.data
    else {
        return None;
    };
    let undeclared = match (ev.cx, ev.table) {
        (Some(cx), _) => !cx.declared_ref(n, name),
        (None, Some(table)) => table.def_of(n).is_some_and(|id| table.defs[id].undeclared),
        (None, None) => false,
    };
    undeclared.then_some(name.as_str())
}

/// `this.fixed_value()` of a reference, for `_eval`.
fn ev_fixed<'a>(n: &N, ev: Ev<'a>) -> Option<&'a N> {
    if !matches!(
        n.data,
        Data::Symbol {
            kind: SymKind::Ref,
            ..
        }
    ) {
        return None;
    }
    match ev.cx {
        Some(cx) => fixed_of(n, cx),
        None => {
            let table = ev.table?;
            let id = table.def_of(n)?;
            if table.unfixed_ref(n) {
                return None;
            }
            table.defs.get(id)?.fixed.as_ref()
        }
    }
}

/// `node.has_side_effects(compressor)` for `_eval`; without a compressor, `true`.
fn ev_has_side_effects(n: &N, ev: Ev) -> bool {
    match ev.cx {
        Some(cx) => expr_has_side_effects(n, cx),
        None => true,
    }
}

/// `Object.prototype` members that are functions (`typeof Object.prototype[key] === "function"`).
fn object_proto_fn(key: &str) -> bool {
    matches!(
        key,
        "constructor"
            | "__defineGetter__"
            | "__defineSetter__"
            | "hasOwnProperty"
            | "__lookupGetter__"
            | "__lookupSetter__"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toString"
            | "valueOf"
            | "toLocaleString"
    )
}

/// terser `_eval(compressor, depth)`: `depth` grows through converting operators and
/// property access; an object value read through an escaped reference deeper than its
/// `escaped` depth is no value.
fn eval_at(n: &N, ev: Ev, depth: u32) -> Option<Lit> {
    match &n.data {
        Data::Number { value, .. } => Some(Lit::Num(*value)),
        // A string with lone surrogates has no `String` value (`value` is
        // lossy); `fold_surrogate_concat` folds its concatenations.
        Data::String { units: Some(_), .. } => None,
        Data::String { value, .. } => Some(Lit::Str(value.clone())),
        Data::True => Some(Lit::Bool(true)),
        Data::False => Some(Lit::Bool(false)),
        Data::Null => Some(Lit::Null),
        Data::Infinity => Some(Lit::Num(f64::INFINITY)),
        // `AST_Hole` is an `AST_Atom`: its value is `undefined`.
        Data::Hole => Some(Lit::Undef),
        Data::BigInt { value } => parse_bigint(value).map(Lit::BigInt),
        // terser `def_eval(AST_RegExp)`: a `RegExp` when `regexp_is_safe(source)`.
        Data::RegExp { source, flags } if regexp_is_safe(source) && regexp_flags_valid(flags) => {
            Some(Lit::RegExp(source.clone(), canonical_flags(flags)))
        }
        // terser `def_eval(AST_TemplateString)`: one segment is its value.
        Data::Template { segments } if segments.len() == 1 => match &segments[0] {
            Seg::Cooked {
                value, units: None, ..
            } => Some(Lit::Str(value.clone())),
            _ => None,
        },
        // terser `def_eval(AST_Function)` / `AST_Array` / `AST_Object` with `unsafe`.
        Data::Func {
            kind: FuncKind::Expr,
            ..
        } if eval_opts().unsafe_ => Some(Lit::Func(Rc::clone(n))),
        Data::Array { elements } if eval_opts().unsafe_ => {
            let mut out = Vec::with_capacity(elements.len());
            for el in elements {
                if matches!(el.data, Data::Spread { .. }) {
                    return None;
                }
                out.push(eval_at(el, ev, depth)?);
            }
            Some(Lit::Array(Rc::new(out)))
        }
        Data::Object { props } if eval_opts().unsafe_ => {
            let mut entries = Vec::new();
            for prop in props {
                let Data::Prop {
                    method: None,
                    key,
                    value,
                    ..
                } = &prop.data
                else {
                    return None;
                };
                let key = match key {
                    Key::Static { name, .. } => name.clone(),
                    Key::Computed(expr) => crate::natives::property_key(&eval_at(expr, ev, depth)?),
                    Key::Private(_) => return None,
                };
                // `__proto__` sets the prototype; the port does not model it.
                if object_proto_fn(&key) || key == "__proto__" {
                    return None;
                }
                if matches!(
                    value.data,
                    Data::Func {
                        kind: FuncKind::Expr,
                        ..
                    }
                ) {
                    continue;
                }
                let value = eval_at(value, ev, depth)?;
                crate::natives::object_set(&mut entries, key, value);
            }
            Some(Lit::Object(Rc::new(entries)))
        }
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => {
            if op == "typeof" && eval_opts().typeofs {
                let fixed = ev_fixed(expr, ev);
                if matches!(expr.data, Data::Func { .. })
                    || fixed.is_some_and(|f| matches!(f.data, Data::Func { .. }))
                {
                    return Some(Lit::Str("function".into()));
                }
                let objectish = |x: &N| matches!(x.data, Data::Object { .. } | Data::Array { .. });
                if (objectish(expr) || fixed.is_some_and(objectish))
                    && !ev_has_side_effects(expr, ev)
                {
                    return Some(Lit::Str("object".into()));
                }
            }
            // `non_converting_unary`: `!`, `typeof`, `void` keep the depth.
            let inner = eval_at(
                expr,
                ev,
                if matches!(op.as_str(), "!" | "typeof" | "void") {
                    depth
                } else {
                    depth + 1
                },
            )?;
            if let Lit::BigInt(v) = inner {
                return match op.as_str() {
                    "!" => Some(Lit::Bool(v == 0)),
                    "void" => Some(Lit::Undef),
                    "~" => Some(Lit::BigInt(!v)),
                    "-" => v.checked_neg().map(Lit::BigInt),
                    "+" => {
                        crate::throws("TypeError", "Cannot convert a BigInt value to a number");
                        None
                    }
                    _ => None,
                };
            }
            match op.as_str() {
                "!" => Some(Lit::Bool(!inner.truthy())),
                "void" => Some(Lit::Undef),
                // terser keeps `typeof 42` instead of folding it to `"number"`; an object
                // value (`unsafe`) has its type.
                "typeof" => match inner {
                    Lit::Array(_) | Lit::Object(_) => Some(Lit::Str("object".into())),
                    Lit::Func(_) => Some(Lit::Str("function".into())),
                    _ => None,
                },
                "~" => Some(Lit::Num((!to_int32(inner.num()?)) as f64)),
                "-" => Some(neg(inner.num()?)),
                "+" => Some(Lit::Num(inner.num()?)),
                _ => None,
            }
        }
        Data::Binary { op, left, right } => {
            // `non_converting_binary`: `&&`, `||`, `??`, `===`, `!==` keep the depth.
            let depth = if matches!(op.as_str(), "&&" | "||" | "??" | "===" | "!==") {
                depth
            } else {
                depth + 1
            };
            if op == "&&" || op == "||" || op == "??" {
                // Both operands are evaluated before the operator is applied
                // (`if (right === this.right) return this`): `1 || f()` is no value.
                let l = eval_at(left, ev, depth)?;
                let r = eval_at(right, ev, depth)?;
                return Some(match op.as_str() {
                    "&&" => {
                        if l.truthy() {
                            r
                        } else {
                            l
                        }
                    }
                    "||" => {
                        if l.truthy() {
                            l
                        } else {
                            r
                        }
                    }
                    _ => {
                        if matches!(l, Lit::Null | Lit::Undef) {
                            r
                        } else {
                            l
                        }
                    }
                });
            }
            let l = eval_at(left, ev, depth)?;
            let r = eval_at(right, ev, depth)?;
            let result = eval_bin(op, l, r)?;
            // "leave original expression as is": a `NaN` result inside `with`.
            if matches!(result, Lit::Num(v) if v.is_nan()) && EVAL_IN_WITH.with(|w| w.get()) {
                return None;
            }
            Some(result)
        }
        Data::Cond { cond, cons, alt } => {
            let c = eval_at(cond, ev, depth)?;
            if c.truthy() {
                eval_at(cons, ev, depth)
            } else {
                eval_at(alt, ev, depth)
            }
        }
        // terser `evaluate.js` `def_eval(AST_PropAccess)`.
        Data::Dot {
            expr,
            prop,
            private: false,
            ..
        } => {
            let unsafe_ = eval_opts().unsafe_;
            let obj = if prop == "length" || unsafe_ {
                eval_at(expr, ev, depth + 1)
            } else {
                None
            };
            if prop == "length" {
                // `.length` of strings and arrays is always safe.
                if let Some(Lit::Str(s)) = &obj {
                    return Some(Lit::Num(utf16_len(s) as f64));
                }
                if let Data::String {
                    units: Some(units), ..
                } = &expr.data
                {
                    return Some(Lit::Num(units.len() as f64));
                }
                // `obj instanceof AST_Array`: the literal did not evaluate.
                if obj.is_none() {
                    if let Data::Array { elements } = &expr.data {
                        if elements.iter().all(|el| {
                            !matches!(el.data, Data::Spread { .. }) && !ev_has_side_effects(el, ev)
                        }) {
                            return Some(Lit::Num(elements.len() as f64));
                        }
                    }
                }
            }
            if !unsafe_ {
                return None;
            }
            eval_prop_unsafe(expr, prop, obj, ev)
        }
        Data::Sub { expr, prop, .. } if eval_opts().unsafe_ => {
            let obj = eval_at(expr, ev, depth + 1);
            let key = crate::natives::property_key(&eval_at(prop, ev, depth)?);
            eval_prop_unsafe(expr, &key, obj, ev)
        }
        // terser `evaluate.js` `def_eval(AST_Call)` with `unsafe` (a `new` is never evaluated).
        Data::Call {
            expr,
            args,
            is_new: false,
            ..
        } if eval_opts().unsafe_ => eval_call_unsafe(expr, args, ev, depth),
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => eval_ref(n, ev, depth),
        _ => None,
    }
}

/// The `unsafe` part of terser `def_eval(AST_PropAccess)`: `obj` is
/// `this.expression._eval(compressor, depth + 1)`.
fn eval_prop_unsafe(expr: &N, key: &str, obj: Option<Lit>, ev: Ev) -> Option<Lit> {
    if let Some(name) = undeclared_name(expr, ev) {
        // `hasOwnProperty.call(..)` is returned as a clone of the node; not ported.
        if name == "hasOwnProperty" && key == "call" {
            return None;
        }
        if !crate::natives::is_pure_native_static_property(name, key) {
            return None;
        }
        return crate::natives::static_property(name, key);
    }
    let obj = obj?;
    if let Lit::RegExp(source, flags) = &obj {
        let flag = |c: char| Some(Lit::Bool(flags.contains(c)));
        match key {
            "source" => return Some(Lit::Str(source.clone())),
            "flags" => return Some(Lit::Str(flags.clone())),
            "dotAll" => return flag('s'),
            "global" => return flag('g'),
            "ignoreCase" => return flag('i'),
            "multiline" => return flag('m'),
            "sticky" => return flag('y'),
            "unicode" => return flag('u'),
            _ => {}
        }
    }
    if !obj.truthy() {
        return None;
    }
    if let Lit::Func(node) = &obj {
        let Data::Func { name, args, .. } = &node.data else {
            return None;
        };
        return match key {
            "name" => Some(Lit::Str(
                name.as_ref()
                    .and_then(|s| sym_name(s))
                    .unwrap_or("")
                    .to_string(),
            )),
            // `AST_Lambda.length_property`: parameters before the first default or rest.
            "length" => Some(Lit::Num(
                args.iter()
                    .take_while(|a| {
                        matches!(a.data, Data::Symbol { .. } | Data::Destructuring { .. })
                    })
                    .count() as f64,
            )),
            _ => None,
        };
    }
    crate::natives::own_property(&obj, key)
}

/// The `unsafe` part of terser `def_eval(AST_Call)`: a native method or static function
/// with evaluated arguments.
fn eval_call_unsafe(callee: &N, args: &[N], ev: Ev, depth: u32) -> Option<Lit> {
    let (e, key) = match &callee.data {
        Data::Dot {
            expr,
            prop,
            private: false,
            ..
        } => (expr, prop.clone()),
        Data::Sub { expr, prop, .. } => match eval_at(prop, ev, depth)? {
            k @ (Lit::Str(_) | Lit::Num(_)) => (expr, crate::natives::property_key(&k)),
            _ => return None,
        },
        _ => return None,
    };
    let eval_args = || -> Option<Vec<Lit>> {
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            if matches!(arg.data, Data::Func { .. } | Data::Spread { .. }) {
                return None;
            }
            out.push(eval_at(arg, ev, depth)?);
        }
        Some(out)
    };
    if let Some(name) = undeclared_name(e, ev) {
        if name == "hasOwnProperty" && key == "call" {
            return None;
        }
        if !crate::natives::is_pure_native_static_fn(name, &key) {
            return None;
        }
        // `global_objs` is `{ Array, Math, Number, Object, String }`: another global
        // is `undefined[key]`, which throws inside the `try`.
        if !matches!(name, "Array" | "Math" | "Number" | "Object" | "String") {
            return None;
        }
        let values = eval_args()?;
        return crate::natives::call_static(name, &key, &values);
    }
    let val = eval_at(e, ev, depth + 1)?;
    if !val.truthy() {
        return None;
    }
    if !crate::natives::is_pure_native_method(crate::natives::constructor_name(&val)?, &key) {
        return None;
    }
    let values = eval_args()?;
    crate::natives::call_method(&val, &key, &values)
}

thread_local! {
    /// terser `evaluate.js` `reentrant_ref_eval`: the references being evaluated.
    static REENTRANT_REF_EVAL: std::cell::RefCell<Vec<ast::NodeId>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// terser `evaluate.js` `def_eval(AST_SymbolRef)`: the reference's `fixed_value()`, evaluated.
fn eval_ref(n: &N, ev: Ev, depth: u32) -> Option<Lit> {
    let table = ev.table?;
    let id = table.def_of(n)?;
    let def = table.defs.get(id)?;
    if def.suppress_fixed.get() || table.unfixed_ref(n) {
        return None;
    }
    let fixed = def.fixed.as_ref()?;
    let nid = n.id();
    if REENTRANT_REF_EVAL.with(|set| set.borrow().contains(&nid)) {
        return None;
    }
    REENTRANT_REF_EVAL.with(|set| set.borrow_mut().push(nid));
    let value = eval_at(fixed, ev, depth);
    REENTRANT_REF_EVAL.with(|set| set.borrow_mut().pop());
    // `value && typeof value == "object"`: `escaped && depth > escaped` is no value.
    if matches!(
        value,
        Some(Lit::RegExp(..) | Lit::Array(_) | Lit::Object(_))
    ) && def.escaped != 0
        && depth > def.escaped
    {
        return None;
    }
    value
}

/// terser `utils/index.js` `regexp_is_safe`: `/^[\\/|\0\s\w^$.[\]()]*$/`.
pub(crate) fn regexp_is_safe(source: &str) -> bool {
    source.chars().all(|c| {
        matches!(
            c,
            '\\' | '/' | '|' | '\0' | '^' | '$' | '.' | '[' | ']' | '(' | ')' | '_'
        ) || c.is_ascii_alphanumeric()
            || is_js_space(c)
    })
}

/// JavaScript `\s`: white space and line terminators.
fn is_js_space(c: char) -> bool {
    crate::natives::is_js_space(c)
}

/// Whether `new RegExp(source, flags)` accepts the flags: each one is of `dgimsuvy`, none twice, and not
/// `u` and `v` together. The constructor throws otherwise and `evaluate` leaves the regexp as it is.
fn regexp_flags_valid(flags: &str) -> bool {
    let mut seen = 0u8;
    for c in flags.chars() {
        let Some(i) = "dgimsuvy".find(c) else {
            return false;
        };
        if seen & (1 << i) != 0 {
            return false;
        }
        seen |= 1 << i;
    }
    !(flags.contains('u') && flags.contains('v'))
}

/// `RegExp.prototype.flags`: the flags in the order `dgimsuvy`.
fn canonical_flags(flags: &str) -> String {
    "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect()
}

/// terser `AST_Node.evaluate`'s filter: an object or function value is no constant.
fn constant(lit: Lit) -> Option<Lit> {
    match lit {
        Lit::Array(_) | Lit::Object(_) | Lit::Func(_) => None,
        lit => Some(lit),
    }
}

/// terser `AST_Node._eval`, with references evaluated through their fixed values
/// (`reduce_vars`); an object value is none (`evaluate`).
fn eval_raw(n: &N, cx: &Cx) -> Option<Lit> {
    eval_any(n, cx).and_then(constant)
}

/// terser `AST_Node._eval`, objects and functions included.
fn eval_any(n: &N, cx: &Cx) -> Option<Lit> {
    let ev = Ev {
        table: cx.syms.as_ref().filter(|_| cx.opts.reduce_vars),
        cx: Some(cx),
    };
    with_eval_stack(&cx.parents, || eval_in(n, ev))
}

thread_local! {
    /// `compressor.find_parent(AST_With)` for the evaluation running now.
    static EVAL_IN_WITH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs an evaluation under the compressor stack `stack` (`find_parent(AST_With)`).
fn with_eval_stack<T>(stack: &[N], f: impl FnOnce() -> T) -> T {
    let inside = stack.iter().any(|p| matches!(p.data, Data::With { .. }));
    let saved = EVAL_IN_WITH.with(|w| w.replace(inside));
    let out = f();
    EVAL_IN_WITH.with(|w| w.set(saved));
    out
}

/// terser `AST_Node.evaluate(compressor)`: `_eval`, except that a string longer than
/// the node (`val.length + 2 > this.size(compressor)`, mangled names 1) is no value.
fn eval(n: &N, cx: &Cx) -> Option<Lit> {
    let lit = eval_raw(n, cx)?;
    check_size(n, lit, &cx.parents)
}

/// `if (!val ...) return val` comes first: `""` skips the size check.
fn check_size(n: &N, lit: Lit, stack: &[N]) -> Option<Lit> {
    if let Lit::Str(s) = &lit {
        if !s.is_empty() && utf16_len(s) + 2 > crate::size::size_in(n, stack, true) {
            return None;
        }
    }
    Some(lit)
}

/// terser `AST_Node.evaluate(compressor)` with the compressor's stack `stack`.
pub(crate) fn eval_lit(n: &N, table: Option<&SymTable>, stack: &[N]) -> Option<Lit> {
    let lit = with_eval_stack(stack, || eval_in(n, Ev { table, cx: None })).and_then(constant)?;
    check_size(n, lit, stack)
}

/// terser `AST_Node.evaluate(compressor)` for a node under `cx`.
pub(crate) fn evaluate(n: &N, cx: &Cx) -> Option<Lit> {
    if !cx.opts.evaluate {
        return None;
    }
    eval(n, cx)
}

/// `fixed_value()` of a reference (`None` without one).
pub(crate) fn fixed_value(n: &N, cx: &Cx) -> Option<N> {
    fixed_of(n, cx).cloned()
}

impl Lit {
    fn num(&self) -> Option<f64> {
        Some(match self {
            Lit::Num(n) => *n,
            Lit::Bool(true) => 1.0,
            Lit::Bool(false) => 0.0,
            Lit::Null => 0.0,
            Lit::Undef => f64::NAN,
            Lit::BigInt(_) => return None,
            Lit::RegExp(..) => f64::NAN,
            Lit::Str(s) => crate::natives::string_to_number(s),
            Lit::Array(_) | Lit::Object(_) | Lit::Func(_) => {
                return crate::natives::to_number(self)
            }
        })
    }
}

fn neg(n: f64) -> Lit {
    if n == 0.0 {
        Lit::Num(if n.is_sign_negative() { 0.0 } else { -0.0 })
    } else {
        Lit::Num(-n)
    }
}

fn eval_bin(op: &str, l: Lit, r: Lit) -> Option<Lit> {
    // "Do not mix BigInt and Number".
    match (&l, &r) {
        (Lit::BigInt(a), Lit::BigInt(b)) => return eval_bigint_bin(op, *a, *b),
        (Lit::BigInt(_), _) | (_, Lit::BigInt(_)) => return None,
        _ => {}
    }
    // Objects (a `RegExp`, and `unsafe` arrays, objects and functions): two of the same
    // `typeof` are not compared by reference ("Do not compare by reference"), `===`
    // with anything else is false, and the other operators convert them to their
    // string (`ToPrimitive`: `valueOf` gives the object back).
    let identity = matches!(op, "==" | "!=" | "===" | "!==");
    let type_of = |x: &Lit| match x {
        Lit::Func(_) => Some("function"),
        Lit::RegExp(..) | Lit::Array(_) | Lit::Object(_) => Some("object"),
        _ => None,
    };
    match (type_of(&l), type_of(&r)) {
        (Some(a), Some(b)) if identity && a == b => return None,
        (Some(_), Some(_)) if identity => return Some(Lit::Bool(op.starts_with('!'))),
        (Some(_), None) | (None, Some(_)) if op == "===" || op == "!==" => {
            return Some(Lit::Bool(op == "!=="))
        }
        _ => {}
    }
    let as_prim = |x: Lit| match x {
        Lit::RegExp(..) | Lit::Array(_) | Lit::Object(_) | Lit::Func(_) => {
            Lit::Str(crate::natives::to_string(&x))
        }
        x => x,
    };
    let (l, r) = (as_prim(l), as_prim(r));
    if op == "+" {
        if matches!(l, Lit::Str(_)) || matches!(r, Lit::Str(_)) {
            return Some(Lit::Str(format!("{}{}", js_str(&l), js_str(&r))));
        }
        return Some(Lit::Num(l.num()? + r.num()?));
    }
    let ln = l.num()?;
    let rn = r.num()?;
    Some(match op {
        "-" => Lit::Num(ln - rn),
        "*" => Lit::Num(ln * rn),
        "/" => Lit::Num(ln / rn),
        "%" => Lit::Num(ln % rn),
        "**" => Lit::Num(crate::natives::js_pow(ln, rn)),
        "|" => Lit::Num((to_int32(ln) | to_int32(rn)) as f64),
        "&" => Lit::Num((to_int32(ln) & to_int32(rn)) as f64),
        "^" => Lit::Num((to_int32(ln) ^ to_int32(rn)) as f64),
        "<<" => Lit::Num(to_int32(ln).wrapping_shl(to_uint32(rn) & 31) as f64),
        ">>" => Lit::Num(to_int32(ln).wrapping_shr(to_uint32(rn) & 31) as f64),
        ">>>" => Lit::Num(to_uint32(ln).wrapping_shr(to_uint32(rn) & 31) as f64),
        "==" => Lit::Bool(abstract_eq(&l, &r)),
        "===" => Lit::Bool(strict_eq(&l, &r)),
        "!=" => Lit::Bool(!abstract_eq(&l, &r)),
        "!==" => Lit::Bool(!strict_eq(&l, &r)),
        "<" => Lit::Bool(cmp(&l, &r).is_some_and(|c| c < 0.0)),
        "<=" => Lit::Bool(cmp(&l, &r).is_some_and(|c| c <= 0.0)),
        ">" => Lit::Bool(cmp(&l, &r).is_some_and(|c| c > 0.0)),
        ">=" => Lit::Bool(cmp(&l, &r).is_some_and(|c| c >= 0.0)),
        _ => return None,
    })
}

fn abstract_eq(l: &Lit, r: &Lit) -> bool {
    match (l, r) {
        (Lit::Null, Lit::Undef) | (Lit::Undef, Lit::Null) => true,
        (Lit::Bool(_), _) => abstract_eq(&Lit::Num(l.num().unwrap_or(f64::NAN)), r),
        (_, Lit::Bool(_)) => abstract_eq(l, &Lit::Num(r.num().unwrap_or(f64::NAN))),
        (Lit::Str(_), Lit::Num(_)) | (Lit::Num(_), Lit::Str(_)) => {
            let a = l.num().unwrap_or(f64::NAN);
            let b = r.num().unwrap_or(f64::NAN);
            a == b
        }
        _ => strict_eq(l, r),
    }
}

fn strict_eq(l: &Lit, r: &Lit) -> bool {
    match (l, r) {
        (Lit::Num(a), Lit::Num(b)) => a == b,
        (Lit::Str(a), Lit::Str(b)) => a == b,
        (Lit::Bool(a), Lit::Bool(b)) => a == b,
        (Lit::Null, Lit::Null) | (Lit::Undef, Lit::Undef) => true,
        _ => false,
    }
}

fn cmp(l: &Lit, r: &Lit) -> Option<f64> {
    if matches!(l, Lit::Str(_)) && matches!(r, Lit::Str(_)) {
        let Lit::Str(a) = l else { return None };
        let Lit::Str(b) = r else { return None };
        // Strings compare by UTF-16 code units.
        let ord = a.encode_utf16().cmp(b.encode_utf16());
        return Some(match ord {
            std::cmp::Ordering::Less => -1.0,
            std::cmp::Ordering::Greater => 1.0,
            std::cmp::Ordering::Equal => 0.0,
        });
    }
    let a = l.num()?;
    let b = r.num()?;
    if a.is_nan() || b.is_nan() {
        return None;
    }
    Some(if a < b {
        -1.0
    } else if a > b {
        1.0
    } else {
        0.0
    })
}

/// JavaScript `ToString`.
fn js_str(lit: &Lit) -> String {
    crate::natives::to_string(lit)
}

pub fn is_pure(n: &N) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::This
        | Data::Hole => true,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => matches!(op.as_str(), "!" | "~" | "-" | "+" | "void" | "typeof") && is_pure(expr),
        Data::Binary { op, left, right } => !is_assign(op) && is_pure(left) && is_pure(right),
        Data::Cond { cond, cons, alt } => is_pure(cond) && is_pure(cons) && is_pure(alt),
        Data::Seq { exprs } => exprs.iter().all(is_pure),
        Data::Array { elements } => elements.iter().all(is_pure),
        Data::Func {
            kind: ast::FuncKind::Expr | ast::FuncKind::Arrow,
            ..
        } => true,
        _ => false,
    }
}

fn is_assign(op: &str) -> bool {
    matches!(
        op,
        "=" | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "**="
            | "<<="
            | ">>="
            | ">>>="
            | "|="
            | "&="
            | "^="
            | "&&="
            | "||="
            | "??="
    )
}

/// `best_of(compressor, ev, self)`.
fn prefer(orig: &N, folded: N, cx: &Cx) -> N {
    crate::size::best_of(crate::unary::first_in_statement(cx), &folded, orig)
}

pub(crate) fn lit_node(orig: &N, lit: Lit, cx: &Cx) -> N {
    match lit {
        Lit::Num(n) if n.is_nan() => nan_node(orig, cx),
        // `make_node(AST_Infinity).optimize(compressor)`: `1/0` unless `keep_infinity`.
        Lit::Num(n) if n.is_infinite() => {
            if keep_infinity(orig, cx) {
                let inf = atom(orig, Data::Infinity);
                return if n < 0.0 { unary(orig, "-", inf) } else { inf };
            }
            infinity(orig, n.is_sign_negative())
        }
        // `1 / val < 0`: a negative number is `-` over its absolute value, so `-.7`
        // prints as `-` then `.7` (a negative `AST_Number` would print `-0.7`).
        Lit::Num(n) if n.is_sign_negative() => unary(orig, "-", num(orig, -n)),
        Lit::Num(n) => num(orig, n),
        Lit::Str(s) => string(orig, s),
        Lit::Bool(true) => atom(orig, Data::True),
        Lit::Bool(false) => atom(orig, Data::False),
        Lit::Null => atom(orig, Data::Null),
        Lit::Undef => void0(orig),
        Lit::BigInt(n) => atom(
            orig,
            Data::BigInt {
                value: n.to_string(),
            },
        ),
        // `regexp_source_fix(val.source)`: a literal's source has no raw line terminator.
        Lit::RegExp(source, flags) => atom(orig, Data::RegExp { source, flags }),
        // Not a constant (`evaluate` filters these out).
        Lit::Array(_) | Lit::Object(_) | Lit::Func(_) => Node::copy(orig, orig.data.clone()),
    }
}

/// new: terser `make_node(X, orig, ..)`, a new node with `orig`'s span.
pub(crate) fn atom(orig: &N, data: Data) -> N {
    Node::make(orig, data)
}

/// keep: terser edits `orig` in place (`self.x = ..; return self`). The same id and span.
pub(crate) fn edit(orig: &N, data: Data) -> N {
    orig.rebuild(data)
}

/// terser `compressor.is_lhs()` for the node being optimized: the operand of
/// `delete` / `++` / `--`, an assignment target, a `for in` head. `Some(atomic)` when
/// it is one: `is_atomic(lhs, self)` holds for a reference or a node of `kind`.
fn lhs_of_self(orig: &N, cx: &Cx, same_kind: impl Fn(&N) -> bool) -> Option<bool> {
    let parent = cx.parent()?;
    let lhs = match &parent.data {
        Data::Unary { op, expr, .. } if matches!(op.as_str(), "delete" | "++" | "--") => expr,
        Data::Assign { left, .. } if Rc::ptr_eq(left, orig) => left,
        Data::ForIn { init, .. } if Rc::ptr_eq(init, orig) => init,
        _ => return None,
    };
    Some(
        matches!(
            lhs.data,
            Data::Symbol {
                kind: SymKind::Ref,
                ..
            }
        ) || same_kind(lhs),
    )
}

fn nan_node(orig: &N, cx: &Cx) -> N {
    // `def_optimize(AST_NaN)`: `0/0` for a non-atomic lhs or a declared `NaN`.
    let lhs_not_atomic = lhs_of_self(
        orig,
        cx,
        |l| matches!(l.data, Data::Number { value, .. } if value.is_nan()),
    ) == Some(false);
    if cx.shadowed("NaN") || lhs_not_atomic {
        atom(
            orig,
            Data::Binary {
                op: "/".into(),
                left: num(orig, 0.0),
                right: num(orig, 0.0),
            },
        )
    } else {
        num(orig, f64::NAN)
    }
}

pub(crate) fn num(orig: &N, value: f64) -> N {
    atom(
        orig,
        Data::Number {
            value,
            raw: String::new(),
        },
    )
}

pub(crate) fn unary(orig: &N, op: &str, expr: N) -> N {
    atom(
        orig,
        Data::Unary {
            op: op.into(),
            expr,
            prefix: true,
        },
    )
}

pub(crate) fn void0(orig: &N) -> N {
    unary(orig, "void", num(orig, 0.0))
}

/// terser `def_optimize(AST_Infinity)` keeps the node: `keep_infinity`, not a
/// non-atomic lhs, and no declared `Infinity` (`find_variable`).
fn keep_infinity(orig: &N, cx: &Cx) -> bool {
    cx.opts.keep_infinity
        && lhs_of_self(orig, cx, |l| matches!(l.data, Data::Infinity)) != Some(false)
        && !cx.shadowed("Infinity")
}

pub(crate) fn infinity(orig: &N, neg: bool) -> N {
    let one = if neg {
        unary(orig, "-", num(orig, 1.0))
    } else {
        num(orig, 1.0)
    };
    atom(
        orig,
        Data::Binary {
            op: "/".into(),
            left: one,
            right: num(orig, 0.0),
        },
    )
}

pub(crate) fn string(orig: &N, value: String) -> N {
    let quote = if value.contains('"') && !value.contains('\'') {
        '\''
    } else {
        '"'
    };
    atom(
        orig,
        Data::String {
            value,
            quote,
            units: None,
        },
    )
}

pub(crate) fn empty(orig: &N) -> N {
    atom(orig, Data::Empty)
}

pub(crate) fn to_int32(n: f64) -> i32 {
    to_uint32(n) as i32
}

fn to_uint32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    let n = n.trunc();
    let div = 4294967296.0;
    let mut m = n % div;
    if m < 0.0 {
        m += div;
    }
    m as u32
}

/// terser `evaluate.js` `AST_Node.evaluate` + `def_eval(AST_UnaryPrefix)`,
/// then `make_node_from_constant(...).optimize()` and `best_of`.
pub(crate) fn prefix_constant(n: &N, skip_expr: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.evaluate {
        return None;
    }
    let Data::Unary {
        op,
        expr,
        prefix: true,
    } = &n.data
    else {
        return None;
    };
    // `-(number|Infinity|bigint)` is left alone so numeral printing cannot recurse.
    if op == "-"
        && matches!(
            skip_expr.data,
            Data::Number { .. } | Data::Infinity | Data::BigInt { .. }
        )
    {
        return None;
    }
    // `UnaryPrefix._eval` of the whole node: the operand may be an object or a function (`unsafe`),
    // read at the depth the operator gives it (`+a` one deeper than `!a`, so an `escaped` array is no value).
    let lit = if op == "typeof" {
        eval_typeof(expr, cx)?
    } else {
        eval_raw(n, cx)?
    };
    finish_constant(n, lit, cx)
}

/// Constant-fold a replacement the way `evaluate` + `best_of` does.
pub(crate) fn best_constant(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.evaluate {
        return None;
    }
    finish_constant(n, eval_raw(n, cx)?, cx)
}

fn finish_constant(orig: &N, lit: Lit, cx: &Cx) -> Option<N> {
    if let Lit::Str(s) = &lit {
        // `evaluate`: `val.length + 2 > this.size(compressor)`; the stack's top is `this`.
        if !s.is_empty()
            && utf16_len(s) + 2 > crate::size::size_in(orig, std::slice::from_ref(orig), true)
        {
            return None;
        }
    }
    let folded = lit_node(orig, lit, cx);
    let folded = match &folded.data {
        Data::True => crate::unary::optimize_bool(true, &folded, cx),
        Data::False => crate::unary::optimize_bool(false, &folded, cx),
        _ => folded,
    };
    // `best_of(compressor, ev, self)`.
    let best = crate::size::best_of(crate::unary::first_in_statement(cx), &folded, orig);
    if Rc::ptr_eq(&best, orig) {
        None
    } else {
        Some(folded)
    }
}

fn eval_typeof(expr: &N, cx: &Cx) -> Option<Lit> {
    if let Some(kind) = typeof_ast(expr, cx) {
        return Some(Lit::Str(kind));
    }
    // `typeof 1n` does not need the `typeofs` option.
    if matches!(expr.data, Data::BigInt { .. }) {
        return Some(Lit::Str("bigint".into()));
    }
    if matches!(expr.data, Data::RegExp { .. }) {
        return None;
    }
    let lit = eval_any(expr, cx)?;
    Some(Lit::Str(
        match &lit {
            Lit::Num(_) => "number",
            Lit::Str(_) => "string",
            Lit::Bool(_) => "boolean",
            Lit::Null => "object",
            Lit::Undef => "undefined",
            Lit::BigInt(_) => "bigint",
            // "typeof <RegExp> returns "object" or "function" on different platforms".
            Lit::RegExp(..) => return None,
            Lit::Array(_) | Lit::Object(_) => "object",
            Lit::Func(_) => "function",
        }
        .into(),
    ))
}

fn typeof_ast(expr: &N, cx: &Cx) -> Option<String> {
    if !cx.opts.typeofs {
        return None;
    }
    if is_lambda(expr) || fixed_of(expr, cx).is_some_and(is_lambda) {
        return Some("function".into());
    }
    let objectish = is_object_or_array(expr) || fixed_of(expr, cx).is_some_and(is_object_or_array);
    if objectish && !crate::unary::may_side_effect(expr, cx) {
        return Some("object".into());
    }
    None
}

fn is_lambda(n: &N) -> bool {
    matches!(n.data, Data::Func { .. })
}

fn is_object_or_array(n: &N) -> bool {
    matches!(n.data, Data::Object { .. } | Data::Array { .. })
}

thread_local! {
    /// terser `size.js` `AST_Symbol._size`: with mangle options, a symbol whose
    /// definition will be mangled counts as one character. Ids of those
    /// symbol nodes for the current pass.
    static MANGLED: std::cell::RefCell<ast::IdSet> = Default::default();
}

thread_local! {
    /// Every symbol node bound at the start of the pass, and whether a symbol
    /// made during the pass (`hoist_props`, `flatten_fn`) counts as mangleable.
    static KNOWN: std::cell::RefCell<ast::IdSet> = Default::default();
    static NEW_MANGLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn set_mangled_symbols(set: ast::IdSet) {
    MANGLED.with(|m| *m.borrow_mut() = set);
}

pub(crate) fn set_known_symbols(set: ast::IdSet, new_mangled: bool) {
    KNOWN.with(|k| *k.borrow_mut() = set);
    NEW_MANGLED.with(|c| c.set(new_mangled));
}

/// A copy that keeps its definition (terser `clone(true)` keeps `thedef`)
/// has that definition's `unmangleable`, so it counts as its original does.
pub(crate) fn copy_mangled(from: ast::NodeId, to: ast::NodeId) {
    MANGLED.with(|m| {
        let mut m = m.borrow_mut();
        if m.contains(&from) {
            m.insert(to);
        }
    });
    KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        if k.contains(&from) {
            k.insert(to);
        }
    });
}

pub(crate) fn mangled_size(n: &N) -> bool {
    let p = n.id();
    if MANGLED.with(|m| m.borrow().contains(&p)) {
        return true;
    }
    // A symbol made during this pass is a local terser would mangle.
    matches!(n.data, Data::Symbol { .. })
        && NEW_MANGLED.with(|c| c.get())
        && !KNOWN.with(|k| k.borrow().contains(&p))
}
