//! terser `lib/compress/index.js` `def_optimize(AST_Call)` and `def_optimize(AST_New)`.
//!
//! Inlining follows `lib/compress/inline.js` `inline_into_call`. A call is inlined
//! only on a path that function takes: a constant return, an identity function,
//! or a direct single-statement body that does not need a new binding.
//! Also `is_callee_pure` (`pure_funcs`) and `AST_Toplevel.drop_console`.

use ast::fx::FxHashSet as HashSet;
use ast::{Data, FuncKind, Key, Node, SymKind, N};
use std::cell::Cell;
use std::rc::Rc;

use crate::eval;
use crate::Cx;

thread_local! {
    static OPT_DEPTH: Cell<u8> = const { Cell::new(0) };
}

pub(crate) fn optimize(n: &N, cx: &Cx) -> Option<N> {
    if OPT_DEPTH.with(|d| d.get()) > 6 {
        return None;
    }
    let Data::Call {
        expr, args, is_new, ..
    } = &n.data
    else {
        return None;
    };
    if *is_new {
        return optimize_new(n, cx);
    }
    if cx.in_computed_key() {
        return None;
    }
    let (args, spread) = inline_array_like_spread(args);
    let ann = call_ann(n);
    let resolved = resolve_callee(expr, cx, ann.noinline);
    // Unused-argument trimming runs before `inline_into_call`, including for globals.
    let (func, args, trimmed) = match &resolved.func {
        Some(func) if cx.opts.unused && !uses_arguments(func, cx) => {
            trim_unused(func, &args, resolved.direct, cx)
        }
        _ => (resolved.func, args, false),
    };
    // `console.assert(c, ..)` with a condition that evaluates to `1` or `true`
    // is `void 0` (index.js 1744).
    if let Data::Dot {
        expr: obj, prop, ..
    } = &expr.data
    {
        if prop == "assert"
            && matches!(&obj.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "console" && !cx.declared_ref(obj, name))
        {
            if let Some(cond) = args.first() {
                let table = cx.syms.as_ref().filter(|_| cx.opts.reduce_vars);
                let value = if cx.opts.evaluate {
                    eval::eval_lit(cond, table, &cx.parents)
                } else {
                    None
                };
                if matches!(value, Some(eval::Lit::Bool(true)))
                    || matches!(value, Some(eval::Lit::Num(v)) if v == 1.0)
                {
                    return Some(polish(void0(n), cx));
                }
            }
        }
    }
    // A pure call in statement position contributes only its arguments' side effects.
    if is_callee_pure(n) && cx.opts.side_effects && cx.parent_is_simple() {
        let effects: Vec<N> = args.iter().filter(|a| !eval::is_pure(a)).cloned().collect();
        return Some(finish_seq(n, effects, cx));
    }
    if cx.opts.unsafe_opt && !contains_optional(expr) {
        // `RegExp`, `Symbol`, `.toString()`, `.join()`, `.charAt()` (natives.rs; the
        // result is already optimized where terser optimizes it).
        if let Some(rewritten) = crate::natives::unsafe_call(n, expr, &args, cx) {
            return Some(rewritten);
        }
        if let Some(rewritten) = unsafe_call(n, expr, &args, cx) {
            return Some(rewritten);
        }
    }
    // `unsafe_Function`: `Function(..)` with constant code (natives.rs).
    if let Some(rewritten) = crate::natives::unsafe_function(n, expr, &args, cx) {
        return Some(rewritten);
    }
    let loop_blocked = cx.in_loop() && !ann.inline_;
    if resolved.stop || loop_blocked || func.as_ref().is_some_and(|f| fn_pinned(f, cx)) {
        let callee = trimmed_callee(expr, func.as_ref(), trimmed, resolved.direct);
        return finish_call(n, callee, &args, trimmed, spread);
    }
    if let Some(func) = &func {
        let slot = crate::trace::reserve();
        let how = crate::trace::enter_how();
        let mut inlined = inline_into_call(n, expr, func, &args, cx, &ann, resolved.direct);
        let mut how = crate::trace::leave_how(how);
        if inlined.is_none() {
            inlined = drop_empty_call(n, func, &args, cx);
            how = Some("drop_empty");
        }
        if slot.is_some() {
            crate::trace::fill(
                slot,
                inlined
                    .as_ref()
                    .map(|out| trace_inline_call(n, expr, &args, how, out)),
            );
        }
        if let Some(rewritten) = inlined {
            if !resolved.direct {
                note_replaced(expr, cx);
            }
            return Some(rewritten);
        }
    }
    let callee = trimmed_callee(expr, func.as_ref(), trimmed, resolved.direct);
    let out = finish_call(n, callee, &args, trimmed, spread);
    // `compressor.parent() instanceof AST_SimpleStatement && is_iife_call(self)`:
    // `self.negate(compressor, true)` (inline.js 459-463). Only a call whose
    // optimizer runs is negated; the statement's own optimizer then sees `!call`.
    if cx.opts.negate_iife && cx.parent_is_simple() {
        let call = out.clone().unwrap_or_else(|| Rc::clone(n));
        if eval::is_iife_call(&call) {
            return Some(eval::unary(&call, "!", call.clone()));
        }
    }
    out
}

/// The `inline_call` trace event: the call as terser's `inline_into_call` sees it
/// (unused arguments trimmed, the callee as it was) and what replaced it.
fn trace_inline_call(
    n: &N,
    expr: &N,
    args: &[N],
    how: Option<&'static str>,
    out: &N,
) -> (&'static str, Vec<(&'static str, serde_json::Value)>) {
    let call = atom(
        n,
        Data::Call {
            expr: Rc::clone(expr),
            args: args.to_vec(),
            optional: false,
            is_new: false,
        },
    );
    (
        "inline_call",
        crate::trace::fields!(
            how = how.unwrap_or("?"),
            call = crate::trace::code(&call),
            out = crate::trace::code(out)
        ),
    )
}

fn trimmed_callee<'a>(expr: &'a N, func: Option<&'a N>, trimmed: bool, direct: bool) -> &'a N {
    if trimmed && direct {
        func.unwrap_or(expr)
    } else {
        expr
    }
}

fn finish_call(n: &N, expr: &N, args: &[N], trimmed: bool, spread: bool) -> Option<N> {
    if !trimmed && !spread {
        return None;
    }
    let Data::Call { optional, .. } = &n.data else {
        return None;
    };
    // keep: `self.args.length = pos` and `inline_array_like_spread(self.args)` edit the call (index.js 1696, 1741).
    Some(edit(
        n,
        Data::Call {
            expr: Rc::clone(expr),
            args: args.to_vec(),
            optional: *optional,
            is_new: false,
        },
    ))
}

struct Resolved {
    func: Option<N>,
    direct: bool,
    stop: bool,
}

/// `inline_into_call`: a global callee is not substituted when `toplevel.funcs` is off.
fn resolve_callee(expr: &N, cx: &Cx, noinline: bool) -> Resolved {
    if matches!(expr.data, Data::Func { .. }) {
        return Resolved {
            func: Some(Rc::clone(expr)),
            direct: true,
            stop: false,
        };
    }
    if !cx.opts.reduce_vars || noinline {
        return Resolved {
            func: None,
            direct: false,
            stop: false,
        };
    }
    let Some(fixed) = fixed_lambda(expr, cx) else {
        return Resolved {
            func: None,
            direct: false,
            stop: false,
        };
    };
    if retain_top(cx, &fixed) {
        return Resolved {
            func: None,
            direct: false,
            stop: true,
        };
    }
    // `inline_into_call` returns for a global callee, but `def_optimize(AST_Call)`
    // has already trimmed the arguments against `fn.fixed_value()` (a global
    // `const` keeps its fixed value when exposed).
    if def_flag(expr, cx, |d| d.global) && !cx.opts.toplevel_funcs {
        return Resolved {
            func: Some(fixed),
            direct: false,
            stop: true,
        };
    }
    Resolved {
        func: Some(fixed),
        direct: false,
        stop: false,
    }
}

fn fixed_lambda(expr: &N, cx: &Cx) -> Option<N> {
    let Data::Symbol {
        kind: SymKind::Ref, ..
    } = &expr.data
    else {
        return None;
    };
    let table = cx.syms.as_ref()?;
    let id = table.def_of(expr)?;
    if table.unfixed_ref(expr) || table.defs[id].suppress_fixed.get() {
        return None;
    }
    let fixed = table.defs[id].fixed.clone()?;
    matches!(fixed.data, Data::Func { .. }).then_some(fixed)
}

fn def_flag(expr: &N, cx: &Cx, f: impl FnOnce(&crate::syms::SymbolDef) -> bool) -> bool {
    let Some(table) = cx.syms.as_ref() else {
        return false;
    };
    let Some(id) = table.def_of(expr) else {
        return false;
    };
    f(&table.defs[id])
}

fn retain_top(cx: &Cx, func: &N) -> bool {
    let Some(keep) = cx.opts.top_retain.as_ref() else {
        return false;
    };
    let Data::Func {
        kind: FuncKind::Decl,
        name: Some(name),
        ..
    } = &func.data
    else {
        return false;
    };
    // `has_flag(fn, TOP)`: a defun of the toplevel body.
    let global = cx
        .syms
        .as_ref()
        .and_then(|t| t.def_of(name).map(|id| t.defs[id].global))
        .unwrap_or(false);
    global && sym_str(name).is_some_and(|n| keep.retains(n))
}

fn note_replaced(expr: &N, cx: &Cx) {
    let Some(table) = cx.syms.as_ref() else {
        return;
    };
    let Some(id) = table.def_of(expr) else {
        return;
    };
    let def = &table.defs[id];
    def.replaced.set(def.replaced.get().saturating_add(1));
}

struct Ann {
    pure: bool,
    inline_: bool,
    noinline: bool,
}

/// terser `has_annotation(self, ..)`: the parser's `annotate` set the bits.
fn call_ann(n: &N) -> Ann {
    Ann {
        pure: n.has_annotation(ast::ANN_PURE),
        inline_: n.has_annotation(ast::ANN_INLINE),
        noinline: n.has_annotation(ast::ANN_NOINLINE),
    }
}

