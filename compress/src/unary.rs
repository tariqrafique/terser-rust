//! terser `lib/compress/index.js` `def_optimize(AST_UnaryPrefix)`
//! and `AST_Unary.lift_sequences`.
//!
//! Operators: `!`, `typeof`, `void`, `delete`, `+`, `-`, `~`.
//! Helpers: `inference.js` `negate` / `bitwise_negate`, `drop-side-effect-free.js`.

use ast::fx::FxHashSet as HashSet;
use ast::{Data, FuncKind, Key, Seg, SymKind, N};
use std::rc::Rc;

use crate::eval::{self, atom, binary, is_iife_call, is_number, num, to_int32, unary, void0};
use crate::Cx;

pub fn optimize(n: &N, cx: &Cx) -> N {
    let mut active = HashSet::default();
    optimize_inner(n, cx, &mut active)
}

fn optimize_inner(n: &N, cx: &Cx, active: &mut HashSet<usize>) -> N {
    let ptr = Rc::as_ptr(n) as usize;
    if !active.insert(ptr) {
        return Rc::clone(n);
    }
    let out = optimize_body(n, cx, active);
    active.remove(&ptr);
    out
}

fn optimize_body(n: &N, cx: &Cx, active: &mut HashSet<usize>) -> N {
    let Data::Unary {
        op,
        expr,
        prefix: true,
    } = &n.data
    else {
        return Rc::clone(n);
    };
    if !is_target(op) {
        return Rc::clone(n);
    }

    if op == "delete" && !delete_keeps(expr) {
        let seq = sequence_node(n, vec![Rc::clone(expr), atom(n, Data::True)]);
        return optimize_sequence(&seq, cx, active);
    }

    if op == "void" {
        if let Data::Number { value, .. } = &expr.data {
            if *value == 0.0 {
                return unsafe_undefined_ref(n, cx).unwrap_or_else(|| Rc::clone(n));
            }
        }
    }

    if let Some(lifted) = lift_sequences(n, op, expr, cx, active) {
        return lifted;
    }

    if cx.opts.side_effects && op == "void" {
        return match drop_side_effect_free(expr, cx, false) {
            None => optimize_produced(void0(n), cx, active),
            Some(e) if Rc::ptr_eq(&e, expr) => Rc::clone(n),
            Some(e) => unary(n, "void", e),
        };
    }

    if in_boolean_context(cx) {
        match op.as_str() {
            "!" => {
                if let Data::Unary {
                    op: inner,
                    expr: value,
                    prefix: true,
                } = &expr.data
                {
                    if inner == "!" {
                        return Rc::clone(value);
                    }
                }
                if matches!(expr.data, Data::Binary { .. }) {
                    let neg = negate(expr, cx, first_in_statement(cx));
                    let chosen = best_of(cx, n, &neg);
                    if !Rc::ptr_eq(&chosen, n) {
                        if let Some(ev) = eval::best_constant(&chosen, cx) {
                            return ev;
                        }
                        return chosen;
                    }
                }
            }
            "typeof" => {
                if matches!(
                    expr.data,
                    Data::Symbol {
                        kind: SymKind::Ref,
                        ..
                    }
                ) {
                    return optimize_bool(true, n, cx);
                }
                let seq = sequence_node(n, vec![Rc::clone(expr), atom(n, Data::True)]);
                return optimize_sequence(&seq, cx, active);
            }
            _ => {}
        }
    }

    let mut operand = Rc::clone(expr);
    // `e = e.transform(compressor)`: an `AST_Infinity` not yet optimized becomes `1/0`; an
    // optimized one (an inlined constant) is returned as it is.
    if op == "-"
        && matches!(operand.data, Data::Infinity)
        && !cx.is_squeezed(&operand)
        && !cx.is_optimized(&operand)
    {
        operand = eval::infinity(expr, false);
    }

    if let Data::Binary {
        op: bop,
        left,
        right,
    } = &operand.data
    {
        if matches!(op.as_str(), "+" | "-") && matches!(bop.as_str(), "*" | "/" | "%") {
            return binary(n, bop, unary(left, op, Rc::clone(left)), Rc::clone(right));
        }
    }

    if cx.opts.evaluate && op == "~" {
        if let Data::Unary {
            op: inner,
            expr: inner_expr,
            prefix: true,
        } = &expr.data
        {
            if inner == "~" && (in_32_bit_context(cx) || is_32_bit_integer(inner_expr, cx)) {
                return Rc::clone(inner_expr);
            }
        }
        if let Data::Binary {
            op: bop,
            left,
            right,
        } = &expr.data
        {
            if bop == "^" {
                let (left, right) = if matches!(&left.data, Data::Unary { op, prefix: true, .. } if op == "~")
                {
                    (bitwise_negate(left, true, cx), Rc::clone(right))
                } else {
                    (Rc::clone(left), bitwise_negate(right, true, cx))
                };
                return binary(n, "^", left, right);
            }
        }
    }

    if let Some(ev) = eval::prefix_constant(n, &operand, cx) {
        return ev;
    }
    Rc::clone(n)
}

fn is_target(op: &str) -> bool {
    matches!(op, "!" | "typeof" | "void" | "delete" | "+" | "-" | "~")
}

fn delete_keeps(e: &N) -> bool {
    matches!(
        e.data,
        Data::Symbol {
            kind: SymKind::Ref,
            ..
        } | Data::Dot { .. }
            | Data::Sub { .. }
            | Data::Chain { .. }
            | Data::Infinity
    )
}

fn lift_sequences(n: &N, op: &str, expr: &N, cx: &Cx, active: &mut HashSet<usize>) -> Option<N> {
    if cx.opts.sequences_limit <= 0 {
        return None;
    }
    let Data::Seq { exprs } = &expr.data else {
        return None;
    };
    if exprs.is_empty() {
        return None;
    }
    let mut xs = Vec::with_capacity(exprs.len());
    let last = exprs.len() - 1;
    for (i, e) in exprs.iter().enumerate() {
        if i == last {
            xs.push(unary(n, op, Rc::clone(e)));
        } else {
            push_flat(&mut xs, Rc::clone(e));
        }
    }
    Some(optimize_sequence(&sequence_node(n, xs), cx, active))
}

fn optimize_sequence(n: &N, cx: &Cx, active: &mut HashSet<usize>) -> N {
    let Data::Seq { exprs } = &n.data else {
        return optimize_produced(Rc::clone(n), cx, active);
    };
    if !cx.opts.side_effects {
        return polish_tail(exprs.clone(), n, cx, active);
    }
    let mut kept = Vec::new();
    let last = exprs.len().saturating_sub(1);
    let mut first = first_in_statement(cx);
    for (i, e) in exprs.iter().enumerate() {
        if i < last {
            if let Some(part) = drop_side_effect_free(e, cx, first) {
                push_flat(&mut kept, part);
                first = false;
            }
        } else {
            push_flat(&mut kept, Rc::clone(e));
        }
    }
    let before_trim = kept.len();
    while kept.len() > 1 && is_undefined(kept.last().unwrap(), cx) {
        kept.pop();
    }
    if kept.len() < before_trim {
        if let Some(end) = kept.pop() {
            kept.push(unary(n, "void", end));
        }
    }
    if kept.is_empty() {
        return num(n, 0.0);
    }
    if kept.len() == 1 {
        let only = maintain_this_binding(kept.pop().unwrap(), cx);
        // `if (!(self instanceof AST_Sequence)) self = self.optimize(compressor)`: the `(0, x)` that keeps
        // the binding of `delete (0, x)` is left as it is (optimizing it made the same sequence again).
        if matches!(only.data, Data::Seq { .. }) {
            return only;
        }
        return optimize_produced(only, cx, active);
    }
    polish_tail(kept, n, cx, active)
}

fn polish_tail(mut exprs: Vec<N>, span: &N, cx: &Cx, active: &mut HashSet<usize>) -> N {
    if let Some(last) = exprs.pop() {
        exprs.push(optimize_produced(last, cx, active));
    }
    if exprs.len() == 1 {
        exprs.pop().unwrap()
    } else {
        sequence_node(span, exprs)
    }
}

fn optimize_produced(n: N, cx: &Cx, active: &mut HashSet<usize>) -> N {
    match &n.data {
        Data::True => optimize_bool(true, &n, cx),
        Data::False => optimize_bool(false, &n, cx),
        Data::Unary {
            op, prefix: true, ..
        } if is_target(op) => optimize_inner(&n, cx, active),
        Data::Seq { .. } => optimize_sequence(&n, cx, active),
        _ => n,
    }
}

/// terser `index.js` `def_optimize(AST_Boolean)`.
pub(crate) fn optimize_bool(value: bool, span: &N, cx: &Cx) -> N {
    if in_boolean_context(cx) {
        return num(span, if value { 1.0 } else { 0.0 });
    }
    if cx.opts.booleans {
        if let Some(parent) = parent_of_self(cx) {
            if let Data::Binary { op, .. } = &parent.data {
                if op == "==" || op == "!=" {
                    return num(span, if value { 1.0 } else { 0.0 });
                }
            }
        }
        let bit = if value { 0.0 } else { 1.0 };
        return unary(span, "!", num(span, bit));
    }
    atom(span, if value { Data::True } else { Data::False })
}

fn maintain_this_binding(val: N, cx: &Cx) -> N {
    let Some(orig) = cx.parents.last() else {
        return val;
    };
    let Some(parent) = parent_of_self(cx) else {
        return val;
    };
    let bind = match &parent.data {
        Data::Unary {
            op, prefix: true, ..
        } if op == "delete" => true,
        Data::Call {
            expr,
            is_new: false,
            ..
        } if Rc::ptr_eq(expr, orig) => {
            matches!(
                val.data,
                Data::Chain { .. } | Data::Dot { .. } | Data::Sub { .. }
            ) || matches!(&val.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval")
        }
        _ => false,
    };
    if bind {
        let span = Rc::clone(&val);
        let zero = num(&span, 0.0);
        sequence_node(&span, vec![zero, val])
    } else {
        val
    }
}

fn is_undefined(n: &N, cx: &Cx) -> bool {
    if has_undefined_flag(n) {
        return true;
    }
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" && !may_side_effect(expr, cx) => true,
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } if name == "undefined" && !cx.declared_ref(n, name) => true,
        _ => false,
    }
}

pub(crate) fn in_boolean_context(cx: &Cx) -> bool {
    if !cx.opts.booleans || cx.parents.len() < 2 {
        return false;
    }
    let mut self_n = Rc::clone(cx.parents.last().unwrap());
    for i in (0..cx.parents.len() - 1).rev() {
        let p = &cx.parents[i];
        if bool_stop(p, &self_n) {
            return true;
        }
        if bool_propagate(p, &self_n) {
            self_n = Rc::clone(p);
        } else {
            return false;
        }
    }
    false
}

fn bool_stop(p: &N, self_n: &N) -> bool {
    match &p.data {
        Data::Simple { .. } => true,
        Data::Cond { cond, .. } if cond.id() == self_n.id() => true,
        Data::Do { cond, .. } | Data::While { cond, .. } if cond.id() == self_n.id() => true,
        Data::For {
            cond: Some(cond), ..
        } if cond.id() == self_n.id() => true,
        Data::If { cond, .. } if cond.id() == self_n.id() => true,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "!" && expr.id() == self_n.id() => true,
        _ => false,
    }
}