/// terser `Compressor` constructor `this.pure_funcs` (index.js 294): `null` gives
/// `return_true` (no callee is pure), a list (or a string, through
/// `String.prototype.includes`) holds the printed callees that are pure. A function
/// option runs only when the harness mapped it to a port stand-in.
#[derive(Clone, Default)]
pub(crate) enum PureFuncs {
    #[default]
    None,
    List(Vec<String>),
    Substring(String),
    /// `function(node) { return !~node.args[0].print_to_string().indexOf(s); }`
    FirstArgPrintLacks(String),
    Callback(std::sync::Arc<dyn Fn(&N) -> bool + Send + Sync>),
}

impl std::fmt::Debug for PureFuncs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::List(names) => f.debug_tuple("List").field(names).finish(),
            Self::Substring(value) => f.debug_tuple("Substring").field(value).finish(),
            Self::FirstArgPrintLacks(value) => {
                f.debug_tuple("FirstArgPrintLacks").field(value).finish()
            }
            Self::Callback(_) => f.write_str("Callback"),
        }
    }
}

impl PureFuncs {
    pub(crate) fn of(v: &serde_json::Value) -> Self {
        use serde_json::Value;
        match v {
            Value::Array(items) => PureFuncs::List(
                items
                    .iter()
                    .map(|i| match i {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            ),
            Value::String(s) if !s.is_empty() => PureFuncs::Substring(s.clone()),
            Value::Object(obj)
                if obj.get("__terser_type").and_then(Value::as_str) == Some("Function") =>
            {
                match obj
                    .get("port")
                    .and_then(Value::as_str)
                    .and_then(|p| p.strip_prefix("first_arg_print_lacks:"))
                {
                    Some(s) => PureFuncs::FirstArgPrintLacks(s.to_string()),
                    None => PureFuncs::None,
                }
            }
            _ => PureFuncs::None,
        }
    }

    /// `!compressor.pure_funcs(node)`.
    fn says_pure(&self, n: &N) -> bool {
        let Data::Call { expr, args, .. } = &n.data else {
            return false;
        };
        match self {
            PureFuncs::None => false,
            PureFuncs::List(names) => {
                let printed = codegen::print_fragment(expr);
                names.iter().any(|name| *name == printed)
            }
            PureFuncs::Substring(list) => list.contains(codegen::print_fragment(expr).as_str()),
            // `node.args[0]` undefined throws in terser; no test reaches it.
            PureFuncs::FirstArgPrintLacks(s) => args
                .first()
                .is_some_and(|a| codegen::print_fragment(a).contains(s.as_str())),
            PureFuncs::Callback(callback) => callback(n),
        }
    }
}

/// The compressor options `is_callee_pure` reads, set once per `compress`.
#[derive(Clone, Debug, Default)]
pub(crate) struct PureOptions {
    pub(crate) side_effects: bool,
    pub(crate) pure_funcs: PureFuncs,
}

thread_local! {
    static PURE_OPTIONS: std::cell::RefCell<PureOptions> = std::cell::RefCell::new(PureOptions::default());
}

pub(crate) fn set_pure_options(opts: PureOptions) -> PureOptionsGuard {
    let previous = PURE_OPTIONS.with(|p| std::mem::replace(&mut *p.borrow_mut(), opts));
    PureOptionsGuard(previous)
}

pub(crate) struct PureOptionsGuard(PureOptions);

impl Drop for PureOptionsGuard {
    fn drop(&mut self) {
        PURE_OPTIONS.with(|p| *p.borrow_mut() = std::mem::take(&mut self.0));
    }
}

/// terser `inference.js` `AST_Call.is_callee_pure` (an `AST_New` too): an annotated
/// call under `side_effects`, or a callee `pure_funcs` names. The `unsafe` natives
/// and `pure_new` are not here.
pub(crate) fn is_callee_pure(n: &N) -> bool {
    if !matches!(n.data, Data::Call { .. }) {
        return false;
    }
    PURE_OPTIONS.with(|p| {
        let p = p.borrow();
        if p.side_effects && n.has_annotation(ast::ANN_PURE) {
            return true;
        }
        p.pure_funcs.says_pure(n)
    })
}

/// Side effects of a call whose callee is pure (`is_callee_pure`).
pub(crate) fn pure_effects(n: &N) -> Option<Vec<N>> {
    let Data::Call { args, .. } = &n.data else {
        return None;
    };
    if !is_callee_pure(n) {
        return None;
    }
    Some(args.iter().filter(|a| !eval::is_pure(a)).cloned().collect())
}

/// terser `node.clone(true)`: new nodes that keep their definitions and scopes
/// (copied declarations are not in `def.orig`).
fn fresh_copy(v: &N, cx: &Cx) -> N {
    match cx.syms.as_ref() {
        Some(table) => table.clone_plain(v),
        None => ast::deep_clone(v),
    }
}

fn inline_into_call(
    n: &N,
    expr: &N,
    func: &N,
    args: &[N],
    cx: &Cx,
    ann: &Ann,
    direct: bool,
) -> Option<N> {
    let Data::Func {
        kind,
        name,
        args: params,
        body,
        async_,
        generator,
    } = &func.data
    else {
        return None;
    };
    let callee_pure = is_callee_pure(n);
    if *async_ || *generator || cx.opts.inline <= 0 || callee_pure {
        return None;
    }
    if let Some(stat) = body.first() {
        if let Data::Return { value } = &stat.data {
            let constant = value.as_ref().map(is_constant_expr).unwrap_or(true);
            if constant {
                let mut exprs: Vec<N> = args.to_vec();
                // terser `returned.clone(true)`: a fresh copy without optimizer
                // flags, so a returned lambda is compressed again.
                exprs.push(
                    value
                        .as_ref()
                        .map(|v| fresh_copy(v, cx))
                        .unwrap_or_else(|| void0(n)),
                );
                crate::trace::set_how("const_return");
                return Some(crate::sequence::make_and_optimize(n, exprs, cx));
            }
            if params.len() == 1
                && is_simple_funarg(&params[0])
                && args.len() < 2
                && args
                    .first()
                    .map(|a| !matches!(a.data, Data::Spread { .. }))
                    .unwrap_or(true)
            {
                if let Some(value) = value {
                    if let Data::Symbol {
                        name: ret,
                        kind: SymKind::Ref,
                        ..
                    } = &value.data
                    {
                        if sym_str(&params[0]) == Some(ret.as_str()) {
                            let replacement = match args.first() {
                                Some(arg) => polish(Rc::clone(arg), cx),
                                None => void0(&Node::new(Data::Empty)),
                            };
                            crate::trace::set_how("identity");
                            if is_prop_access(&replacement) && cx.parent_calls(n) {
                                return Some(seq_node(n, vec![num(n, 0.0), replacement]));
                            }
                            return Some(replacement);
                        }
                    }
                }
            }
        }
    }
    crate::trace::set_how("flatten");
    if let Some(out) = flatten_call(n, func, args, cx, ann, direct) {
        return Some(out);
    }
    // `if (can_inline && has_annotation(self, _INLINE))`: the call takes a copy of
    // the function as its callee.
    if ann.inline_ && !direct {
        let table = cx.syms.as_ref()?;
        let copy = crate::reduce_vars::lambda_copy(table, func);
        crate::trace::set_how("inline_annotation");
        let call = atom(
            n,
            Data::Call {
                expr: copy,
                args: args.to_vec(),
                optional: false,
                is_new: false,
            },
        );
        return Some(polish(call, cx));
    }
    None
}

/// terser `inline.js` `inline_into_call`, the `flatten_fn` branch: arguments
/// and the body's `var`s become assignments to `var`s injected into the
/// enclosing scope after the statement that holds the call.
thread_local! {
    static FLATTENING: Cell<bool> = const { Cell::new(false) };
}

fn flatten_call(n: &N, func: &N, args: &[N], cx: &Cx, ann: &Ann, direct: bool) -> Option<N> {
    // terser's `make_sequence(...).optimize` does not descend, so a flatten
    // never runs inside another one.
    if FLATTENING.with(|f| f.get()) {
        return None;
    }
    FLATTENING.with(|f| f.set(true));
    let out = flatten_call_inner(n, func, args, cx, ann, direct);
    FLATTENING.with(|f| f.set(false));
    out
}

fn flatten_call_inner(n: &N, func: &N, args: &[N], cx: &Cx, ann: &Ann, direct: bool) -> Option<N> {
    let Data::Func {
        kind,
        name,
        args: params,
        body,
        ..
    } = &func.data
    else {
        return None;
    };
    if args.iter().any(|a| matches!(a.data, Data::Spread { .. }))
        || uses_arguments(func, cx)
        || cx.parent_is_class()
    {
        return None;
    }
    if name.is_some() && matches!(kind, FuncKind::Expr) {
        return None;
    }
    if !matches!(kind, FuncKind::Expr | FuncKind::Arrow | FuncKind::Decl) {
        return None;
    }
    let returned = can_flatten_body(body, cx.opts.inline)?;
    // `exp === fn`, an `@__INLINE__` call, or a single-use fixed lambda.
    let single_ref = !direct
        && cx.opts.unused
        && def_flag(_expr_of(n), cx, |d| {
            d.ref_count() == 1 && d.recursive_refs == 0
        })
        && !inside_own_lambda(_expr_of(n), func, cx)
        && cx.syms.as_ref().is_none_or(|table| {
            let site = cx
                .parents
                .iter()
                .rev()
                .find_map(|p| table.scope_of(p))
                .or(Some(0));
            crate::reduce_vars::lambda_is_constant(func, table, site)
        })
        && !free_ref_shadowed(func, cx);
    if !direct && !ann.inline_ && !single_ref {
        return None;
    }
    if ann.pure || ann.noinline || contains_this(func) || cx.in_default_assign() {
        return None;
    }
    // terser `scope_encloses_variables_in_this_scope(nearest_scope, fn)`.
    if free_ref_shadowed(func, cx) {
        return None;
    }
    let inj = can_inject_symbols(func, params, body, cx)?;
    // terser `set_flag(fn, SQUEEZED)` (inline.js 435): the flattened function is not
    // compressed where it stands. Without it, two functions that call each other
    // (`reduce_funcs` off, so neither is inlined as a value) were flattened into each
    // other's remains without end.
    cx.squeezed.borrow_mut().insert(func.id());
    // `flatten_args`
    let mut decls: Vec<N> = Vec::new();
    let mut exprs: Vec<N> = Vec::new();
    let mut declared: HashSet<String> = HashSet::default();
    for i in (params.len()..args.len()).rev() {
        exprs.push(Rc::clone(&args[i]));
    }
    for i in (0..params.len()).rev() {
        let p = &params[i];
        let value = args.get(i).cloned();
        let pname = match &p.data {
            Data::Symbol { name, .. } if !param_unused(p, params, body) => Some(name.clone()),
            _ => None,
        };
        // `scope.conflicting_def(name.name)`: `scope.variables` holds what `append_var`
        // added, so a duplicate parameter after the last one only passes its value.
        match pname {
            Some(pn) if !inj.conflicts(&pn) && !declared.contains(&pn) => {
                let value = value.or_else(|| inj.in_loop.then(|| void0(n)));
                append_var(
                    &mut decls,
                    &mut exprs,
                    &mut declared,
                    &inj,
                    p,
                    &pn,
                    value,
                    n,
                    cx,
                );
            }
            _ => {
                if let Some(v) = value {
                    exprs.push(v);
                }
            }
        }
    }
    decls.reverse();
    exprs.reverse();
    // `flatten_vars`
    let mut pos = exprs.len();
    for stat in body {
        let Data::Defs {
            kind: ast::DefKind::Var,
            defs,
            ..
        } = &stat.data
        else {
            continue;
        };
        for d in defs {
            let Data::VarDef { name: vn, value } = &d.data else {
                continue;
            };
            let Some(vname) = sym_str(vn).map(str::to_string) else {
                continue;
            };
            append_var(
                &mut decls,
                &mut exprs,
                &mut declared,
                &inj,
                vn,
                &vname,
                value.clone(),
                n,
                cx,
            );
            if inj.in_loop && params.iter().all(|a| sym_str(a) != Some(vname.as_str())) {
                let sym = ref_sym(vn, &vname);
                same_def(vn, &sym, cx);
                exprs.insert(
                    pos,
                    atom(
                        d,
                        Data::Assign {
                            op: "=".into(),
                            left: sym,
                            right: void0(vn),
                            logical: false,
                        },
                    ),
                );
                pos += 1;
            }
        }
    }
    exprs.push(returned);
    for name in &declared {
        let reads = count_reads(body, name);
        let writes = exprs.iter().filter(|e| matches!(&e.data, Data::Assign { left, .. } if sym_str(left) == Some(name.as_str()))).count();
        cx.injected_refs
            .borrow_mut()
            .insert((inj.key, name.clone()), reads + writes);
    }
    if !declared.is_empty() {
        cx.injected
            .borrow_mut()
            .entry(inj.key)
            .or_default()
            .extend(declared.iter().cloned());
        if let crate::ScopeKey::Index(index) = inj.key {
            if let Some(table) = cx.syms.as_ref() {
                table
                    .injected_vars
                    .borrow_mut()
                    .entry(index)
                    .or_default()
                    .extend(declared.iter().cloned());
            }
        }
    }
    if !decls.is_empty() {
        let var = atom(
            func,
            Data::Defs {
                kind: ast::DefKind::Var,
                defs: decls,
                await_: false,
            },
        );
        cx.pending_vars.borrow_mut().push((inj.stmt, var));
    }
    // `expressions.map(exp => exp.clone(true))` (inline.js 673): copies without
    // optimizer flags, so a later descend optimizes them again.
    let exprs = exprs.iter().map(|e| fresh_copy(e, cx)).collect();
    let out = crate::sequence::make_and_optimize(n, exprs, cx);
    // terser `make_sequence(self, ...).optimize(compressor)`: a lone lambda
    // (the returned `stat.value.clone(true)`) gets its `tighten_body` now.
    if matches!(out.data, Data::Func { .. }) {
        cx.pre_tighten.borrow_mut().insert(out.id());
    }
    Some(out)
}

/// terser `inline.js` `is_recursive_ref`: the reference sits inside the
/// lambda it names.
fn inside_own_lambda(expr: &N, func: &N, cx: &Cx) -> bool {
    let name = sym_str(expr);
    cx.parents.iter().any(|p| {
        Rc::ptr_eq(p, func)
            || matches!(&p.data, Data::Func { name: Some(fname), .. } if sym_str(fname) == name)
            || matches!(&p.data, Data::VarDef { name: vn, value: Some(v) } if sym_str(vn) == name && matches!(v.data, Data::Func { .. }))
    })
}

/// terser `inference.js` `all_refs_local` with a scope: every name `func`
/// reads from outside must resolve to the same binding at the call site.
fn free_ref_shadowed(func: &N, cx: &Cx) -> bool {
    let Some(table) = cx.syms.as_ref() else {
        return false;
    };
    let site = cx.parents.iter().rev().find_map(|p| table.scope_of(p));
    let Some(site) = site else { return false };
    let mut free: Vec<N> = Vec::new();
    fn rec(n: &N, bound: &mut Vec<HashSet<String>>, out: &mut Vec<N>) {
        match &n.data {
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                ..
            } => {
                if !bound.iter().any(|b| b.contains(name)) {
                    out.push(Rc::clone(n));
                }
            }
            Data::Func {
                name, args, body, ..
            } => {
                let mut own = HashSet::default();
                if let Some(nm) = name {
                    binding_names(nm, &mut own);
                }
                for a in args {
                    binding_names(a, &mut own);
                }
                hoisted_names(body, &mut own);
                bound.push(own);
                for a in args {
                    rec(a, bound, out);
                }
                for st in body {
                    rec(st, bound, out);
                }
                bound.pop();
            }
            other => {
                kids_any(
                    other,
                    |c| {
                        rec(c, bound, out);
                        false
                    },
                    true,
                );
            }
        }
    }
    rec(func, &mut Vec::new(), &mut free);
    // terser `pulled_scope.enclosed`: only definitions outside `func` count. A
    // name declared in a nested block of `func` (a `for (let i ...)`) is not
    // free even when the name stack above misses it.
    let func_scope = table.scope_of(func);
    let inside_func = |mut sc: usize| -> bool {
        let Some(fs) = func_scope else { return false };
        loop {
            if sc == fs {
                return true;
            }
            match table.scope_parent.get(sc).copied().flatten() {
                Some(p) => sc = p,
                None => return false,
            }
        }
    };
    for r in free {
        let Data::Symbol { name, .. } = &r.data else {
            continue;
        };
        let target = table.def_of(&r).map(|id| table.defs[id].scope);
        if target.is_some_and(|t| inside_func(t)) {
            continue;
        }
        let mut cur = Some(site);
        while let Some(sc) = cur {
            if Some(sc) == target {
                break;
            }
            if let Some(ids) = table.scope_defs.get(&sc) {
                if ids
                    .iter()
                    .any(|id| table.defs[*id].name == *name && !table.defs[*id].undeclared)
                {
                    return true;
                }
            }
            cur = table.scope_parent.get(sc).copied().flatten();
        }
    }
    false
}

fn _expr_of(n: &N) -> &N {
    match &n.data {
        Data::Call { expr, .. } => expr,
        _ => n,
    }
}

/// Reads of `name` in `body` that resolve to the function's own binding.
fn count_reads(body: &[N], name: &str) -> usize {
    fn rec(n: &N, name: &str) -> usize {
        match &n.data {
            Data::Symbol {
                name: got,
                kind: SymKind::Ref,
                ..
            } if got == name => 1,
            Data::Func {
                name: fname,
                args,
                body,
                ..
            } => {
                if fname.as_ref().and_then(sym_str) == Some(name)
                    || args.iter().any(|a| binds(a, name))
                {
                    return 0;
                }
                body.iter().map(|s| rec(s, name)).sum()
            }
            _ => {
                let mut c = 0;
                ast::transform_children(n, &mut |k| c += rec(k, name));
                c
            }
        }
    }
    body.iter().map(|s| rec(s, name)).sum()
}

fn ref_sym(span: &N, name: &str) -> N {
    atom(
        span,
        Data::Symbol {
            name: name.to_string(),
            kind: SymKind::Ref,
            quote: None,
        },
    )
}

/// terser `make_node(AST_SymbolRef, name, name)`: the new symbol keeps the
/// parameter's (or var's) definition.
fn same_def(from: &N, to: &N, cx: &Cx) {
    if let Some(table) = cx.syms.as_ref() {
        table.copy_binding(from, to);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_var(
    decls: &mut Vec<N>,
    exprs: &mut Vec<N>,
    declared: &mut HashSet<String>,
    inj: &Inject,
    span: &N,
    name: &str,
    value: Option<N>,
    call: &N,
    cx: &Cx,
) {
    // terser `already_appended`: the scope already has the name (a parameter
    // and a `var` with the same name).
    if !declared.contains(name) && !inj.scope_vars.contains(name) {
        declared.insert(name.to_string());
        let sym = atom(
            span,
            Data::Symbol {
                name: name.to_string(),
                kind: SymKind::Var,
                quote: None,
            },
        );
        same_def(span, &sym, cx);
        decls.push(atom(
            span,
            Data::VarDef {
                name: sym,
                value: None,
            },
        ));
    }
    if let Some(v) = value {
        let left = ref_sym(span, name);
        same_def(span, &left, cx);
        exprs.push(atom(
            call,
            Data::Assign {
                op: "=".into(),
                left,
                right: v,
                logical: false,
            },
        ));
    }
}

/// A parameter terser's `drop_unused` would flag `UNUSED`: never read in the body or in
/// a parameter's default value or pattern.
/// terser `has_flag(sym, UNUSED)`: `drop_unused` flags a parameter symbol it
/// found no use of, never a destructuring pattern.
fn param_unused(p: &N, params: &[N], body: &[N]) -> bool {
    match &p.data {
        Data::Symbol { name, .. } => {
            crate::drop_unused::param_flagged(p)
                || (!refs_name(body, name)
                    && !refs_name(params, name)
                    && !crate::drop_unused::param_seen_used(p))
        }
        _ => false,
    }
}

/// terser `can_flatten_body` and `return_value`.
fn can_flatten_body(body: &[N], inline: i32) -> Option<N> {
    let ret = |stat: Option<&N>, span: &N| -> Option<N> {
        match stat {
            None => Some(void0(span)),
            Some(s) => match &s.data {
                Data::Return { value: Some(v) } => Some(Rc::clone(v)),
                Data::Return { value: None } => Some(void0(s)),
                Data::Simple { body } => Some(unary(s, "void", Rc::clone(body))),
                _ => None,
            },
        }
    };
    let span = body.first()?;
    if inline < 3 {
        return if body.len() == 1 {
            ret(body.first(), span)
        } else {
            None
        };
    }
    let mut stat: Option<&N> = None;
    for line in body {
        match &line.data {
            Data::Defs {
                kind: ast::DefKind::Var,
                defs,
                ..
            } => {
                if stat.is_some()
                    && !defs
                        .iter()
                        .all(|d| matches!(d.data, Data::VarDef { value: None, .. }))
                {
                    return None;
                }
            }
            _ if stat.is_some() => return None,
            Data::Empty => {}
            _ => stat = Some(line),
        }
    }
    ret(stat, span)
}

struct Inject<'a> {
    /// Id of the statement in the scope body that holds the call.
    stmt: ast::NodeId,
    in_loop: bool,
    /// Names bound or referenced in the target scope and its parents
    /// (terser `conflicting_def`).
    taken: Taken<'a>,
    /// Names the target scope already declares (`scope.variables`).
    scope_vars: ScopeVars,
    key: crate::ScopeKey,
}

/// The union `conflicting_def` asks, as the sets it is made of: copying every enclosing
/// scope's names (the toplevel's included) into one set for each call was most of the
/// cost of `inline_into_call`.
struct Taken<'a> {
    /// `Cx.locals`.
    frames: &'a [HashSet<String>],
    /// Each scope's names on the chain (`Cx.scope_all_names`), or the scope's free
    /// references without a symbol table.
    shared: Vec<Rc<HashSet<String>>>,
    /// The names flattens added to the chain's scopes, as they were when this was made.
    injected: HashSet<String>,
    scope_vars: ScopeVars,
}

impl Taken<'_> {
    fn contains(&self, name: &str) -> bool {
        self.frames.iter().any(|f| f.contains(name))
            || self.shared.iter().any(|s| s.contains(name))
            || self.injected.contains(name)
            || self.scope_vars.contains(name)
    }
}