fn bool_propagate(p: &N, self_n: &N) -> bool {
    match &p.data {
        // terser 5.46.2 treats `??` as a boolean operator here (later versions do not).
        Data::Binary { op, .. } if op == "&&" || op == "||" || op == "??" => true,
        Data::Cond { .. } => true,
        Data::Seq { exprs } => exprs.last().is_some_and(|e| e.id() == self_n.id()),
        _ => false,
    }
}

fn in_32_bit_context(cx: &Cx) -> bool {
    in_32_bit_context_of(cx, false)
}

/// terser `Compressor.in_32_bit_context(other_operand_must_be_number)`.
pub(crate) fn in_32_bit_context_of(cx: &Cx, other_number: bool) -> bool {
    if !cx.opts.evaluate || cx.parents.len() < 2 {
        return false;
    }
    let mut self_n = Rc::clone(cx.parents.last().unwrap());
    for i in (0..cx.parents.len() - 1).rev() {
        let p = &cx.parents[i];
        if let Data::Binary { op, left, right } = &p.data {
            if bitwise_binop(op) {
                if other_number {
                    let other = if left.id() == self_n.id() {
                        right
                    } else {
                        left
                    };
                    return is_number(other);
                }
                return true;
            }
        }
        if let Data::Unary {
            op, prefix: true, ..
        } = &p.data
        {
            return op == "~";
        }
        let propagate = match &p.data {
            Data::Binary { op, right, .. }
                if matches!(op.as_str(), "&&" | "||" | "??") && right.id() == self_n.id() =>
            {
                true
            }
            Data::Cond { cond, .. } if cond.id() != self_n.id() => true,
            Data::Seq { exprs } => exprs.last().is_some_and(|e| e.id() == self_n.id()),
            _ => false,
        };
        if propagate {
            self_n = Rc::clone(p);
        } else {
            return false;
        }
    }
    false
}

fn bitwise_binop(op: &str) -> bool {
    matches!(op, "<<" | ">>" | "&" | "|" | "^" | "<<<")
}

pub(crate) fn is_32_bit_integer(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Number { value, .. } => value.is_finite() && *value == (to_int32(*value) as f64),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "~" => is_number(expr),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "+" => is_32_bit_integer(expr, cx),
        Data::Binary { op, left, right } if bitwise_binop(op) => {
            is_number(left) || is_number(right)
        }
        _ => false,
    }
}

pub(crate) fn bitwise_negate(node: &N, force_32: bool, cx: &Cx) -> N {
    if let Data::Number { value, .. } = &node.data {
        let neg = !to_int32(*value);
        let neg_s = codegen::js_number(neg as f64);
        let val_s = codegen::js_number(*value);
        if neg_s.len() > val_s.len() {
            return unary(node, "~", Rc::clone(node));
        }
        return num(node, neg as f64);
    }
    if let Data::Unary {
        op,
        expr,
        prefix: true,
    } = &node.data
    {
        if op == "~" && (force_32 || is_32_bit_integer(expr, cx)) {
            return Rc::clone(expr);
        }
    }
    unary(node, "~", Rc::clone(node))
}

pub(crate) fn first_in_statement(cx: &Cx) -> bool {
    crate::conditional::first_in_statement(cx)
}

pub(crate) fn best_of(cx: &Cx, a: &N, b: &N) -> N {
    crate::size::best_of(first_in_statement(cx), a, b)
}

/// terser `inference.js` `negate`.
pub(crate) fn negate(n: &N, cx: &Cx, first: bool) -> N {
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "!" => Rc::clone(expr),
        Data::Seq { exprs } if !exprs.is_empty() => {
            let mut xs = exprs.clone();
            let last = xs.pop().unwrap();
            xs.push(negate(&last, cx, false));
            sequence_node(n, xs)
        }
        Data::Cond { cond, cons, alt } => {
            let alt_node = atom(
                n,
                Data::Cond {
                    cond: Rc::clone(cond),
                    cons: negate(cons, cx, false),
                    alt: negate(alt, cx, false),
                },
            );
            best_negation(n, alt_node, first)
        }
        Data::Binary { op, left, right } => negate_binary(n, op, left, right, cx, first),
        _ => unary(n, "!", Rc::clone(n)),
    }
}

fn negate_binary(n: &N, op: &str, left: &N, right: &N, cx: &Cx, first: bool) -> N {
    if cx.opts.unsafe_comps {
        let flipped = match op {
            "<=" => Some(">"),
            "<" => Some(">="),
            ">=" => Some("<"),
            ">" => Some("<="),
            _ => None,
        };
        if let Some(flipped) = flipped {
            return binary(n, flipped, Rc::clone(left), Rc::clone(right));
        }
    }
    let flipped = match op {
        "==" => "!=",
        "!=" => "==",
        "===" => "!==",
        "!==" => "===",
        "&&" => "||",
        "||" => "&&",
        _ => return unary(n, "!", Rc::clone(n)),
    };
    if op == "&&" || op == "||" {
        let node = binary(
            n,
            flipped,
            negate(left, cx, first),
            negate(right, cx, false),
        );
        return best_negation(n, node, first);
    }
    binary(n, flipped, Rc::clone(left), Rc::clone(right))
}