/// The target scope's parameters and hoisted names (shared, by scope node), and the names
/// flattens added to it.
#[derive(Clone)]
struct ScopeVars {
    own: Rc<HashSet<String>>,
    injected: HashSet<String>,
}

impl ScopeVars {
    fn contains(&self, name: &str) -> bool {
        self.own.contains(name) || self.injected.contains(name)
    }
}

impl Inject<'_> {
    fn conflicts(&self, name: &str) -> bool {
        self.taken.contains(name)
    }
}

/// terser `can_inject_symbols`.
fn can_inject_symbols<'a>(func: &N, params: &[N], body: &[N], cx: &'a Cx) -> Option<Inject<'a>> {
    let mut block_scoped: HashSet<String> = HashSet::default();
    let mut in_loop = false;
    let stack = &cx.parents;
    if stack.len() < 2 {
        return None;
    }
    let mut i = stack.len() - 1;
    let scope_idx = loop {
        if i == 0 {
            return None;
        }
        i -= 1;
        let node = &stack[i];
        // `scope.block_scope.variables`: every `let` / `const` of the block
        // scope as the pass started, all cases of a `switch` included.
        if !matches!(
            node.data,
            Data::Toplevel { .. }
                | Data::Func { .. }
                | Data::StaticBlock { .. }
                | Data::Class { .. }
        ) {
            if let Some(table) = &cx.syms {
                if let Some(defs) = table
                    .scope_of(node)
                    .and_then(|id| table.scope_defs.get(&id))
                {
                    block_scoped.extend(defs.iter().map(|&d| table.defs[d].name.clone()));
                }
            }
        }
        match &node.data {
            // The lambda a reference's `fixed.optimize()` is tightening is not on terser's
            // stack; the reference below it is.
            Data::Func { .. } if cx.foreign_lambda == Some(node.id()) => {}
            Data::Toplevel { .. } | Data::Func { .. } | Data::StaticBlock { .. } => break i,
            Data::Class { .. } => return None,
            // `scope instanceof AST_SymbolRef && scope.fixed_value() instanceof AST_Scope`.
            Data::Symbol {
                kind: ast::SymKind::Ref,
                ..
            } if cx
                .syms
                .as_ref()
                .filter(|t| !t.unfixed_ref(node))
                .and_then(|t| t.def_of(node).and_then(|d| t.defs[d].fixed.clone()))
                .is_some_and(|f| matches!(f.data, Data::Func { .. } | Data::Class { .. })) =>
            {
                return None;
            }
            Data::Block { body } | Data::Default { body } | Data::Case { body, .. } => {
                lexical_names(body, &mut block_scoped)
            }
            Data::Catch { arg, .. } => {
                if let Some(a) = arg {
                    binding_names(a, &mut block_scoped);
                }
            }
            Data::For { init, .. } => {
                in_loop = true;
                if let Some(init) = init {
                    lexical_names(std::slice::from_ref(init), &mut block_scoped);
                }
            }
            Data::ForIn { init, .. } | Data::ForOf { init, .. } => {
                in_loop = true;
                lexical_names(std::slice::from_ref(init), &mut block_scoped);
            }
            Data::While { .. } | Data::Do { .. } => in_loop = true,
            _ => {}
        }
    };
    let scope = &stack[scope_idx];
    let stmt = stack.get(scope_idx + 1)?.id();
    let is_top = matches!(scope.data, Data::Toplevel { .. });
    let safe_to_inject = !is_top || cx.opts.toplevel_vars;
    let inline = cx.opts.inline;
    // `conflicting_def`: names declared in this scope or any parent, and names
    // this scope's code reads from outside it.
    let mut shared: Vec<Rc<HashSet<String>>> = Vec::new();
    let mut taken_injected: HashSet<String> = HashSet::default();
    match &cx.syms {
        // terser `conflicting_def` walks `parent_scope` from the defun scope:
        // each scope's `variables` (as `figure_out_scope` left them at the start
        // of the pass) and `enclosed`. A scope's `enclosed` only adds definitions
        // of that scope or an outer one, so beyond the chain's own variables it
        // adds only the globals, which the binder keeps on the toplevel scope. A
        // `let` / `const` in a nested block is in neither.
        Some(table) => {
            // The chain is the tree's current ancestry (`add_child_scope`
            // reparents an inlined lambda), ending at the toplevel.
            let ids = stack[..=scope_idx].iter().filter_map(|n| table.scope_of(n));
            for id in ids.chain(std::iter::once(0)) {
                if let Some(names) = cx.scope_all_names(table, id) {
                    shared.push(names);
                }
                // `append_var` adds a flattened call's names to that scope's
                // `variables`.
                if let Some(names) = cx.injected.borrow().get(&crate::ScopeKey::Index(id)) {
                    taken_injected.extend(names.iter().cloned());
                }
            }
        }
        None => {
            let free = cx.cached_names(scope, 1, |sc| {
                let mut set = HashSet::default();
                free_refs(sc, &mut set);
                set
            });
            shared.push(free);
        }
    }
    let own = cx.cached_names(scope, 4, |scope| {
        let mut scope_vars: HashSet<String> = HashSet::default();
        match &scope.data {
            Data::Func { args, body, .. } => {
                for a in args {
                    binding_names(a, &mut scope_vars);
                }
                hoisted_names(body, &mut scope_vars);
            }
            Data::Toplevel { body } | Data::StaticBlock { body } => {
                hoisted_names(body, &mut scope_vars)
            }
            _ => {}
        }
        scope_vars
    });
    let mut scope_vars = ScopeVars {
        own,
        injected: HashSet::default(),
    };
    // Names earlier flattens added to this scope (`scope.variables`).
    let key = match cx.syms.as_ref().and_then(|t| t.scope_of(scope)) {
        Some(index) => crate::ScopeKey::Index(index),
        None => crate::ScopeKey::Node(scope.id()),
    };
    if let Some(names) = cx.injected.borrow().get(&key) {
        taken_injected.extend(names.iter().cloned());
        scope_vars.injected.extend(names.iter().cloned());
    }
    let taken = Taken {
        frames: &cx.locals,
        shared,
        injected: taken_injected,
        scope_vars: scope_vars.clone(),
    };
    let atom_name = |n: &str| matches!(n, "Infinity" | "NaN" | "undefined");
    let mut injected: Vec<String> = Vec::new();
    // `can_inject_vars`
    for stat in body {
        let Data::Defs {
            kind: ast::DefKind::Var,
            defs,
            ..
        } = &stat.data
        else {
            continue;
        };
        if !(inline >= 3 && safe_to_inject) {
            return None;
        }
        for d in defs.iter().rev() {
            let Data::VarDef { name, .. } = &d.data else {
                return None;
            };
            let Some(vn) = sym_str(name) else { return None };
            if block_scoped.contains(vn) || atom_name(vn) || taken.contains(vn) {
                return None;
            }
            injected.push(vn.to_string());
        }
    }
    // `can_inject_args`
    for p in params {
        match &p.data {
            Data::DefaultAssign { left, .. } => {
                if param_unused(left, params, body) {
                    continue;
                }
                return None;
            }
            Data::Destructuring { .. } => return None,
            Data::Spread { expr } => {
                if param_unused(expr, params, body) {
                    continue;
                }
                return None;
            }
            _ => {}
        }
        if param_unused(p, params, body) {
            continue;
        }
        let Some(pn) = sym_str(p) else { return None };
        if !(inline >= 2 && safe_to_inject)
            || block_scoped.contains(pn)
            || atom_name(pn)
            || taken.contains(pn)
        {
            return None;
        }
        injected.push(pn.to_string());
    }
    // `is_reachable(fn, in_loop)`: a closure inside `fn` that captures an
    // injected name would share it across iterations.
    if in_loop && !injected.is_empty() {
        let captured = body.iter().any(|s| closure_reads(s, &injected));
        if captured {
            return None;
        }
    }
    let _ = func;
    Some(Inject {
        stmt,
        in_loop,
        taken,
        scope_vars,
        key,
    })
}

fn closure_reads(n: &N, names: &[String]) -> bool {
    match &n.data {
        Data::Func { body, args, .. } => names
            .iter()
            .any(|nm| refs_name(body, nm) || args.iter().any(|a| node_refs(a, nm))),
        Data::Class { .. } => names.iter().any(|nm| node_refs(n, nm)),
        other => kids_any(other, |c| closure_reads(c, names), true),
    }
}

fn binding_names(n: &N, out: &mut HashSet<String>) {
    match &n.data {
        Data::Symbol { name, .. } => {
            out.insert(name.clone());
        }
        Data::Destructuring { names, .. } => names.iter().for_each(|x| binding_names(x, out)),
        Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => binding_names(left, out),
        Data::Prop { value, .. } => binding_names(value, out),
        Data::VarDef { name, .. } => binding_names(name, out),
        _ => {}
    }
}

fn lexical_names(body: &[N], out: &mut HashSet<String>) {
    for s in body {
        match &s.data {
            Data::Defs {
                kind: ast::DefKind::Let | ast::DefKind::Const | ast::DefKind::Using,
                defs,
                ..
            } => {
                defs.iter().for_each(|d| binding_names(d, out));
            }
            Data::Class {
                stmt: true,
                name: Some(nm),
                ..
            } => binding_names(nm, out),
            Data::Func {
                kind: FuncKind::Decl,
                name: Some(nm),
                ..
            } => binding_names(nm, out),
            _ => {}
        }
    }
}