/// terser `inference.js` `negate` `best`: only `alt` is wrapped in a statement when first.
fn best_negation(orig: &N, alt: N, first: bool) -> N {
    let negated = unary(orig, "!", Rc::clone(orig));
    let alt_size = if first {
        crate::size::statement_size(&alt)
    } else {
        crate::size::size(&alt)
    };
    if crate::size::size(&negated) > alt_size {
        alt
    } else {
        negated
    }
}

fn parent_of_self(cx: &Cx) -> Option<&N> {
    let len = cx.parents.len();
    if len < 2 {
        None
    } else {
        Some(&cx.parents[len - 2])
    }
}

fn sequence_node(span: &N, exprs: Vec<N>) -> N {
    let mut flat = Vec::new();
    for e in exprs {
        push_flat(&mut flat, e);
    }
    if flat.len() == 1 {
        flat.pop().unwrap()
    } else if flat.is_empty() {
        num(span, 0.0)
    } else {
        atom(span, Data::Seq { exprs: flat })
    }
}

fn push_flat(out: &mut Vec<N>, e: N) {
    if let Data::Seq { exprs } = &e.data {
        for inner in exprs {
            push_flat(out, Rc::clone(inner));
        }
    } else {
        out.push(e);
    }
}

/// terser `inference.js` `has_side_effects` for nodes this pass asks about.
pub(crate) fn may_side_effect(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::This
        | Data::RegExp { .. }
        | Data::Hole => false,
        Data::Func {
            kind: FuncKind::Expr | FuncKind::Arrow,
            ..
        } => false,
        Data::Unary { op, expr, .. } => {
            matches!(op.as_str(), "delete" | "++" | "--") || may_side_effect(expr, cx)
        }
        Data::Binary { left, right, .. } => may_side_effect(left, cx) || may_side_effect(right, cx),
        Data::Seq { exprs } | Data::Array { elements: exprs } => {
            exprs.iter().any(|e| may_side_effect(e, cx))
        }
        Data::Cond { cond, cons, alt } => {
            may_side_effect(cond, cx) || may_side_effect(cons, cx) || may_side_effect(alt, cx)
        }
        Data::Symbol { .. } => !symbol_read_is_pure(n, cx),
        Data::Object { props } => props.iter().any(|p| prop_may_effect(p, cx)),
        // `AST_Class`: the heritage and the properties.
        Data::Class { extends, props, .. } => {
            extends.as_ref().is_some_and(|e| may_side_effect(e, cx))
                || props.iter().any(|p| prop_may_effect(p, cx))
        }
        Data::Spread { expr } | Data::Chain { expr } => may_side_effect(expr, cx),
        // `AST_Call`: a pure callee (annotation, `pure_funcs`, or by `unsafe` /
        // `pure_new`) or a pure native method leaves the arguments.
        Data::Call { expr, args, .. }
            if crate::call::is_callee_pure(n)
                || crate::natives::callee_pure_by_options(n, cx)
                || (crate::natives::is_call_pure(expr, cx) && !may_side_effect(expr, cx)) =>
        {
            args.iter().any(|a| may_side_effect(a, cx))
        }
        // `AST_Dot` / `AST_Sub`: a nullish short-circuit only runs the receiver;
        // otherwise a read that may throw on access is an effect.
        Data::Dot { expr, optional, .. } => {
            if crate::eval::is_nullish(n, cx) {
                return may_side_effect(expr, cx);
            }
            (!*optional && crate::eval::may_throw_on_access(expr, cx)) || may_side_effect(expr, cx)
        }
        Data::Sub {
            expr,
            prop,
            optional,
        } => {
            if crate::eval::is_nullish(n, cx) {
                return may_side_effect(expr, cx);
            }
            (!*optional && crate::eval::may_throw_on_access(expr, cx))
                || may_side_effect(prop, cx)
                || may_side_effect(expr, cx)
        }
        _ => true,
    }
}

fn prop_may_effect(n: &N, cx: &Cx) -> bool {
    match &n.data {
        Data::Prop {
            method, key, value, ..
        } => {
            let key_fx = match key {
                Key::Computed(expr) => may_side_effect(expr, cx),
                _ => false,
            };
            key_fx || (method.is_none() && may_side_effect(value, cx))
        }
        Data::Spread { expr } => may_side_effect(expr, cx),
        // `AST_ClassProperty`: a computed key, or a static initializer.
        Data::Field {
            key,
            value,
            static_,
            ..
        } => {
            matches!(key, Key::Computed(expr) if may_side_effect(expr, cx))
                || (*static_ && value.as_ref().is_some_and(|v| may_side_effect(v, cx)))
        }
        // `AST_ClassStaticBlock`: its statements.
        Data::StaticBlock { body } => body.iter().any(|st| match &st.data {
            Data::Empty => false,
            Data::Simple { body } => may_side_effect(body, cx),
            _ => true,
        }),
        _ => true,
    }
}

fn symbol_read_is_pure(n: &N, cx: &Cx) -> bool {
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &n.data
    else {
        return false;
    };
    if cx.is_declared(n, name)
        || matches!(
            name.as_str(),
            "Number" | "String" | "Array" | "Object" | "Function" | "Promise"
        )
    {
        return true;
    }
    // `is_declared`: `unsafe && global_names(name)`.
    if crate::natives::declared_global(name, cx) {
        return true;
    }
    // terser `AST_Lambda.init_scope_vars` defines `arguments` in every function but an
    // arrow, so a read inside one is declared. The binder does not define it.
    name == "arguments"
        && cx.parents.iter().any(|p| {
            matches!(
                p.data,
                Data::Func {
                    kind: FuncKind::Decl | FuncKind::Expr | FuncKind::Accessor,
                    ..
                }
            )
        })
}