fn hoisted_names(body: &[N], out: &mut HashSet<String>) {
    fn rec(n: &N, out: &mut HashSet<String>) {
        match &n.data {
            Data::Defs {
                kind: ast::DefKind::Var,
                defs,
                ..
            } => defs.iter().for_each(|d| binding_names(d, out)),
            Data::Func {
                kind: FuncKind::Decl,
                name: Some(nm),
                ..
            } => binding_names(nm, out),
            Data::Func { .. } | Data::Class { .. } => {}
            other => kids_any(
                other,
                |c| {
                    rec(c, out);
                    false
                },
                true,
            )
            .then_some(())
            .unwrap_or(()),
        }
    }
    for s in body {
        rec(s, out);
    }
    lexical_names(body, out);
}

/// Names read in `scope` that are not bound by a function or block scope
/// nested in it (terser `enclosed`). Only used without a symbol table.
fn free_refs(scope: &N, out: &mut HashSet<String>) {
    fn rec(n: &N, bound: &mut Vec<HashSet<String>>, out: &mut HashSet<String>) {
        match &n.data {
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                ..
            } => {
                if !bound.iter().any(|b| b.contains(name)) {
                    out.insert(name.clone());
                }
            }
            Data::Func {
                name, args, body, ..
            } => {
                let mut own = HashSet::default();
                if let Some(nm) = name {
                    binding_names(nm, &mut own);
                }
                for a in args {
                    binding_names(a, &mut own);
                }
                hoisted_names(body, &mut own);
                bound.push(own);
                for a in args {
                    rec(a, bound, out);
                }
                for s in body {
                    rec(s, bound, out);
                }
                bound.pop();
            }
            // Block scopes: their `let` / `const` / class names (and a catch
            // parameter) are not in the enclosing scope's `enclosed`.
            Data::Block { .. }
            | Data::StaticBlock { .. }
            | Data::Switch { .. }
            | Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::Catch { .. } => {
                let mut own = HashSet::default();
                match &n.data {
                    Data::Block { body } | Data::StaticBlock { body } => {
                        lexical_names(body, &mut own)
                    }
                    Data::Switch { body, .. } => {
                        for arm in body {
                            if let Data::Case { body, .. } | Data::Default { body } = &arm.data {
                                lexical_names(body, &mut own);
                            }
                        }
                    }
                    Data::For {
                        init: Some(init), ..
                    }
                    | Data::ForIn { init, .. }
                    | Data::ForOf { init, .. } => {
                        lexical_names(std::slice::from_ref(init), &mut own)
                    }
                    Data::Catch { arg: Some(arg), .. } => binding_names(arg, &mut own),
                    _ => {}
                }
                bound.push(own);
                kids_any(
                    &n.data,
                    |c| {
                        rec(c, bound, out);
                        false
                    },
                    true,
                );
                bound.pop();
            }
            other => {
                kids_any(
                    other,
                    |c| {
                        rec(c, bound, out);
                        false
                    },
                    true,
                );
            }
        }
    }
    let mut bound = Vec::new();
    match &scope.data {
        Data::Func { body, .. } | Data::Toplevel { body } | Data::StaticBlock { body } => {
            for s in body {
                rec(s, &mut bound, out);
            }
        }
        _ => {}
    }
}

fn drop_empty_call(n: &N, func: &N, args: &[N], cx: &Cx) -> Option<N> {
    if !cx.opts.side_effects {
        return None;
    }
    let Data::Func {
        body,
        async_,
        generator,
        ..
    } = &func.data
    else {
        return None;
    };
    if *async_ || *generator || !body.iter().all(is_empty_stmt) {
        return None;
    }
    let mut exprs: Vec<N> = args.to_vec();
    exprs.push(void0(n));
    Some(crate::sequence::make_and_optimize(n, exprs, cx))
}

fn is_empty_stmt(n: &N) -> bool {
    match &n.data {
        Data::Empty => true,
        Data::Block { body } => body.iter().all(is_empty_stmt),
        _ => false,
    }
}

/// terser `index.js` `def_optimize(AST_New)`.
fn optimize_new(n: &N, cx: &Cx) -> Option<N> {
    if !cx.opts.unsafe_opt {
        return None;
    }
    let Data::Call {
        expr,
        args,
        is_new: true,
        optional,
    } = &n.data
    else {
        return None;
    };
    if *optional
        || !undeclared(
            expr,
            cx,
            &["Object", "RegExp", "Function", "Error", "Array"],
        )
    {
        return None;
    }
    // new: `make_node(AST_Call, self, self)`, a copy of the `new` (index.js 2046).
    let call = atom(
        n,
        Data::Call {
            expr: Rc::clone(expr),
            args: args.clone(),
            optional: false,
            is_new: false,
        },
    );
    Some(polish(call, cx))
}

/// `unsafe` constructor folds in `def_optimize(AST_Call)`. `console.assert` is omitted.
fn unsafe_call(n: &N, expr: &N, args: &[N], cx: &Cx) -> Option<N> {
    if let Data::Dot {
        expr: recv,
        prop,
        optional,
        ..
    } = &expr.data
    {
        if !*optional
            && prop == "from"
            && args.len() == 1
            && sym_str(recv) == Some("Array")
            && !cx.declared_ref(recv, "Array")
        {
            if let Data::Array { elements } = &args[0].data {
                return Some(polish(
                    atom(
                        n,
                        Data::Array {
                            elements: elements.clone(),
                        },
                    ),
                    cx,
                ));
            }
        }
        return unsafe_method_call(n, expr, recv, prop, args, cx);
    }
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &expr.data
    else {
        return None;
    };
    if !undeclared(expr, cx, &[name.as_str()]) {
        return None;
    }
    // Each rewrite is optimized where terser calls `.optimize(compressor)` on it.
    match name.as_str() {
        "Array" if args.len() != 1 => Some(polish(
            atom(
                n,
                Data::Array {
                    elements: args.to_vec(),
                },
            ),
            cx,
        )),
        "Array" => match &args[0].data {
            Data::Number { value, .. } if *value <= 11.0 => {
                let count = if *value > 0.0 {
                    value.ceil() as usize
                } else {
                    0
                };
                let elements = (0..count).map(|_| atom(n, Data::Hole)).collect();
                Some(atom(n, Data::Array { elements }))
            }
            _ => None,
        },
        "Object" if args.is_empty() => Some(atom(n, Data::Object { props: Vec::new() })),
        "String" if args.is_empty() => Some(string(n, String::new())),
        "String" if args.len() == 1 => Some(polish(
            binary(n, "+", Rc::clone(&args[0]), string(n, String::new())),
            cx,
        )),
        "Number" if args.is_empty() => Some(num(n, 0.0)),
        "Number" if args.len() == 1 && cx.opts.unsafe_math => {
            Some(polish(unary(n, "+", Rc::clone(&args[0])), cx))
        }
        "Boolean" if args.is_empty() => Some(atom(n, Data::False)),
        "Boolean" if args.len() == 1 => Some(polish(
            unary(n, "!", unary(n, "!", Rc::clone(&args[0]))),
            cx,
        )),
        _ => None,
    }
}