/// terser `lib/compress/drop-side-effect-free.js` `AST_Node#drop_side_effect_free`.
pub(crate) fn drop_side_effect_free(n: &N, cx: &Cx, first: bool) -> Option<N> {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::This
        | Data::RegExp { .. }
        | Data::Hole => None,
        Data::Func {
            kind: FuncKind::Expr | FuncKind::Arrow,
            ..
        } => None,
        Data::Class {
            stmt: false,
            name,
            extends,
            props,
        } => drop_class(n, name.as_ref(), extends.as_ref(), props, cx),
        Data::Unary { op, expr, .. } => drop_unary(n, op, expr, cx, first),
        Data::Binary { op, left, right } => drop_binary(n, op, left, right, cx, first),
        Data::Assign {
            logical,
            left,
            right,
            ..
        } => drop_assign(n, *logical, left, right, cx, first),
        Data::Yield { .. } | Data::Await { .. } => Some(Rc::clone(n)),
        Data::Call { expr, .. } => drop_call(n, expr, cx, first),
        Data::Seq { exprs } => drop_sequence(n, exprs, cx),
        Data::Cond { cond, cons, alt } => drop_cond(n, cond, cons, alt, cx),
        Data::Symbol { .. } => {
            if symbol_read_is_pure(n, cx) {
                None
            } else {
                Some(Rc::clone(n))
            }
        }
        Data::Array { elements } => seq_from_parts(n, trim_list(elements, cx, first)),
        Data::Object { props } => {
            let mut parts = Vec::new();
            let mut first_flag = first;
            for p in props {
                if let Some(k) = drop_prop(p, cx, first_flag) {
                    push_flat(&mut parts, k);
                    first_flag = false;
                }
            }
            seq_from_parts(n, parts)
        }
        Data::Dot { expr, optional, .. } => drop_access(n, expr, None, *optional, cx, first),
        Data::Sub {
            expr,
            prop,
            optional,
        } => drop_access(n, expr, Some(prop), *optional, cx, first),
        Data::Chain { expr } | Data::Spread { expr } => drop_side_effect_free(expr, cx, first),
        Data::Template { segments } => {
            let mut parts = Vec::new();
            let mut first_flag = first;
            for seg in segments {
                if let Seg::Expr(e) = seg {
                    if let Some(k) = drop_side_effect_free(e, cx, first_flag) {
                        push_flat(&mut parts, k);
                        first_flag = false;
                    }
                }
            }
            seq_from_parts(n, parts)
        }
        _ => Some(Rc::clone(n)),
    }
}

/// terser `drop-side-effect-free.js` `AST_Assign`: a write to a property of a constant
/// expression (`(class{}).v = 1`) keeps only the value's effects.
fn drop_assign(n: &N, logical: bool, left: &N, right: &N, cx: &Cx, first: bool) -> Option<N> {
    if logical {
        return Some(Rc::clone(n));
    }
    // An `AST_Constant` target has no side effects and is a constant expression.
    if crate::eval::global_atom_ref(left, cx) {
        return drop_side_effect_free(right, cx, first);
    }
    let strict_const = cx.lookup("use strict").is_some()
        && matches!(&left.data, Data::Dot { expr, .. } | Data::Sub { expr, .. } if crate::eval::is_constant(expr));
    if may_side_effect(left, cx) || strict_const {
        return Some(Rc::clone(n));
    }
    cx.set_write_only(n, true);
    let mut obj = left;
    while let Data::Dot { expr, .. } | Data::Sub { expr, .. } = &obj.data {
        obj = expr;
    }
    // `left.is_constant_expression(compressor.find_parent(AST_Scope))`
    let constant = cx.syms.as_ref().is_some_and(|table| {
        let scope = cx
            .parents
            .iter()
            .rev()
            .skip(1)
            .filter(|p| {
                matches!(
                    p.data,
                    Data::Func { .. } | Data::Class { .. } | Data::Toplevel { .. }
                )
            })
            .find_map(|p| table.scope_of(p))
            .or(Some(0));
        crate::reduce_vars::is_constant_expression(obj, table, scope)
    });
    if constant {
        return drop_side_effect_free(right, cx, first);
    }
    Some(Rc::clone(n))
}

/// terser `drop-side-effect-free.js` `AST_Class`.
/// terser `drop_side_effect_free(AST_DefClass)`: the class's effects as a statement.
pub(crate) fn drop_class_statement(n: &N, cx: &Cx) -> Option<N> {
    let Data::Class {
        stmt: true,
        name,
        extends,
        props,
    } = &n.data
    else {
        return Some(Rc::clone(n));
    };
    let out = drop_class(n, name.as_ref(), extends.as_ref(), props, cx)?;
    if Rc::ptr_eq(&out, n) {
        return Some(out);
    }
    Some(atom(n, Data::Simple { body: out }))
}

/// terser `drop_side_effect_free(AST_Class)`.
fn drop_class(n: &N, name: Option<&N>, extends: Option<&N>, props: &[N], cx: &Cx) -> Option<N> {
    if class_self_referential(name, extends, props, cx) && may_side_effect(n, cx) {
        return Some(Rc::clone(n));
    }
    let mut effects = Vec::new();
    if let Some(e) = extends {
        if let Some(k) = drop_side_effect_free(e, cx, false) {
            push_flat(&mut effects, k);
        }
    }
    for p in props {
        match &p.data {
            // `AST_ClassStaticBlock`: kept whole when it has side effects.
            Data::StaticBlock { .. } => {
                if prop_may_effect(p, cx) {
                    return Some(Rc::clone(n));
                }
            }
            // `AST_ClassProperty`: the computed key, then a static initializer.
            Data::Field {
                key,
                value,
                static_,
                ..
            } => {
                if let ast::Key::Computed(k) = key {
                    if let Some(k) = drop_side_effect_free(k, cx, false) {
                        push_flat(&mut effects, k);
                    }
                }
                if *static_ {
                    if let Some(v) = value {
                        if let Some(v) = drop_side_effect_free(v, cx, false) {
                            push_flat(&mut effects, v);
                        }
                    }
                }
            }
            // `AST_ConciseMethod` and the accessors: the computed key.
            Data::Prop {
                key: ast::Key::Computed(k),
                ..
            } => {
                if let Some(k) = drop_side_effect_free(k, cx, false) {
                    push_flat(&mut effects, k);
                }
            }
            _ => {}
        }
    }
    seq_from_parts(n, effects)
}