/// The `exp instanceof AST_Dot` switch of `def_optimize(AST_Call)` under `unsafe`.
fn unsafe_method_call(n: &N, expr: &N, recv: &N, prop: &str, args: &[N], cx: &Cx) -> Option<N> {
    match prop {
        // `f.apply(x, [a, b])` is `f.call(x, a, b)`.
        "apply" => {
            let [this_arg, list] = args else {
                return None;
            };
            let Data::Array { elements } = &list.data else {
                return None;
            };
            let mut call_args = vec![Rc::clone(this_arg)];
            call_args.extend(elements.iter().cloned());
            let callee = atom(
                expr,
                Data::Dot {
                    expr: Rc::clone(recv),
                    prop: "call".into(),
                    optional: false,
                    quote: None,
                    private: false,
                },
            );
            Some(polish(
                atom(
                    n,
                    Data::Call {
                        expr: callee,
                        args: call_args,
                        optional: false,
                        is_new: false,
                    },
                ),
                cx,
            ))
        }
        // `fn.call(x, a)` is `(x, fn(a))` when `fn` does not use `this`.
        "call" => {
            let func = if matches!(
                recv.data,
                Data::Symbol {
                    kind: SymKind::Ref,
                    ..
                }
            ) {
                if !cx.opts.reduce_vars {
                    return None;
                }
                fixed_lambda(recv, cx)?
            } else {
                Rc::clone(recv)
            };
            if !matches!(func.data, Data::Func { .. }) || eval::contains_this(&func) {
                return None;
            }
            let call = atom(
                n,
                Data::Call {
                    expr: Rc::clone(recv),
                    args: args.iter().skip(1).cloned().collect(),
                    optional: false,
                    is_new: false,
                },
            );
            match args.first() {
                // `make_sequence(..).optimize(compressor)` does not optimize the call.
                Some(first) => Some(crate::sequence::make_and_optimize(
                    n,
                    vec![Rc::clone(first), call],
                    cx,
                )),
                None => Some(polish(call, cx)),
            }
        }
        _ => None,
    }
}

/// terser `inference.js` `is_undeclared_ref`: `definition().undeclared`.
/// Without a symbol table (or for a node it does not know) the name stack
/// decides; it holds the names hoisted onto the root locals frame.
fn undeclared(expr: &N, cx: &Cx, names: &[&str]) -> bool {
    let Data::Symbol {
        name,
        kind: SymKind::Ref,
        ..
    } = &expr.data
    else {
        return false;
    };
    names.contains(&name.as_str()) && !cx.declared_ref(expr, name)
}

pub(crate) fn contains_optional(n: &N) -> bool {
    match &n.data {
        Data::Dot { optional, expr, .. }
        | Data::Sub { optional, expr, .. }
        | Data::Call { optional, expr, .. } => *optional || contains_optional(expr),
        Data::Chain { .. } => true,
        _ => false,
    }
}

/// terser `index.js` `inline_array_like_spread`.
fn inline_array_like_spread(args: &[N]) -> (Vec<N>, bool) {
    let mut out = Vec::new();
    let mut changed = false;
    for arg in args {
        if let Data::Spread { expr } = &arg.data {
            if let Data::Array { elements } = &expr.data {
                if elements.iter().all(|el| !matches!(el.data, Data::Hole)) {
                    out.extend(elements.iter().cloned());
                    changed = true;
                    continue;
                }
            }
        }
        out.push(Rc::clone(arg));
    }
    (out, changed)
}

fn trim_unused(func: &N, args: &[N], direct: bool, cx: &Cx) -> (Option<N>, Vec<N>, bool) {
    // `def_optimize(AST_Call)` returns before trimming when the function is pinned.
    if fn_pinned(func, cx) || args.iter().any(|a| matches!(a.data, Data::Spread { .. })) {
        return (Some(Rc::clone(func)), args.to_vec(), false);
    }
    let Data::Func {
        args: params, body, ..
    } = &func.data
    else {
        return (Some(Rc::clone(func)), args.to_vec(), false);
    };
    // The IIFE's unused parameters are popped later, by `drop_unused` (du 262-285).
    // terser reads the parameters' `UNUSED` flags, which `drop_unused` sets
    // after the function's own body is optimized: a call from inside the
    // callee sees none.
    let flagged = cx.is_squeezed(func) || cx.is_optimized(func);
    let processed = direct || flagged;
    let inside_callee = !processed || cx.parents.iter().any(|p| {
        Rc::ptr_eq(p, func)
            || matches!((&p.data, &func.data), (Data::Func { name: Some(a), .. }, Data::Func { name: Some(b), .. }) if sym_str(a).is_some() && sym_str(a) == sym_str(b) && params_same(p, func))
    });
    // `drop_unused` flags a parameter `UNUSED` on its symbol: a plain one, or
    // the expression of a rest parameter. A default or a pattern (the flag is
    // on its `left`, not on `argnames[i]`) is never trimmed. A read in another
    // parameter's default keeps a parameter in use.
    // The flag outlives the pass (`CLEAR_BETWEEN_PASSES` has no `UNUSED`): a parameter an
    // earlier pass flagged is trimmed from a call that sits inside its own function.
    let unused_sym = |p: &N| {
        is_simple_funarg(p)
            && (crate::drop_unused::param_flagged(p)
                || (!inside_callee
                    && !crate::drop_unused::param_seen_used(p)
                    && sym_str(p).is_some_and(|name| {
                        !func_fact(func, Rc::as_ptr(p) as usize, || {
                            refs_name(body, name) || refs_name(params, name)
                        })
                    })))
    };
    let mut kept = Vec::new();
    let mut last = 0usize;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some(Data::Spread { expr: rest }) = params.get(i).map(|p| &p.data) {
            if unused_sym(rest) {
                for a in &args[i..] {
                    if let Some(node) = crate::unary::drop_side_effect_free(a, cx, false) {
                        kept.push(node);
                    }
                }
            } else {
                kept.extend(args[i..].iter().cloned());
            }
            last = kept.len();
            break;
        }
        i += 1;
        let extra = i > params.len();
        let unused = extra || unused_sym(&params[i - 1]);
        if unused {
            // terser `self.args[i].drop_side_effect_free(compressor)`.
            match crate::unary::drop_side_effect_free(arg, cx, false) {
                Some(node) => kept.push(node),
                None if !extra => {
                    kept.push(num(arg, 0.0));
                    continue;
                }
                None => {}
            }
        } else {
            kept.push(Rc::clone(arg));
        }
        last = kept.len();
    }
    kept.truncate(last);
    let args_changed =
        kept.len() != args.len() || kept.iter().zip(args.iter()).any(|(a, b)| !Rc::ptr_eq(a, b));
    (Some(Rc::clone(func)), kept, args_changed)
}

fn params_same(a: &N, b: &N) -> bool {
    match (&a.data, &b.data) {
        (Data::Func { args: x, .. }, Data::Func { args: y, .. }) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| sym_str(p) == sym_str(q))
        }
        _ => false,
    }
}

fn is_simple_funarg(n: &N) -> bool {
    matches!(
        n.data,
        Data::Symbol {
            kind: SymKind::Funarg,
            ..
        }
    )
}

thread_local! {
    /// Answers that depend on a function node alone (`fn_pinned`, `uses_arguments`,
    /// `contains_this`, a parameter's reads), by (function, question). Every call of a
    /// function asked them again, each with a walk of the callee's body. The node is held
    /// weakly: a live node's address is its own.
    static FUNC_FACTS: std::cell::RefCell<ast::fx::FxHashMap<(usize, usize), (std::rc::Weak<ast::Node>, bool)>> = Default::default();
}

/// Drop the per-function answers (`compress` calls it when a pass ends).
pub(crate) fn clear_func_facts() {
    FUNC_FACTS.with(|m| m.borrow_mut().clear());
}

fn func_fact(func: &N, question: usize, f: impl FnOnce() -> bool) -> bool {
    let key = (Rc::as_ptr(func) as usize, question);
    if let Some(hit) = FUNC_FACTS.with(|m| {
        m.borrow()
            .get(&key)
            .filter(|(w, _)| w.strong_count() > 0)
            .map(|(_, v)| *v)
    }) {
        return hit;
    }
    let v = f();
    FUNC_FACTS.with(|m| m.borrow_mut().insert(key, (Rc::downgrade(func), v)));
    v
}

/// `fn.pinned()`: the scope analysis's `uses_eval || uses_with`, which every enclosing scope
/// of a direct `eval` or a `with` has.
fn fn_pinned(func: &N, cx: &Cx) -> bool {
    if let Some(p) = cx.lambda_pinned(func) {
        return p;
    }
    let Data::Func { body, .. } = &func.data else {
        return false;
    };
    func_fact(func, 0, || body.iter().any(pinned_node))
}

fn pinned_node(n: &N) -> bool {
    match &n.data {
        Data::With { .. } => true,
        Data::Func { .. } => false,
        Data::Call { expr, .. } if sym_str(expr) == Some("eval") => true,
        other => kids_any(other, pinned_node, true),
    }
}

/// `fn.uses_arguments`, as the scope analysis found it when the pass began: dead code
/// that read `arguments` and is gone by now still counts.
fn uses_arguments(func: &N, cx: &Cx) -> bool {
    let Data::Func { kind, body, .. } = &func.data else {
        return false;
    };
    if matches!(kind, FuncKind::Arrow) {
        return false;
    }
    if let Some(u) = cx.lambda_uses_arguments(func) {
        return u;
    }
    func_fact(func, 1, || body.iter().any(mentions_arguments))
}

fn mentions_arguments(n: &N) -> bool {
    match &n.data {
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } if name == "arguments" => true,
        Data::Func { .. } => false,
        other => kids_any(other, mentions_arguments, true),
    }
}

fn refs_name(body: &[N], name: &str) -> bool {
    body.iter().any(|s| node_refs(s, name))
}

fn node_refs(n: &N, name: &str) -> bool {
    match &n.data {
        Data::Symbol {
            name: got,
            kind: SymKind::Ref,
            ..
        } if got == name => true,
        Data::Func {
            name: fname,
            args,
            body,
            ..
        } => {
            let shadows = fname.as_ref().and_then(sym_str) == Some(name)
                || args.iter().any(|a| binds(a, name));
            if shadows {
                return false;
            }
            refs_name(body, name) || args.iter().any(|a| node_refs(a, name))
        }
        other => kids_any(other, |c| node_refs(c, name), true),
    }
}

fn binds(n: &N, name: &str) -> bool {
    match &n.data {
        Data::Symbol { name: got, .. } => got == name,
        Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => binds(left, name),
        Data::Destructuring { names, .. } => names.iter().any(|n| binds(n, name)),
        _ => false,
    }
}