/// terser `AST_Class.is_self_referential`: a part run at definition time (`extends`,
/// static blocks, computed keys, static initializers) reads the class name or the
/// class's `this` (outside a non-arrow function).
fn class_self_referential(name: Option<&N>, extends: Option<&N>, props: &[N], cx: &Cx) -> bool {
    fn rec(n: &N, own: Option<(&str, Option<usize>)>, class_this: bool, cx: &Cx) -> bool {
        match &n.data {
            Data::This => return class_this,
            Data::Symbol {
                kind: SymKind::Ref,
                name,
                ..
            } => {
                return own.is_some_and(|(own_name, own_id)| {
                    match (own_id, cx.syms.as_ref().and_then(|t| t.def_of(n))) {
                        (Some(a), Some(b)) => a == b,
                        _ => name == own_name,
                    }
                });
            }
            Data::Func { kind, .. } if *kind != FuncKind::Arrow => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c, own, false, cx));
                return hit;
            }
            _ => {}
        }
        let mut hit = false;
        ast::walk_children(n, &mut |c| hit = hit || rec(c, own, class_this, cx));
        hit
    }
    let own = name.and_then(|nm| match &nm.data {
        Data::Symbol { name, .. } => {
            Some((name.as_str(), cx.syms.as_ref().and_then(|t| t.def_of(nm))))
        }
        _ => None,
    });
    let mut parts: Vec<&N> = extends.into_iter().collect();
    for p in props {
        match &p.data {
            Data::StaticBlock { .. } => parts.push(p),
            Data::Field {
                key,
                value,
                static_,
                ..
            } => {
                if let ast::Key::Computed(k) = key {
                    parts.push(k);
                }
                if let (true, Some(v)) = (*static_, value) {
                    parts.push(v);
                }
            }
            Data::Prop {
                key: ast::Key::Computed(k),
                ..
            } => parts.push(k),
            _ => {}
        }
    }
    parts.into_iter().any(|p| rec(p, own, true, cx))
}

/// terser `drop_side_effect_free(AST_Call)`. A pure annotation keeps argument
/// effects. An unreferenced function expression drops its completion value
/// (`process_expression(false)`).
fn drop_call(n: &N, expr: &N, cx: &Cx, first: bool) -> Option<N> {
    // `is_nullish_shortcircuited(this)`: only the callee expression runs.
    if crate::eval::is_nullish_shortcircuited(n, cx) {
        return drop_side_effect_free(expr, cx, first);
    }
    if let Some(effects) = crate::call::pure_effects(n) {
        return seq_from_parts(n, effects);
    }
    let Data::Call { args, .. } = &n.data else {
        return Some(Rc::clone(n));
    };
    // `is_callee_pure` by `unsafe` / `pure_new`: the arguments' effects.
    if crate::natives::callee_pure_by_options(n, cx) {
        return seq_from_parts(n, trim_list(args, cx, first));
    }
    // `this.expression.is_call_pure(compressor)`: the receiver and the arguments.
    if crate::natives::is_call_pure(expr, cx) {
        let Data::Dot { expr: recv, .. } = &expr.data else {
            return Some(Rc::clone(n));
        };
        let mut exprs = vec![Rc::clone(recv)];
        exprs.extend(args.iter().cloned());
        return seq_from_parts(n, trim_list(&exprs, cx, first));
    }
    if func_expr_unreferenced(expr, cx) {
        // terser `this.clone()`: the call is a new node even when
        // `process_expression` leaves the function as it was.
        // `process_expression` edits the function in place (it keeps its id and flags).
        let rewritten = crate::eval::process_expression(expr, false, Some(cx));
        let Data::Call {
            args,
            optional,
            is_new,
            ..
        } = &n.data
        else {
            return Some(Rc::clone(n));
        };
        return Some(ast::Node::copy(
            n,
            Data::Call {
                expr: rewritten,
                args: args.clone(),
                optional: *optional,
                is_new: *is_new,
            },
        ));
    }
    Some(Rc::clone(n))
}

fn func_expr_unreferenced(expr: &N, cx: &Cx) -> bool {
    let Data::Func { kind, name, .. } = &expr.data else {
        return false;
    };
    if !matches!(kind, FuncKind::Expr | FuncKind::Arrow) {
        return false;
    }
    let Some(name) = name else {
        return true;
    };
    let Some(table) = &cx.syms else {
        return false;
    };
    let Some(id) = table.def_of(name) else {
        return false;
    };
    table.defs.get(id).is_some_and(|d| d.ref_count() == 0)
}

/// terser `drop_side_effect_free(AST_Dot)` / `AST_Sub`.
fn drop_access(
    n: &N,
    expr: &N,
    prop: Option<&N>,
    optional: bool,
    cx: &Cx,
    first: bool,
) -> Option<N> {
    // `is_nullish_shortcircuited(this)`: only the receiver runs.
    if crate::eval::is_nullish_shortcircuited(n, cx) {
        return drop_side_effect_free(expr, cx, first);
    }
    if !optional && crate::eval::may_throw_on_access(expr, cx) {
        return Some(Rc::clone(n));
    }
    let property = prop.and_then(|p| drop_side_effect_free(p, cx, false));
    if property.is_some() && optional {
        return Some(Rc::clone(n));
    }
    match (drop_side_effect_free(expr, cx, first), property) {
        (Some(e), Some(p)) => Some(sequence_node(n, vec![e, p])),
        (Some(e), None) => Some(e),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    }
}

fn drop_unary(n: &N, op: &str, expr: &N, cx: &Cx, first: bool) -> Option<N> {
    if matches!(op, "delete" | "++" | "--") {
        cx.set_write_only(n, !may_side_effect(expr, cx));
        return Some(Rc::clone(n));
    }
    if op == "typeof"
        && matches!(
            expr.data,
            Data::Symbol {
                kind: SymKind::Ref,
                ..
            }
        )
    {
        return None;
    }
    let inner = drop_side_effect_free(expr, cx, first);
    if first {
        if let Some(ref e) = inner {
            if is_iife_call(e) {
                if Rc::ptr_eq(e, expr) && op == "!" {
                    return Some(Rc::clone(n));
                }
                return Some(negate(e, cx, first));
            }
        }
    }
    inner
}

fn drop_binary(n: &N, op: &str, left: &N, right: &N, cx: &Cx, first: bool) -> Option<N> {
    let Some(right_d) = drop_side_effect_free(right, cx, false) else {
        return drop_side_effect_free(left, cx, first);
    };
    if matches!(op, "&&" | "||" | "??") {
        if Rc::ptr_eq(&right_d, right) {
            return Some(Rc::clone(n));
        }
        return Some(binary(n, op, Rc::clone(left), right_d));
    }
    match drop_side_effect_free(left, cx, first) {
        None => drop_side_effect_free(&right_d, cx, first),
        Some(l) => Some(sequence_node(n, vec![l, right_d])),
    }
}

fn drop_sequence(n: &N, exprs: &[N], cx: &Cx) -> Option<N> {
    let Some(last) = exprs.last() else {
        return None;
    };
    let tail = drop_side_effect_free(last, cx, false);
    if tail.as_ref().is_some_and(|t| Rc::ptr_eq(t, last)) {
        return Some(Rc::clone(n));
    }
    let mut kept: Vec<N> = exprs[..exprs.len() - 1].iter().cloned().collect();
    if let Some(tail) = tail {
        kept.push(tail);
    }
    seq_from_parts(n, kept)
}

fn drop_cond(n: &N, cond: &N, cons: &N, alt: &N, cx: &Cx) -> Option<N> {
    let c = drop_side_effect_free(cons, cx, false);
    let a = drop_side_effect_free(alt, cx, false);
    let same = c.as_ref().is_some_and(|x| Rc::ptr_eq(x, cons))
        && a.as_ref().is_some_and(|x| Rc::ptr_eq(x, alt));
    if same {
        return Some(Rc::clone(n));
    }
    match (c, a) {
        (None, None) => drop_side_effect_free(cond, cx, false),
        (None, Some(a)) => Some(binary(n, "||", Rc::clone(cond), a)),
        (Some(c), None) => Some(binary(n, "&&", Rc::clone(cond), c)),
        (Some(c), Some(a)) => Some(atom(
            n,
            Data::Cond {
                cond: Rc::clone(cond),
                cons: c,
                alt: a,
            },
        )),
    }
}

fn drop_prop(n: &N, cx: &Cx, first: bool) -> Option<N> {
    match &n.data {
        Data::Prop {
            method, key, value, ..
        } => {
            let key_fx = match key {
                Key::Computed(expr) => drop_side_effect_free(expr, cx, first),
                _ => None,
            };
            let val_fx = if method.is_some() {
                None
            } else {
                drop_side_effect_free(value, cx, first && key_fx.is_none())
            };
            match (key_fx, val_fx) {
                (Some(k), Some(v)) => Some(sequence_node(n, vec![k, v])),
                (Some(k), None) => Some(k),
                (None, Some(v)) => Some(v),
                (None, None) => None,
            }
        }
        Data::Spread { expr } => drop_side_effect_free(expr, cx, first),
        _ => Some(Rc::clone(n)),
    }
}

fn trim_list(nodes: &[N], cx: &Cx, mut first: bool) -> Vec<N> {
    let mut out = Vec::new();
    for n in nodes {
        if let Some(k) = drop_side_effect_free(n, cx, first) {
            push_flat(&mut out, k);
            first = false;
        }
    }
    out
}

fn seq_from_parts(span: &N, parts: Vec<N>) -> Option<N> {
    if parts.is_empty() {
        None
    } else if parts.len() == 1 {
        parts.into_iter().next()
    } else {
        Some(sequence_node(span, parts))
    }
}