fn is_prop_access(n: &N) -> bool {
    matches!(n.data, Data::Dot { .. } | Data::Sub { .. })
}

fn contains_this(func: &N) -> bool {
    let Data::Func { args, body, .. } = &func.data else {
        return false;
    };
    // `walk(this, ..)` reaches the parameters too (a default value reads `this`).
    func_fact(func, 2, || {
        args.iter().any(has_this) || body.iter().any(has_this)
    })
}

fn has_this(n: &N) -> bool {
    match &n.data {
        // `AST_Super` is an `AST_This`.
        Data::This | Data::Super => true,
        // terser `contains_this`: an arrow is walked into, any other scope is not.
        Data::Func {
            kind: FuncKind::Arrow,
            ..
        } => kids_any(&n.data, has_this, true),
        Data::Func { .. } | Data::Class { .. } => false,
        other => kids_any(other, has_this, true),
    }
}

fn single_result(body: &[N]) -> Option<N> {
    let mut meaningful = body.iter().filter(|s| !matches!(s.data, Data::Empty));
    let stat = meaningful.next()?;
    if meaningful.next().is_some() {
        return None;
    }
    match &stat.data {
        Data::Return { value: Some(value) } => Some(Rc::clone(value)),
        Data::Return { value: None } => Some(void0(stat)),
        Data::Simple { body } => Some(unary(stat, "void", Rc::clone(body))),
        _ => None,
    }
}

fn blocked(n: &N) -> bool {
    match &n.data {
        Data::This | Data::Super | Data::NewTarget => true,
        Data::Symbol { name, .. } if name == "arguments" => true,
        Data::Func { .. } | Data::Class { .. } => true,
        other => kids_any(other, blocked, true),
    }
}

fn is_constant_expr(n: &N) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::RegExp { .. }
        | Data::BigInt { .. } => true,
        Data::Unary { op, expr, .. } if !matches!(op.as_str(), "++" | "--" | "delete") => {
            is_constant_expr(expr)
        }
        Data::Binary { op, left, right } if !op.ends_with('=') => {
            is_constant_expr(left) && is_constant_expr(right)
        }
        Data::Array { elements } => elements.iter().all(is_constant_expr),
        Data::Object { props } => props.iter().all(|p| match &p.data {
            Data::Prop {
                method: None,
                key,
                value,
                ..
            } => match key {
                Key::Computed(expr) => is_constant_expr(expr) && is_constant_expr(value),
                _ => is_constant_expr(value),
            },
            _ => false,
        }),
        Data::Func { .. } => lambda_constant(n),
        _ => false,
    }
}

fn lambda_constant(n: &N) -> bool {
    let Data::Func {
        kind,
        name,
        args,
        body,
        ..
    } = &n.data
    else {
        return false;
    };
    let mut bound = HashSet::default();
    if let Some(name) = name.as_ref().and_then(sym_str) {
        bound.insert(name.to_string());
    }
    // Every function but an arrow defines `arguments`.
    if !matches!(kind, FuncKind::Arrow) {
        bound.insert("arguments".to_string());
    }
    for arg in args {
        if let Some(name) = sym_str(arg) {
            bound.insert(name.to_string());
        }
    }
    for stmt in body {
        if let Data::Defs { defs, .. } = &stmt.data {
            for def in defs {
                if let Data::VarDef { name, .. } = &def.data {
                    if let Some(name) = sym_str(name) {
                        bound.insert(name.to_string());
                    }
                }
            }
        }
    }
    let arrow = matches!(kind, FuncKind::Arrow);
    !body.iter().any(|s| has_free(s, &bound, arrow))
}

fn has_free(n: &N, bound: &HashSet<String>, arrow: bool) -> bool {
    match &n.data {
        Data::This if arrow => true,
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => !bound.contains(name),
        Data::Func {
            kind,
            name,
            args,
            body,
            ..
        } => {
            let mut inner = bound.clone();
            if let Some(name) = name.as_ref().and_then(sym_str) {
                inner.insert(name.to_string());
            }
            if !matches!(kind, FuncKind::Arrow) {
                inner.insert("arguments".to_string());
            }
            for arg in args {
                if let Some(name) = sym_str(arg) {
                    inner.insert(name.to_string());
                }
            }
            body.iter().any(|s| has_free(s, &inner, arrow))
        }
        other => kids_any(other, |c| has_free(c, bound, arrow), true),
    }
}

/// `None` means this node may hide a reference. Callers then assume the name is used.
fn kids_any(data: &Data, f: impl FnMut(&N) -> bool, unknown_is_hit: bool) -> bool {
    kid_visit(data, f).unwrap_or(unknown_is_hit)
}