/// terser `def_optimize(AST_Sub)` `OPT_ARGUMENTS` (`arguments` option): `arguments[i]`
/// in a function whose parameters are plain names is the `i`th parameter. Appending
/// `argument_N` parameters (`keep_fargs: false`) is not ported: the function is not
/// the node being optimized.
pub(crate) fn opt_arguments(n: &N, expr: &N, prop: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.arguments {
        return None;
    }
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &expr.data
    else {
        return None;
    };
    let Data::Number { value: index, .. } = &prop.data else {
        return None;
    };
    if name != "arguments" {
        return None;
    }
    // `expr.scope`: the nearest function or class (block scopes are skipped).
    let func = cx
        .parents
        .iter()
        .rev()
        .find(|p| matches!(p.data, Data::Func { .. } | Data::Class { .. }))?;
    let Data::Func {
        kind, args, body, ..
    } = &func.data
    else {
        return None;
    };
    if *kind == FuncKind::Arrow {
        return None;
    }
    let table = cx.syms.as_ref()?;
    let def = &table.defs[table.def_of(expr)?];
    // `expr.definition().orig.length == 1`: the function's own `arguments`, not a
    // parameter, `var` or block declaration of that name.
    let mut declared = HashSet::default();
    for arg in args {
        crate::collect_binding(arg, &mut declared);
    }
    crate::scan_hoisted(body, &mut declared);
    if !def.funarg || def.undeclared || declared.contains("arguments") {
        return None;
    }
    let mut seen = HashSet::default();
    for arg in args {
        let Data::Symbol { name, .. } = &arg.data else {
            return None;
        };
        if !seen.insert(name.as_str()) {
            return None;
        }
    }
    let added = PENDING_PARAMS.with(|p| p.borrow().get(&func.id()).cloned().unwrap_or_default());
    let len = args.len() + added.len();
    let whole = *index >= 0.0 && index.fract() == 0.0;
    if !(whole && *index < args.len() as f64) {
        // `argname` is `undefined`: with `keep_fargs: false` and `index < argnames.length + 5`
        // the function gets `argument_<n>` parameters up to the index (`fn.create_symbol`).
        if cx.opts.keep_fargs || !(*index < (len + 5) as f64) {
            return None;
        }
        let mut names = added;
        let i = *index as usize;
        if !whole || *index < 0.0 {
            return None;
        }
        if i < len {
            let name = names[i - args.len()].clone();
            return Some(atom(
                n,
                Data::Symbol {
                    name,
                    kind: SymKind::Ref,
                    quote: None,
                },
            ));
        }
        let taken = |s: &str| declared.contains(s) || seen.contains(s);
        while args.len() + names.len() <= i {
            let base = format!("argument_{}", args.len() + names.len());
            let mut name = base.clone();
            let mut k = 0;
            while taken(&name) || names.contains(&name) {
                name = format!("{base}${k}");
                k += 1;
            }
            names.push(name);
        }
        let name = names[i - args.len()].clone();
        PENDING_PARAMS.with(|p| p.borrow_mut().insert(func.id(), names));
        return Some(atom(
            n,
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                quote: None,
            },
        ));
    }
    let param = &args[*index as usize];
    if cx.lookup("use strict").is_some() {
        let id = table.def_of(param)?;
        let pdef = &table.defs[id];
        if !cx.opts.reduce_vars || pdef.assignments > 0 || pdef.orig_count > 1 {
            return None;
        }
    }
    let Data::Symbol { name: pname, .. } = &param.data else {
        return None;
    };
    // `make_node(AST_SymbolRef, self, argname)` and `sym.reference({})`.
    let sym = atom(
        n,
        Data::Symbol {
            name: pname.clone(),
            kind: SymKind::Ref,
            quote: None,
        },
    );
    // `clear_flag(argname, UNUSED)`.
    crate::drop_unused::unflag_param(param);
    if let Some(id) = table.def_of(param) {
        table.copy_binding(param, &sym);
        table.defs[id]
            .clone_refs
            .set(table.defs[id].clone_refs.get() + 1);
        let scope = table.ref_scope.borrow().get(&expr.id()).copied();
        if let Some(scope) = scope {
            table.ref_scope.borrow_mut().insert(sym.id(), scope);
        }
    }
    Some(sym)
}

/// terser `index.js` `unsafe_undefined_ref`: with `unsafe_undefined`, a declared
/// `undefined` in scope (`find_variable`) stands for `void 0`.
pub(crate) fn unsafe_undefined_ref(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.unsafe_undefined || !cx.shadowed("undefined") {
        return None;
    }
    let r = atom(
        n,
        Data::Symbol {
            name: "undefined".into(),
            kind: SymKind::Ref,
            quote: None,
        },
    );
    // `set_flag(ref, UNDEFINED)`.
    UNDEFINED_FLAG.with(|s| s.borrow_mut().insert(r.id()));
    Some(r)
}

thread_local! {
    /// terser's `UNDEFINED` flag: the references `unsafe_undefined_ref` made.
    static UNDEFINED_FLAG: std::cell::RefCell<ast::IdSet> = std::cell::RefCell::new(ast::IdSet::default());
}

/// `has_flag(node, UNDEFINED)` (`inference.js` `is_undefined`).
pub(crate) fn has_undefined_flag(n: &N) -> bool {
    UNDEFINED_FLAG.with(|s| s.borrow().contains(&n.id()))
}

/// A new `minify` numbers its nodes from zero again.
pub(crate) fn clear_undefined_flags() {
    UNDEFINED_FLAG.with(|s| s.borrow_mut().clear());
}

thread_local! {
    /// `argument_<n>` parameters `opt_arguments` added, by function id: the function is
    /// rebuilt with them once its body is transformed (`fn.argnames.push(argname)`).
    static PENDING_PARAMS: std::cell::RefCell<ast::IdMap<Vec<String>>> = std::cell::RefCell::new(ast::IdMap::default());
}

/// The parameters `opt_arguments` added to function `func`, taken.
pub(crate) fn take_added_params(func: &N) -> Vec<N> {
    let names = PENDING_PARAMS
        .with(|p| p.borrow_mut().remove(&func.id()))
        .unwrap_or_default();
    names
        .into_iter()
        .map(|name| {
            atom(
                func,
                Data::Symbol {
                    name,
                    kind: SymKind::Funarg,
                    quote: None,
                },
            )
        })
        .collect()
}