/// `f` on each child of `data` in order, until it says true: `Some(whether it did)`, or
/// `None` for a kind whose children are not listed here.
fn kid_visit(data: &Data, mut f: impl FnMut(&N) -> bool) -> Option<bool> {
    let handled = match data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::RegExp { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        | Data::This
        | Data::Super
        | Data::NewTarget
        | Data::Empty
        | Data::Debugger
        | Data::Hole
        | Data::ImportMeta
        | Data::Directive { .. }
        | Data::Symbol { .. } => true,
        Data::Simple { body }
        | Data::Throw { value: body }
        | Data::Spread { expr: body }
        | Data::Unary { expr: body, .. }
        | Data::Await { expr: body }
        | Data::Return { value: Some(body) }
        | Data::Dot { expr: body, .. }
        | Data::Chain { expr: body }
        | Data::Finally { body } => {
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::Return { value: None }
        | Data::Break { label: None }
        | Data::Continue { label: None }
        | Data::Yield { expr: None, .. } => true,
        Data::Yield {
            expr: Some(body), ..
        }
        | Data::Break { label: Some(body) }
        | Data::Continue { label: Some(body) } => {
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::Binary { left, right, .. }
        | Data::Assign { left, right, .. }
        | Data::DefaultAssign { left, right }
        | Data::PrivateIn {
            key: left,
            value: right,
        } => {
            if f(left) {
                return Some(true);
            }
            if f(right) {
                return Some(true);
            }
            true
        }
        Data::Sub { expr, prop, .. } => {
            if f(expr) {
                return Some(true);
            }
            if f(prop) {
                return Some(true);
            }
            true
        }
        Data::Cond { cond, cons, alt } => {
            if f(cond) {
                return Some(true);
            }
            if f(cons) {
                return Some(true);
            }
            if f(alt) {
                return Some(true);
            }
            true
        }
        Data::Call { expr, args, .. } => {
            if f(expr) {
                return Some(true);
            }
            for k in args.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Array { elements }
        | Data::Seq { exprs: elements }
        | Data::Block { body: elements }
        | Data::Default { body: elements }
        | Data::StaticBlock { body: elements }
        | Data::Toplevel { body: elements } => {
            for k in elements.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Object { props } => {
            for k in props.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Prop { key, value, .. } => {
            if let Key::Computed(expr) = key {
                if f(expr) {
                    return Some(true);
                }
            }
            if f(value) {
                return Some(true);
            }
            true
        }
        Data::Field { key, value, .. } => {
            if let Key::Computed(expr) = key {
                if f(expr) {
                    return Some(true);
                }
            }
            if let Some(value) = value {
                if f(value) {
                    return Some(true);
                }
            }
            true
        }
        Data::If { cond, body, alt } => {
            if f(cond) {
                return Some(true);
            }
            if f(body) {
                return Some(true);
            }
            if let Some(alt) = alt {
                if f(alt) {
                    return Some(true);
                }
            }
            true
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(v) = init {
                if f(v) {
                    return Some(true);
                }
            }
            if let Some(v) = cond {
                if f(v) {
                    return Some(true);
                }
            }
            if let Some(v) = step {
                if f(v) {
                    return Some(true);
                }
            }
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::While { cond, body } | Data::Do { body, cond } => {
            if f(cond) {
                return Some(true);
            }
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::ForIn { init, object, body }
        | Data::ForOf {
            init, object, body, ..
        } => {
            if f(init) {
                return Some(true);
            }
            if f(object) {
                return Some(true);
            }
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::Switch { expr, body } => {
            if f(expr) {
                return Some(true);
            }
            for k in body.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Case { expr, body } => {
            if f(expr) {
                return Some(true);
            }
            for k in body.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Try {
            body,
            catch,
            finally,
        } => {
            if f(body) {
                return Some(true);
            }
            if let Some(v) = catch {
                if f(v) {
                    return Some(true);
                }
            }
            if let Some(v) = finally {
                if f(v) {
                    return Some(true);
                }
            }
            true
        }
        Data::Catch { arg, body } => {
            if let Some(arg) = arg {
                if f(arg) {
                    return Some(true);
                }
            }
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::Labeled { label, body } | Data::With { expr: label, body } => {
            if f(label) {
                return Some(true);
            }
            if f(body) {
                return Some(true);
            }
            true
        }
        Data::Class {
            name,
            extends,
            props,
            ..
        } => {
            if let Some(name) = name {
                if f(name) {
                    return Some(true);
                }
            }
            if let Some(extends) = extends {
                if f(extends) {
                    return Some(true);
                }
            }
            for k in props.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Defs { defs, .. } => {
            for k in defs.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::VarDef { name, value } => {
            if f(name) {
                return Some(true);
            }
            if let Some(value) = value {
                if f(value) {
                    return Some(true);
                }
            }
            true
        }
        Data::Destructuring { names, .. } => {
            for k in names.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Func {
            name, args, body, ..
        } => {
            if let Some(name) = name {
                if f(name) {
                    return Some(true);
                }
            }
            for k in args.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            for k in body.iter() {
                if f(k) {
                    return Some(true);
                }
            }
            true
        }
        Data::Template { segments } => {
            for seg in segments {
                if let ast::Seg::Expr(expr) = seg {
                    if f(expr) {
                        return Some(true);
                    }
                }
            }
            true
        }
        Data::TaggedTemplate { tag, template } => {
            if f(tag) {
                return Some(true);
            }
            if f(template) {
                return Some(true);
            }
            true
        }
        _ => false,
    };
    if handled {
        Some(false)
    } else {
        None
    }
}

fn sym_str(n: &N) -> Option<&str> {
    match &n.data {
        Data::Symbol { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

/// `make_sequence(...).optimize`: drop pure non-tail expressions and fold a trailing `void`.
fn finish_seq(span: &N, exprs: Vec<N>, cx: &Cx) -> N {
    let mut flat = Vec::new();
    for expr in exprs {
        if let Data::Seq { exprs } = &expr.data {
            flat.extend(exprs.iter().cloned());
        } else {
            flat.push(expr);
        }
    }
    if cx.opts.side_effects && flat.len() > 1 {
        let last = flat.len() - 1;
        flat = flat
            .into_iter()
            .enumerate()
            .filter(|(i, e)| *i == last || !eval::is_pure(e))
            .map(|(_, e)| e)
            .collect();
        while flat.len() > 1 && is_void_pure(flat.last().unwrap()) {
            let end = flat.len() - 2;
            let prev = flat[end].clone();
            flat.truncate(end);
            flat.push(unary(span, "void", prev));
        }
    }
    if flat.len() == 1 {
        polish(flat.pop().unwrap(), cx)
    } else if flat.is_empty() {
        void0(span)
    } else {
        seq_node(span, flat)
    }
}

fn is_void_pure(n: &N) -> bool {
    match &n.data {
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if op == "void" => eval::is_pure(expr),
        _ => false,
    }
}

fn polish(n: N, cx: &Cx) -> N {
    OPT_DEPTH.with(|d| {
        let prev = d.get();
        d.set(prev.saturating_add(1));
        let out = eval::fold(&n, cx);
        d.set(prev);
        out
    })
}

/// new: terser `make_node(X, orig, ..)`.
fn atom(orig: &N, data: Data) -> N {
    Node::make(orig, data)
}

/// keep: an in-place edit of `orig`.
fn edit(orig: &N, data: Data) -> N {
    orig.rebuild(data)
}

fn num(orig: &N, value: f64) -> N {
    atom(
        orig,
        Data::Number {
            value,
            raw: String::new(),
        },
    )
}

fn unary(orig: &N, op: &str, expr: N) -> N {
    atom(
        orig,
        Data::Unary {
            op: op.into(),
            expr,
            prefix: true,
        },
    )
}

fn void0(orig: &N) -> N {
    unary(orig, "void", num(orig, 0.0))
}

fn string(orig: &N, value: String) -> N {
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

fn binary(orig: &N, op: &str, left: N, right: N) -> N {
    atom(
        orig,
        Data::Binary {
            op: op.into(),
            left,
            right,
        },
    )
}

fn seq_node(span: &N, exprs: Vec<N>) -> N {
    if exprs.len() == 1 {
        return exprs.into_iter().next().unwrap();
    }
    atom(span, Data::Seq { exprs })
}

/// terser `Compressor` option `drop_console`: `true`, or a list of method names.
#[derive(Clone, Debug)]
pub(crate) enum DropConsole {
    All,
    Methods(Vec<String>),
}

impl DropConsole {
    /// `this.option("drop_console")` when it is truthy.
    pub(crate) fn of(v: &serde_json::Value) -> Option<Self> {
        use serde_json::Value;
        match v {
            Value::Array(items) => Some(DropConsole::Methods(
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect(),
            )),
            Value::Null | Value::Bool(false) => None,
            Value::Number(n) if n.as_f64().is_none_or(|f| f == 0.0 || f.is_nan()) => None,
            Value::String(s) if s.is_empty() => None,
            _ => Some(DropConsole::All),
        }
    }
}

/// terser `index.js` `AST_Toplevel.drop_console`, run before the first pass. A
/// `console` call becomes `void 0`; a used `console.log.bind(..)` keeps the call with
/// an empty function (`SQUEEZED`, added to `squeezed`) and no arguments.
pub(crate) fn drop_console(
    root: &N,
    opts: &DropConsole,
    strict: bool,
    squeezed: &mut ast::IdBits,
) -> N {
    let table = crate::syms::bind_strict(root, strict);
    let mut parents: Vec<N> = Vec::new();
    drop_console_in(root, opts, &table, &mut parents, squeezed)
}

fn drop_console_in(
    n: &N,
    opts: &DropConsole,
    table: &crate::syms::SymTable,
    parents: &mut Vec<N>,
    squeezed: &mut ast::IdBits,
) -> N {
    let mut n = Rc::clone(n);
    let mut edited = false;
    match drop_console_call(&n, opts, table, parents, squeezed) {
        Some(Ok(replacement)) => return replacement,
        Some(Err(call)) => {
            n = call;
            edited = true;
        }
        None => {}
    }
    let mut changed = false;
    parents.push(Rc::clone(&n));
    let out = ast::map_children(&n, &mut |c| {
        let r = drop_console_in(c, opts, table, parents, squeezed);
        changed |= !Rc::ptr_eq(&r, c);
        r
    });
    parents.pop();
    if changed || edited {
        out
    } else {
        n
    }
}

/// The `TreeTransformer` callback: `Ok` replaces the call, `Err` is the call edited in
/// place (the transformer then descends into it).
fn drop_console_call(
    n: &N,
    opts: &DropConsole,
    table: &crate::syms::SymTable,
    parents: &[N],
    squeezed: &mut ast::IdBits,
) -> Option<Result<N, N>> {
    // `self.TYPE !== "Call"`: not `new`.
    let Data::Call {
        expr: exp,
        optional,
        is_new: false,
        ..
    } = &n.data
    else {
        return None;
    };
    let (exp_obj, exp_prop) = match &exp.data {
        Data::Dot { expr, prop, .. } => (expr, Some(prop.as_str())),
        Data::Sub { expr, .. } => (expr, None),
        _ => return None,
    };
    let mut name = exp_obj;
    let mut property = exp_prop;
    let mut depth = 2;
    // `while (name.expression)`: every node with an `expression` field.
    loop {
        let (inner, prop) = match &name.data {
            Data::Dot { expr, prop, .. } => (expr, Some(prop.as_str())),
            Data::Sub { expr, .. }
            | Data::Call { expr, .. }
            | Data::Chain { expr }
            | Data::Unary { expr, .. }
            | Data::Await { expr } => (expr, None),
            Data::Yield {
                expr: Some(expr), ..
            } => (expr, None),
            _ => break,
        };
        property = prop;
        name = inner;
        depth += 1;
    }
    if let DropConsole::Methods(methods) = opts {
        if !property.is_some_and(|p| methods.iter().any(|m| m == p)) {
            return None;
        }
    }
    // `is_undeclared_ref(name) && name.name == "console"`.
    let Data::Symbol {
        name: sym,
        kind: SymKind::Ref,
        ..
    } = &name.data
    else {
        return None;
    };
    if sym != "console"
        || !table
            .def_of(name)
            .is_some_and(|id| table.defs[id].undeclared)
    {
        return None;
    }
    if depth == 3
        && !exp_prop.is_some_and(|p| p == "call" || p == "apply")
        && is_used_in_expression(n, parents)
    {
        // `exp.expression = make_empty_function(self); self.args = []`.
        let empty = atom(
            n,
            Data::Func {
                kind: FuncKind::Expr,
                name: None,
                args: Vec::new(),
                body: Vec::new(),
                async_: false,
                generator: false,
            },
        );
        squeezed.insert(empty.id());
        let new_exp = match &exp.data {
            Data::Dot {
                prop,
                optional,
                quote,
                private,
                ..
            } => edit(
                exp,
                Data::Dot {
                    expr: empty,
                    prop: prop.clone(),
                    optional: *optional,
                    quote: *quote,
                    private: *private,
                },
            ),
            Data::Sub { prop, optional, .. } => edit(
                exp,
                Data::Sub {
                    expr: empty,
                    prop: Rc::clone(prop),
                    optional: *optional,
                },
            ),
            _ => return None,
        };
        return Some(Err(edit(
            n,
            Data::Call {
                expr: new_exp,
                args: Vec::new(),
                optional: *optional,
                is_new: false,
            },
        )));
    }
    Some(Ok(void0(n)))
}

/// terser `inference.js` `is_used_in_expression(tw)`; `parents` ends at the call's parent.
fn is_used_in_expression(n: &N, parents: &[N]) -> bool {
    let mut node = n;
    for (i, parent) in parents.iter().enumerate().rev() {
        match &parent.data {
            Data::Seq { exprs } => {
                let nth = exprs.iter().position(|e| Rc::ptr_eq(e, node));
                if nth != Some(exprs.len() - 1) {
                    // Detect `(0, x.noThis)()`.
                    let grandparent = i.checked_sub(1).map(|g| &parents[g]);
                    let binding = match (grandparent, exprs.get(1)) {
                        (Some(gp), Some(val)) => {
                            requires_sequence_to_maintain_binding(gp, parent, val)
                        }
                        _ => false,
                    };
                    return !(exprs.len() > 2 || exprs.len() == 1 || !binding);
                }
            }
            Data::Unary {
                op, prefix: true, ..
            } if op == "void" => return false,
            Data::Unary {
                op, prefix: true, ..
            } if matches!(op.as_str(), "typeof" | "+" | "-" | "!" | "~") => {}
            Data::Simple { .. } | Data::Labeled { .. } => return false,
            _ if parent.is_scope() => return false,
            _ => return true,
        }
        node = parent;
    }
    true
}

/// terser `common.js` `requires_sequence_to_maintain_binding`.
fn requires_sequence_to_maintain_binding(parent: &N, orig: &N, val: &N) -> bool {
    match &parent.data {
        Data::Unary {
            op, prefix: true, ..
        } if op == "delete" => true,
        Data::Call { expr, .. } if Rc::ptr_eq(expr, orig) => match &val.data {
            Data::Chain { .. } | Data::Dot { .. } | Data::Sub { .. } => true,
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                ..
            } => name == "eval",
            _ => false,
        },
        _ => false,
    }
}
