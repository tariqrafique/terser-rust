//! Port of terser `lib/compress/reduce-vars.js`.
//!
//! `analyze` is `AST_Toplevel.reset_opt_flags`: it walks in execution order
//! and fills each `SymbolDef`'s `fixed`, `references`, `assignments`,
//! `single_use`, and `escaped`. `inline_ref` is `inline_into_symbolref` in
//! `lib/compress/inline.js`: constants, and a single-use lambda or class.

use ast::fx::{FxMap as HashMap, FxSet};
use ast::{Data, FuncKind, Key, Node, SymKind, N};
use std::rc::Rc;

use crate::syms::{self, SingleUse, SymTable, SymbolDef};

pub struct Env {
    pub unused: bool,
    pub evaluate: bool,
    pub toplevel_vars: bool,
    pub toplevel_funcs: bool,
}

struct Tw<'a> {
    table: &'a mut SymTable,
    env: &'a Env,
    /// Prototype chain of `tw.safe_ids`.
    safe: Vec<HashMap<usize, bool>>,
    in_loop: u32,
    in_try: u32,
    loop_ids: HashMap<usize, u32>,
    /// terser `defs_to_safe_ids`: the `safe_ids` frame a `fixed === null` def was marked in.
    /// Frame index and the frame's generation (`gens`): a write to a popped frame is lost.
    null_safe: HashMap<usize, (usize, u64)>,
    /// terser `def.fixed === undefined`: reset from an `init` that is `undefined` (a
    /// parameter, an import) and not written or read since. `fixed` is `None` then.
    undef: FxSet<usize>,
    /// A generation number per `safe` frame, unique over the walk.
    gens: Vec<u64>,
    next_gen: u64,
    /// Node stack. The last entry is the node being walked. `mark_escaped` reads parents off it.
    parents: Vec<N>,
}

/// terser `lib/compress/index.js` `AST_Toplevel.reset_opt_flags`.
pub fn analyze(table: &mut SymTable, root: &N, env: &Env) {
    let mut tw = Tw {
        table,
        env,
        safe: vec![HashMap::default()],
        in_loop: 0,
        in_try: 0,
        loop_ids: HashMap::default(),
        null_safe: HashMap::default(),
        undef: FxSet::default(),
        gens: vec![0],
        next_gen: 1,
        parents: Vec::new(),
    };
    walk(root, &mut tw);
    syms::index_func_fixed(table);
}

/// Parents and options `inline_into_symbolref` reads off the compressor.
pub struct At<'a> {
    pub env: &'a Env,
    pub parents: &'a [N],
    pub in_loop: bool,
    pub reduce_funcs: bool,
    pub in_computed_key: bool,
    pub top_retain: Option<&'a crate::TopRetain>,
    /// Gives a copied node the optimizer flags of the node it copies (terser's
    /// copy shares that object, flags and all).
    pub copy_flags: &'a dyn Fn(&N, &N),
}

/// terser `lib/compress/inline.js` `inline_into_symbolref`.
pub fn inline_ref(n: &N, table: &SymTable, at: &At) -> Option<N> {
    // The checks below ask the same things of the same value several times: one walk of it
    // serves them all (nothing in the value is bound or unbound in between).
    FUNC_REFS.with(|c| *c.borrow_mut() = (true, None));
    let out = inline_ref_at(n, table, at);
    FUNC_REFS.with(|c| *c.borrow_mut() = (false, None));
    out
}

thread_local! {
    /// Whether [`inline_ref`] is running, and then [`func_refs`] of the value it is looking
    /// at, by the value's address. Nothing is kept outside `inline_ref`.
    static FUNC_REFS: std::cell::RefCell<(bool, Option<(usize, Rc<FuncRefs>)>)> = const { std::cell::RefCell::new((false, None)) };
}

/// What one walk of a lambda or class (nested functions included) finds.
struct FuncRefs {
    /// Scope ids of the scope nodes inside it by position. An inlined copy keeps its
    /// original scope id, whose parent chain does not pass through the function.
    nested: FxSet<usize>,
    /// It holds a `this`.
    has_this: bool,
    /// Its bound references, in walk order: a node, its definition, and how many references
    /// it stands for. The references to a definition under the definition's own name are
    /// one entry (what is asked about a reference depends on its definition and name only);
    /// a reference under another name is its own entry.
    refs: Vec<(N, usize, u32)>,
}

fn func_refs(func: &N, table: &SymTable) -> Rc<FuncRefs> {
    let key = Rc::as_ptr(func) as usize;
    if let Some(hit) = FUNC_REFS.with(|c| {
        c.borrow()
            .1
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, r)| Rc::clone(r))
    }) {
        return hit;
    }
    let mut out = FuncRefs {
        nested: FxSet::default(),
        has_this: false,
        refs: Vec::new(),
    };
    let mut at: HashMap<usize, usize> = HashMap::default();
    each_node(func, &mut |node| {
        if let Some(sc) = table.scope_of(node) {
            out.nested.insert(sc);
        }
        match &node.data {
            Data::This => out.has_this = true,
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                ..
            } => {
                let Some(id) = table.def_of(node) else { return };
                if table.defs[id].name == *name {
                    match at.get(&id) {
                        Some(&i) => out.refs[i].2 += 1,
                        None => {
                            at.insert(id, out.refs.len());
                            out.refs.push((Rc::clone(node), id, 1));
                        }
                    }
                } else {
                    out.refs.push((Rc::clone(node), id, 1));
                }
            }
            _ => {}
        }
    });
    let out = Rc::new(out);
    FUNC_REFS.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.0 {
            slot.1 = Some((key, Rc::clone(&out)));
        }
    });
    out
}

fn inline_ref_at(n: &N, table: &SymTable, at: &At) -> Option<N> {
    if at.in_computed_key {
        return None;
    }
    let Data::Symbol {
        kind: SymKind::Ref, ..
    } = &n.data
    else {
        return None;
    };
    let id = table.def_of(n)?;
    if table.unfixed_ref(n) {
        return None;
    }
    let (scope, mut single, assignments, references, name_len, exposed_now) = {
        let def = &table.defs[id];
        if def.suppress_fixed.get() || def.fixed.is_none() {
            return None;
        }
        (
            def.scope,
            // terser `single_use` is `true` or `"m"`; both are truthy here.
            matches!(def.single_use, SingleUse::Yes | SingleUse::Modified),
            def.assignments,
            def.ref_count() as u32,
            // terser `self.size(compressor)`: one character when it will be mangled.
            if crate::eval::mangled_size(n) {
                1
            } else {
                def.name.len()
            },
            exposed(def, at.env),
        )
    };
    let fixed = table.defs[id].fixed.clone()?;
    // terser `inline.js`: a global `top_retain` keeps its name unless the definition is
    // single and its value no longer than the name (`is_const_symbol_short_than_init_value`).
    if let Some(keep) = at.top_retain {
        let def = &table.defs[id];
        if def.global
            && keep.retains(&def.name)
            && (def.orig_count != 1 || crate::size::size(&fixed) > def.name.len())
        {
            // `def.fixed = false` (`def.single_use = false` is not kept).
            def.suppress_fixed.set(true);
            return None;
        }
    }
    // terser `inline.js` `dont_inline_lambda_in_loop`.
    if at.in_loop && is_lambda_or_class(&fixed) {
        return None;
    }
    let parent = at.parents.iter().rev().nth(1);
    if single && parent.is_some_and(is_pure_or_noinline_call) {
        single = false;
    }
    if single
        && parent.is_some_and(|p| matches!(p.data, Data::Export { .. }))
        && is_lambda(&fixed)
        && func_name(&fixed).is_some()
    {
        single = false;
    }
    if single
        && (value_side_effects(&fixed)
            || value_may_throw(&fixed)
            || class_side_effects(&fixed, table))
    {
        single = false;
    }
    // A class is not inlined into another scope (`inline.js`).
    if matches!(fixed.data, Data::Class { .. })
        && self_scope(table, at.parents, n, id) != Some(scope)
    {
        return None;
    }
    if single && is_lambda_or_class(&fixed) {
        single = lambda_inline_ok(table, at, id, &fixed, n);
    }
    if single && is_lambda_or_class(&fixed) {
        // `scope_encloses_variables_in_this_scope(nearest_scope, fixed)`
        let conflict = nearest_scope(table, at.parents)
            .is_some_and(|s| scope_encloses_conflict(table, s, &fixed));
        let direct_call = parent.is_some_and(|p| call_targets(p, n));
        let recursive_name = named_recursive(table, &fixed);
        single = (self_scope(table, at.parents, n, id) == Some(scope) && !conflict)
            || (direct_call && !conflict && !recursive_name);
    }
    if single {
        let def = &table.defs[id];
        def.replaced.set(def.replaced.get().saturating_add(1));
        // terser `fixed.clone(true)` when the lambda moves to another scope
        // (`fixed.parent_scope !== nearest_scope`): fresh nodes (no optimizer
        // flags) that keep their definitions.
        // `fixed.parent_scope` is where the lambda is written: for an IIFE
        // parameter that is the caller's scope, not the definition's.
        let parent_scope = table
            .scope_of(&fixed)
            .and_then(|s| table.scope_parent.get(s).copied().flatten())
            .unwrap_or(scope);
        let cross_scope =
            is_lambda_or_class(&fixed) && nearest_scope(table, at.parents) != Some(parent_scope);
        if cross_scope {
            let copy = table.clone_deep(&fixed);
            count_clone_refs(table, &fixed);
            note_fresh_defs(table, &fixed, &copy);
            let out = expr_value(&copy);
            // `make_node(AST_Function, fixed, fixed)` copies the scope (il 247-250).
            table.copy_binding(&copy, &out);
            return Some(out);
        }
        // A self-recursive declaration: terser copies the top node
        // (`make_node(AST_Function, fixed, fixed)`) and moves the inner references
        // to the lambda's name (il 247-267); the body is the declaration's, flags
        // and all. The port copies the body too, so that its references can bind
        // to the function expression's name (the declaration's body stays in the
        // tree until `drop_unused` drops it), and gives each copied node the
        // flags of its original. The top node is new, without flags.
        let recursive = matches!(
            fixed.data,
            Data::Func {
                kind: FuncKind::Decl,
                ..
            }
        ) && def.recursive_refs > 0;
        if recursive {
            let top = fixed.id();
            let copy = ast::deep_clone_with(&fixed, &mut |old, new| {
                table.copy_binding(old, new);
                if old.id() != top {
                    (at.copy_flags)(old, new);
                }
                // `node.thedef = lambda_def`: the lambda's name has no `fixed` value.
                if matches!(
                    old.data,
                    Data::Symbol {
                        kind: SymKind::Ref,
                        ..
                    }
                ) && table.def_of(old) == Some(id)
                {
                    table.fresh_ref_nodes.borrow_mut().insert(new.id());
                }
            });
            let out = expr_value(&copy);
            table.copy_binding(&copy, &out);
            return Some(out);
        }
        // `make_node(AST_Function, fixed, fixed)` (il 247-250) and
        // `make_node(AST_ClassExpression, fixed, fixed)`: a copy of the top node only,
        // which keeps the scope; the body is the declaration's, flags and all.
        let out = expr_value(&fixed);
        if !Rc::ptr_eq(&out, &fixed) {
            table.copy_binding(&fixed, &out);
        }
        return Some(out);
    }
    // Multiple reads: terser `fixed.evaluate` and `make_node_from_constant`,
    // kept when it is not longer than the name plus the declaration overhead
    // `unused` can remove.
    // terser: `fixed instanceof AST_This` is the replacement when every
    // reference is in the definition's own scope (and it is not a parameter).
    if matches!(fixed.data, Data::This) {
        let def = &table.defs[id];
        if def.funarg {
            return None;
        }
        let same_scope = def.references.iter().all(|r| {
            table.ref_scope.borrow().get(r).copied().map(|s| {
                if def.block_scoped {
                    s
                } else {
                    table.fn_of.get(s).copied().unwrap_or(s)
                }
            }) == Some(def.scope)
        });
        if !same_scope {
            return None;
        }
        let size = |node: &N| crate::size::size_in(node, std::slice::from_ref(n), true);
        let replace_len = size(&fixed);
        let reads = references.saturating_sub(assignments);
        let overhead = if at.env.unused && !exposed_now && reads > 0 {
            (name_len + 2 + replace_len) as f64 / reads as f64
        } else {
            0.0
        };
        if replace_len as f64 <= name_len as f64 + overhead {
            def.replaced.set(def.replaced.get().saturating_add(1));
            return Some(fixed);
        }
        return None;
    }
    if !at.env.evaluate {
        return None;
    }
    use crate::eval::Lit;
    let lit = if is_literal(&fixed) {
        None
    } else {
        crate::eval::eval_lit(&fixed, Some(table), at.parents)
            .or_else(|| eval_num(&fixed).map(Lit::Num))
    };
    // terser compares `replace.size(compressor)` and `fixed.size(compressor)`: mangled names
    // count 1, and the stack's top is this reference.
    let size = |node: &N| crate::size::size_in(node, std::slice::from_ref(n), true);
    let (replace, replace_len) = if is_literal(&fixed) {
        (Rc::clone(&fixed), size(&fixed))
    } else {
        match lit? {
            Lit::Num(num) if num.is_finite() => {
                let node = if num < 0.0 || (num == 0.0 && num.is_sign_negative()) {
                    span_node(
                        &fixed,
                        Data::Unary {
                            op: "-".into(),
                            expr: span_node(
                                &fixed,
                                Data::Number {
                                    value: -num,
                                    raw: String::new(),
                                },
                            ),
                            prefix: true,
                        },
                    )
                } else {
                    span_node(
                        &fixed,
                        Data::Number {
                            value: num,
                            raw: String::new(),
                        },
                    )
                };
                let len = size(&node);
                (node, len)
            }
            // `make_node_from_constant`: `AST_Infinity`, under `-` when negative. The
            // replacement is `OPTIMIZED`, so it prints as `Infinity`.
            Lit::Num(num) if num.is_infinite() => {
                let inf = span_node(&fixed, Data::Infinity);
                let node = if num < 0.0 {
                    span_node(
                        &fixed,
                        Data::Unary {
                            op: "-".into(),
                            expr: inf,
                            prefix: true,
                        },
                    )
                } else {
                    inf
                };
                let len = size(&node);
                (node, len)
            }
            // `make_node_from_constant(NaN)` is `AST_NaN`.
            Lit::Num(num) if num.is_nan() => {
                let node = span_node(
                    &fixed,
                    Data::Number {
                        value: f64::NAN,
                        raw: String::new(),
                    },
                );
                let len = size(&node);
                (node, len)
            }
            Lit::Str(v) => {
                let node = span_node(
                    &fixed,
                    Data::String {
                        value: v,
                        quote: '"',
                        units: None,
                    },
                );
                let len = size(&node);
                (node, len)
            }
            // `make_node_from_constant` gives `AST_True` / `AST_False`. The
            // replacement is `OPTIMIZED`, so it prints as `true` / `false`.
            Lit::Bool(b) => (
                span_node(&fixed, if b { Data::True } else { Data::False }),
                if b { 4 } else { 5 },
            ),
            Lit::Null => (span_node(&fixed, Data::Null), 4),
            Lit::Undef => (void0(&fixed), 6),
            // `make_node_from_constant`: `AST_BigInt` of `val.toString()`.
            Lit::BigInt(v) => {
                let node = span_node(
                    &fixed,
                    Data::BigInt {
                        value: v.to_string(),
                    },
                );
                let len = size(&node);
                (node, len)
            }
            // `compressor.option("unsafe_regexp") || !(ev instanceof RegExp)`.
            Lit::RegExp(source, flags) if crate::eval::unsafe_regexp() => {
                let node = span_node(&fixed, Data::RegExp { source, flags });
                let len = size(&node);
                (node, len)
            }
            _ => return None,
        }
    };
    let reads = references.saturating_sub(assignments);
    if reads == 0 {
        return None;
    }
    let fixed_len = size(&fixed);
    let overhead = if at.env.unused && !exposed_now {
        (name_len + 2 + fixed_len) as f64 / reads as f64
    } else {
        0.0
    };
    if replace_len as f64 <= name_len as f64 + overhead {
        let def = &table.defs[id];
        def.replaced.set(def.replaced.get().saturating_add(1));
        return Some(replace);
    }
    None
}

/// terser `fn.clone(true)` + `figure_out_scope` of a lambda moved into another
/// scope (`inline_into_call`'s `_INLINE` branch): a declaration becomes a function
/// expression (`make_node(AST_Function, fn, fn)`), its own names get fresh
/// definitions.
pub(crate) fn lambda_copy(table: &SymTable, fixed: &N) -> N {
    let copy = table.clone_deep(fixed);
    count_clone_refs(table, fixed);
    note_fresh_defs(table, fixed, &copy);
    let out = expr_value(&copy);
    table.copy_binding(&copy, &out);
    out
}

/// Numeric value of a fixed constant expression. terser `evaluate.js` for `+`, `-`, and arithmetic.
fn eval_num(n: &N) -> Option<f64> {
    match &n.data {
        Data::Number { value, .. } => Some(*value),
        Data::Unary {
            op,
            expr,
            prefix: true,
        } => {
            let v = eval_num(expr)?;
            match op.as_str() {
                "+" => Some(v),
                "-" => Some(-v),
                _ => None,
            }
        }
        Data::Binary { op, left, right } => {
            let l = eval_num(left)?;
            let r = eval_num(right)?;
            match op.as_str() {
                "+" => Some(l + r),
                "-" => Some(l - r),
                "*" => Some(l * r),
                "/" if r != 0.0 => Some(l / r),
                _ => None,
            }
        }
        _ => None,
    }
}

fn walk(n: &N, tw: &mut Tw) {
    tw.parents.push(Rc::clone(n));
    match &n.data {
        Data::Toplevel { body } => {
            // terser `reduce-vars.js` `AST_Toplevel`: reset variables on the root frame.
            if let Some(&scope) = tw.table.scope_of(n).as_ref() {
                reset_variables(tw, scope);
            }
            for stmt in body {
                walk(stmt, tw);
            }
            handle_defined_after_hoist(n, tw);
        }
        Data::Func { args, body, .. } => {
            // terser `reduce-vars.js` `mark_lambda`: push a safe_ids frame, reset this function's variables, descend, pop.
            // The function body is a block in terser (`AST_Block.reduce_vars` calls
            // `reset_block_variables`). Our body is the statement list on the function,
            // so the body's `let`/`const` live on this scope and are reset here.
            push(tw);
            if let Some(&scope) = tw.table.scope_of(n).as_ref() {
                reset_variables(tw, scope);
            }
            // terser `reduce-vars.js` `mark_lambda`: IIFE parameters become fixed values.
            bind_iife_params(tw, n);
            // `descend()` walks the parameters first: default values and
            // computed keys are reads.
            for arg in args {
                if !matches!(arg.data, Data::Symbol { .. }) {
                    walk(arg, tw);
                }
            }
            for stmt in body {
                walk(stmt, tw);
            }
            pop(tw);
            // terser `reduce-vars.js` `handle_defined_after_hoist`: a hoisted
            // function can run before a `var` initializer it reads.
            handle_defined_after_hoist(n, tw);
        }
        Data::Block { body } | Data::StaticBlock { body } => {
            if let Some(&scope) = tw.table.scope_of(n).as_ref() {
                reset_block_variables(tw, scope);
            }
            for stmt in body {
                walk(stmt, tw);
            }
        }
        Data::If { cond, body, alt } => {
            walk(cond, tw);
            push(tw);
            walk(body, tw);
            pop(tw);
            if let Some(alt) = alt {
                push(tw);
                walk(alt, tw);
                pop(tw);
            }
        }
        Data::Cond { cond, cons, alt } => {
            walk(cond, tw);
            push(tw);
            walk(cons, tw);
            pop(tw);
            push(tw);
            walk(alt, tw);
            pop(tw);
        }
        Data::Binary { op, left, right } if matches!(op.as_str(), "&&" | "||" | "??") => {
            // terser `reduce-vars.js` `AST_Binary` for lazy operators.
            walk(left, tw);
            push(tw);
            walk(right, tw);
            pop(tw);
        }
        // terser `reduce-vars.js` `AST_While`, `AST_Do`: a do-while walks its body first.
        Data::While { cond, body } => {
            reset_block_of(n, tw);
            let saved = tw.in_loop;
            tw.in_loop = tw.in_loop.saturating_add(1);
            push(tw);
            walk(cond, tw);
            walk(body, tw);
            pop(tw);
            tw.in_loop = saved;
        }
        Data::Do { body, cond } => {
            reset_block_of(n, tw);
            let saved = tw.in_loop;
            tw.in_loop = tw.in_loop.saturating_add(1);
            push(tw);
            walk(body, tw);
            // A `break` / `continue` may skip the marks the body made.
            if has_break_or_continue(n) {
                pop(tw);
                push(tw);
            }
            walk(cond, tw);
            pop(tw);
            tw.in_loop = saved;
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            reset_block_of(n, tw);
            if let Some(init) = init {
                walk(init, tw);
            }
            let saved = tw.in_loop;
            tw.in_loop = tw.in_loop.saturating_add(1);
            push(tw);
            // terser `reduce-vars.js` `AST_For`: condition, body, step.
            if let Some(cond) = cond {
                walk(cond, tw);
            }
            walk(body, tw);
            if let Some(step) = step {
                if has_break_or_continue(n) {
                    pop(tw);
                    push(tw);
                }
                walk(step, tw);
            }
            pop(tw);
            tw.in_loop = saved;
        }
        Data::Try {
            body,
            catch,
            finally,
        } => {
            push(tw);
            tw.in_try += 1;
            walk(body, tw);
            tw.in_try -= 1;
            pop(tw);
            if let Some(catch) = catch {
                push(tw);
                walk(catch, tw);
                pop(tw);
            }
            if let Some(finally) = finally {
                walk(finally, tw);
            }
        }
        Data::VarDef { name, value } => {
            // terser `reduce-vars.js` `AST_VarDef`: a destructuring pattern is
            // `suppress`ed (its symbols lose `fixed`, its reads are counted),
            // then descended.
            if !matches!(name.data, Data::Symbol { .. }) {
                suppress(name, tw);
                walk(name, tw);
                if let Some(value) = value {
                    walk(value, tw);
                }
                tw.parents.pop();
                return;
            }
            if let Some(value) = value {
                if let Some(id) = def_of(tw, name) {
                    // A `let`/`const` inside a loop is a fresh binding each iteration.
                    // terser keeps it (reduce_vars does not inline it); `var` is hoisted once and can be.
                    // `arguments` is the arguments object, not an ordinary binding.
                    // A block binding inside a loop or `try`, or a `var` that might not run, is not fixed.
                    let block = tw.table.defs[id].block_scoped;
                    let special = tw.table.defs[id].name == "arguments"
                        || (block && (tw.in_loop != 0 || tw.in_try != 0));
                    if special {
                        tw.undef.remove(&id);
                        tw.table.defs[id].fixed_null = false;
                        tw.table.defs[id].fixed = None;
                        walk(value, tw);
                        tw.parents.pop();
                        return;
                    }
                    if safe_to_assign_value(tw, id, true) {
                        tw.undef.remove(&id);
                        tw.table.defs[id].fixed_null = false;
                        tw.table.defs[id].fixed = Some(Rc::clone(value));
                        tw.loop_ids.insert(id, tw.in_loop);
                        mark(tw, id, false);
                        walk(value, tw);
                        mark(tw, id, true);
                        tw.parents.pop();
                        return;
                    } else {
                        tw.undef.remove(&id);
                        tw.table.defs[id].fixed_null = false;
                        tw.table.defs[id].fixed = None;
                    }
                }
                walk(value, tw);
            }
        }
        Data::Assign {
            op,
            left,
            right,
            logical,
        } => {
            // terser `reduce-vars.js` `AST_Assign`: a destructuring target is suppressed.
            if matches!(left.data, Data::Destructuring { .. }) {
                suppress(left, tw);
                walk(right, tw);
                tw.parents.pop();
                return;
            }
            let logical = *logical;
            let eq = op == "=";
            let handled = 'assign: {
                let Some(id) = sym_ref(left).and_then(|()| def_of(tw, left)) else {
                    break 'assign false;
                };
                let safe = safe_to_assign_value(tw, id, true);
                tw.table.defs[id].assignments = tw.table.defs[id].assignments.saturating_add(1);
                if !safe {
                    break 'assign false;
                }
                let fixed = tw.table.defs[id].fixed.clone();
                if fixed.is_none() && !eq && !logical {
                    break 'assign false;
                }
                let value = if eq { Rc::clone(right) } else { Rc::clone(n) };
                if is_modified(tw, n, Some(&value), 0, false) {
                    break 'assign false;
                }
                tw.table.defs[id].references.push(left.id());
                if logical {
                    // The right-hand side runs only sometimes: `fixed` stays, and
                    // the name is no longer safe to read.
                    mark(tw, id, false);
                    push(tw);
                    walk(right, tw);
                    pop(tw);
                    break 'assign true;
                }
                // A compound assignment's value is `old fixed <op> right`
                // (`make_node(AST_Binary, node, ...)`).
                let new_fixed = match fixed {
                    Some(old) if !eq => {
                        tw.table.defs[id].chained = true;
                        span_node(
                            n,
                            Data::Binary {
                                op: op[..op.len() - 1].into(),
                                left: old,
                                right: Rc::clone(right),
                            },
                        )
                    }
                    _ => Rc::clone(right),
                };
                tw.undef.remove(&id);
                tw.table.defs[id].fixed_null = false;
                tw.table.defs[id].fixed = Some(new_fixed);
                mark(tw, id, false);
                walk(right, tw);
                mark(tw, id, true);
                mark_escaped(tw, id, n, Some(value), 0, 1, ref_scope(tw, 0));
                true
            };
            if !handled {
                // `finish_walk`: the right-hand side of `&&=` / `||=` / `??=` is a
                // frame of its own.
                walk(left, tw);
                if logical {
                    push(tw);
                    walk(right, tw);
                    pop(tw);
                } else {
                    walk(right, tw);
                }
            }
        }
        Data::Unary { op, expr, .. } if matches!(op.as_str(), "++" | "--") => {
            // terser `reduce-vars.js` `AST_Unary` for `++` / `--`.
            // A safe update keeps `fixed` as `+previous ± 1` instead of clearing it.
            let handled = if let Some(id) = sym_ref(expr).and_then(|_| def_of(tw, expr)) {
                // `++` on a `const` drops `fixed`. The read stays the name (`reassign_const`).
                if tw.table.defs[id].is_const {
                    tw.table.defs[id].assignments = tw.table.defs[id].assignments.saturating_add(1);
                    tw.undef.remove(&id);
                    tw.table.defs[id].fixed_null = false;
                    tw.table.defs[id].fixed = None;
                    walk(expr, tw);
                    tw.parents.pop();
                    return;
                }
                let safe = safe_to_assign(tw, id);
                tw.table.defs[id].assignments = tw.table.defs[id].assignments.saturating_add(1);
                if safe {
                    if let Some(fixed) = tw.table.defs[id].fixed.clone() {
                        tw.table.defs[id].references.push(expr.id());
                        tw.table.defs[id].chained = true;
                        let bin_op = if op == "++" { "+" } else { "-" };
                        let value = span_node(
                            n,
                            Data::Binary {
                                op: bin_op.into(),
                                left: span_node(
                                    n,
                                    Data::Unary {
                                        op: "+".into(),
                                        expr: fixed,
                                        prefix: true,
                                    },
                                ),
                                right: span_node(
                                    n,
                                    Data::Number {
                                        value: 1.0,
                                        raw: "1".into(),
                                    },
                                ),
                            },
                        );
                        tw.undef.remove(&id);
                        tw.table.defs[id].fixed_null = false;
                        tw.table.defs[id].fixed = Some(value);
                        mark(tw, id, true);
                        true
                    } else {
                        false
                    }
                } else {
                    tw.undef.remove(&id);
                    tw.table.defs[id].fixed_null = false;
                    tw.table.defs[id].fixed = None;
                    false
                }
            } else {
                false
            };
            if !handled {
                walk(expr, tw);
            }
        }
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => {
            // terser `reduce-vars.js` `AST_SymbolRef`.
            if let Some(id) = def_of(tw, n) {
                on_ref(tw, id, n);
            }
        }
        Data::Symbol {
            kind: SymKind::Catch,
            ..
        } => {
            // terser `reduce-vars.js` `AST_SymbolCatch`: a catch binding is not fixed.
            if let Some(id) = def_of(tw, n) {
                tw.undef.remove(&id);
                tw.table.defs[id].fixed_null = false;
                tw.table.defs[id].fixed = None;
            }
        }
        // `AST_Switch` and `AST_Catch` are `AST_Block`s: `reset_block_variables`, then the
        // children (a switch branch has no reset of its own: its `let` belongs to the switch).
        Data::Switch { .. } | Data::Catch { .. } => {
            reset_block_of(n, tw);
            walk_children(n, tw);
        }
        _ => walk_children(n, tw),
    }
    tw.parents.pop();
}

/// The visitors that `walk` leaves to its caller's match, then terser's `_walk` order for every
/// node without a `def_reduce_vars` visitor.
fn walk_children(n: &N, tw: &mut Tw) {
    match &n.data {
        // terser `reduce-vars.js` `AST_Call`: the callee, then the arguments (not `_walk`'s order).
        // An optional call pushes a frame it never pops (`AST_Chain` unrolls it).
        Data::Call {
            expr,
            args,
            optional,
            ..
        } => {
            walk(expr, tw);
            if *optional {
                push(tw);
            }
            for a in args {
                walk(a, tw);
            }
        }
        // terser `reduce-vars.js` `AST_Chain`: the optional parts' frames
        // apply left to right and are all dropped when the chain is done.
        Data::Chain { expr } => {
            let depth = tw.safe.len();
            walk(expr, tw);
            tw.safe.truncate(depth);
            tw.gens.truncate(depth);
        }
        // terser `reduce-vars.js` `AST_PropAccess`: an optional access pushes
        // a frame before its property (popped at `AST_Chain`).
        Data::Dot {
            expr,
            optional: true,
            ..
        } => {
            walk(expr, tw);
            push(tw);
        }
        Data::Sub {
            expr,
            prop,
            optional: true,
        } => {
            walk(expr, tw);
            push(tw);
            walk(prop, tw);
        }
        Data::ForIn { init, object, body }
        | Data::ForOf {
            init, object, body, ..
        } => {
            reset_block_of(n, tw);
            // terser `reduce-vars.js` `AST_ForIn`: `suppress(this.init)` clears `fixed`.
            suppress(init, tw);
            walk(object, tw);
            let saved = tw.in_loop;
            tw.in_loop = tw.in_loop.saturating_add(1);
            push(tw);
            walk(body, tw);
            pop(tw);
            tw.in_loop = saved;
        }
        Data::Case { expr, body } => {
            // terser `reduce-vars.js` `AST_Case`: the test and the body are separate safe frames.
            // A `case x--` does not assign `fixed` for code after the switch.
            push(tw);
            walk(expr, tw);
            pop(tw);
            push(tw);
            for s in body {
                walk(s, tw);
            }
            pop(tw);
        }
        Data::Default { body } => {
            // terser `reduce-vars.js` `AST_Default`.
            push(tw);
            for s in body {
                walk(s, tw);
            }
            pop(tw);
        }
        // terser `reduce-vars.js` `AST_LabeledStatement`.
        Data::Labeled { body, .. } => {
            push(tw);
            walk(body, tw);
            pop(tw);
        }
        Data::Export {
            value,
            definition,
            names,
            module_name,
            ..
        } => {
            if let Some(v) = value {
                walk(v, tw);
            }
            if let Some(d) = definition {
                walk(d, tw);
            }
            // `AST_SymbolExport` is an `AST_SymbolRef`: `export { c }` is a
            // reference to `c` (its own optimizer leaves it alone).
            if let (Some(names), None) = (names, module_name) {
                for m in names {
                    let Data::NameMap { name, .. } = &m.data else {
                        continue;
                    };
                    if let Some(id) = tw.table.def_of(name) {
                        on_ref(tw, id, name);
                    }
                }
            }
        }
        _ => ast::walk_children(n, &mut |c| walk(c, tw)),
    }
}

/// terser `reduce-vars.js` `reset_def`.
fn reset_def(tw: &mut Tw, id: usize) {
    let exposed = exposed(&tw.table.defs[id], tw.env);
    let d = &mut tw.table.defs[id];
    d.assignments = 0;
    d.references.clear();
    d.clone_refs.set(0);
    d.single_use = SingleUse::No;
    d.escaped = 0;
    d.direct_access = false;
    d.recursive_refs = 0;
    d.chained = false;
    d.replaced.set(0);
    // terser `reset_def`: a funarg named `arguments` in a function that uses
    // `arguments` is not fixed. A `function arguments(){}` shares that binding.
    // terser `def.orig[0] instanceof AST_SymbolFunarg && def.scope.uses_arguments`.
    // A function declaration named `arguments` joins the implicit `arguments` parameter
    // (`orig[0]`) of a function, not of the toplevel.
    let uses_args = tw
        .table
        .scope_uses_arguments
        .get(d.scope)
        .copied()
        .unwrap_or(false);
    let funarg_args =
        (d.funarg || (d.name == "arguments" && d.is_defun && d.scope != 0)) && uses_args;
    tw.undef.remove(&id);
    let d = &mut tw.table.defs[id];
    if d.pinned || funarg_args {
        d.fixed = None;
    } else if d.is_const || !exposed {
        // terser scope.js defines a `var` with `init` null, so it resets to
        // `fixed === null` and `AST_VarDef` assigns the initializer.
        // A function expression's name a `var` redeclares has the `var`'s `init`.
        // A function declaration of the same name is `init` whichever comes
        // first (`def_function`: `if (!def.init || def.init instanceof AST_Defun)`).
        let defun_init = matches!(
            d.init.as_ref().map(|i| &i.data),
            Some(Data::Func {
                kind: FuncKind::Decl,
                ..
            })
        );
        if d.var_decl && !defun_init {
            d.fixed = None;
            d.fixed_null = true;
        } else {
            d.fixed = d.init.clone();
            d.fixed_null = false;
            if d.fixed.is_none() {
                tw.undef.insert(id);
            }
        }
        return;
    } else {
        d.fixed = None;
    }
    d.fixed_null = false;
}

/// terser `reduce-vars.js` `reset_variables`.
fn reset_variables(tw: &mut Tw, scope: usize) {
    let ids = tw.table.scope_defs.get(&scope).cloned().unwrap_or_default();
    for id in ids {
        reset_def(tw, id);
        if tw.table.defs[id].fixed_null {
            tw.null_safe
                .insert(id, (tw.safe.len() - 1, tw.gens[tw.safe.len() - 1]));
            mark(tw, id, true);
        } else if tw.table.defs[id].fixed.is_some() {
            tw.loop_ids.insert(id, tw.in_loop);
            mark(tw, id, true);
        }
    }
}

/// `reset_block_variables(compressor, this)` for a node with a block scope of its own.
fn reset_block_of(n: &N, tw: &mut Tw) {
    if let Some(&scope) = tw.table.scope_of(n).as_ref() {
        reset_block_variables(tw, scope);
    }
}

/// terser `reduce-vars.js` `reset_block_variables`.
fn reset_block_variables(tw: &mut Tw, scope: usize) {
    let ids = tw.table.scope_defs.get(&scope).cloned().unwrap_or_default();
    for id in ids {
        // terser only resets here. A `let`/`const` in a nested block is
        // `fixed === null` but not marked safe, so its initializer is not fixed.
        reset_def(tw, id);
        if !tw.table.defs[id].fixed_null && tw.table.defs[id].fixed.is_some() {
            tw.loop_ids.insert(id, tw.in_loop);
            mark(tw, id, true);
        }
    }
}

/// terser `reduce-vars.js` `push`.
fn push(tw: &mut Tw) {
    tw.safe.push(HashMap::default());
    tw.gens.push(tw.next_gen);
    tw.next_gen += 1;
}

/// terser `reduce-vars.js` `pop`.
fn pop(tw: &mut Tw) {
    tw.safe.pop();
    tw.gens.pop();
}

/// terser `reduce-vars.js` `mark`.
fn mark(tw: &mut Tw, id: usize, safe: bool) {
    if let Some(frame) = tw.safe.last_mut() {
        frame.insert(id, safe);
    }
}

fn safe_flag(tw: &Tw, id: usize) -> Option<bool> {
    for frame in tw.safe.iter().rev() {
        if let Some(v) = frame.get(&id) {
            return Some(*v);
        }
    }
    None
}

/// terser `reduce-vars.js` `safe_to_read`.
fn safe_to_read(tw: &mut Tw, id: usize) -> bool {
    if matches!(tw.table.defs[id].single_use, SingleUse::Modified) {
        return false;
    }
    if !matches!(safe_flag(tw, id), Some(true)) {
        return false;
    }
    // terser: a safe read of `fixed == null` fixes the value to `void 0`.
    let d = &mut tw.table.defs[id];
    if d.fixed_null {
        if d.funarg || d.name == "arguments" {
            return false;
        }
        let zero = Node::new(Data::Number {
            value: 0.0,
            raw: "0".into(),
        });
        d.fixed = Some(Node::new(Data::Unary {
            op: "void".into(),
            expr: zero,
            prefix: true,
        }));
        d.fixed_null = false;
    }
    true
}

/// terser `reduce-vars.js` `safe_to_assign`.
fn safe_to_assign(tw: &mut Tw, id: usize) -> bool {
    safe_to_assign_value(tw, id, false)
}

/// terser `safe_to_assign(tw, def, scope, value)` where `value` is a node (an
/// assignment's right side, a `var` initializer): a function declaration's
/// name can take it when the write is in the scope that declares the function
/// (`def.fixed.parent_scope === scope`).
fn safe_to_assign_value(tw: &mut Tw, id: usize, value_node: bool) -> bool {
    // `if (def.fixed === undefined) return true;`
    if tw.undef.contains(&id) {
        return true;
    }
    if tw.table.defs[id].fixed_null {
        if let Some((frame, gen)) = tw.null_safe.remove(&id) {
            if let Some(f) = tw.safe.get_mut(frame).filter(|_| tw.gens[frame] == gen) {
                f.insert(id, false);
            }
            return true;
        }
    }
    // terser `reduce-vars.js` `safe_to_assign`: a function or class name is not a fixed write target.
    // `const` is rejected by the caller that would overwrite `fixed`.
    // `safe_to_assign` itself still accepts the initializer (`AST_VarDef`).
    if tw.table.defs[id].is_defun && !value_node {
        return false;
    }
    let d = &tw.table.defs[id];
    if d.fixed.is_none()
        && d.init.is_none()
        && d.assignments == 0
        && d.references.is_empty()
        && !safe_flag(tw, id).unwrap_or(false)
    {
        // `fixed === undefined` in terser means the def was never reset. Treat a known def as reset.
    }
    // `HOP` is hasOwnProperty: only a mark on the current frame counts.
    // A nested function's frame does not own the outer variable's mark.
    if !tw.safe.last().is_some_and(|frame| frame.contains_key(&id)) {
        return false;
    }
    if !safe_to_read(tw, id) {
        return false;
    }
    let d = &tw.table.defs[id];
    if d.fixed.is_none() {
        return false;
    }
    if d.references.len() as u32 > d.assignments {
        return false;
    }
    if d.is_defun {
        // `def.fixed instanceof AST_Defun`: the write is in the declaring scope.
        // Once reassigned, `orig` still holds the `AST_SymbolDefun`.
        let declared_here = matches!(
            d.fixed.as_ref().map(|f| &f.data),
            Some(Data::Func {
                kind: FuncKind::Decl,
                ..
            })
        );
        let scope = d.scope;
        return declared_here && defun_scope(tw) == Some(scope);
    }
    // `def.orig.every(sym => !(sym instanceof AST_SymbolConst || ...))`.
    !d.is_const
}

/// terser `sym.scope` of a reference to a non-block declaration: the nearest
/// function or toplevel scope on the walk's stack.
fn defun_scope(tw: &Tw) -> Option<usize> {
    tw.parents
        .iter()
        .rev()
        .find(|p| matches!(p.data, Data::Func { .. } | Data::Toplevel { .. }))
        .and_then(|p| tw.table.scope_of(p).as_ref().copied())
}

/// terser `reduce-vars.js` `ref_once`.
fn ref_once(tw: &Tw, id: usize) -> bool {
    let d = &tw.table.defs[id];
    tw.env.unused
        && !d.pinned
        && d.references.len() as u32 - d.recursive_refs == 1
        && tw.loop_ids.get(&id).copied() == Some(tw.in_loop)
}

/// terser `reduce-vars.js` `AST_SymbolRef`.
fn on_ref(tw: &mut Tw, id: usize, node: &N) {
    tw.table.defs[id].references.push(node.id());
    let mut fixed_value = None;
    if (tw.table.defs[id].fixed.is_none() && !tw.table.defs[id].fixed_null) || !safe_to_read(tw, id)
    {
        tw.undef.remove(&id);
        tw.table.defs[id].fixed_null = false;
        tw.table.defs[id].fixed = None;
        tw.table.defs[id].single_use = SingleUse::No;
    } else if let Some(fixed) = tw.table.defs[id].fixed.clone() {
        fixed_value = Some(Rc::clone(&fixed));
        // terser `reduce-vars.js` `AST_SymbolRef`: a recursive lambda counts, otherwise
        // one read of an unpinned lambda, a class, or a same-scope constant is single-use.
        if is_lambda(&fixed) && is_recursive_ref(tw, id) {
            // Leave `single_use` alone. An earlier read in this walk may already be the one use.
            tw.table.defs[id].recursive_refs = tw.table.defs[id].recursive_refs.saturating_add(1);
        } else if tw.env.unused && !exposed(&tw.table.defs[id], tw.env) && ref_once(tw, id) {
            // A read of a block declaration keeps its block scope; any other read's
            // scope is the defun scope (`scope.js` `figure_out_scope`).
            let same = symbol_scope(tw.table, &tw.parents, id) == Some(tw.table.defs[id].scope)
                && !(tw.table.defs[id].block_scoped && in_unbound_block_scope(tw, 0, id));
            let yes = (is_lambda(&fixed) && !func_scope_pinned(tw.table, &fixed))
                || matches!(fixed.data, Data::Class { .. })
                || (same && const_expr_truthy(&fixed, tw.table, None));
            tw.table.defs[id].single_use = if yes { SingleUse::Yes } else { SingleUse::No };
        } else {
            tw.table.defs[id].single_use = SingleUse::No;
        }
        if is_modified(tw, node, Some(&fixed), 0, is_immutable(&fixed)) {
            if matches!(tw.table.defs[id].single_use, SingleUse::Yes) {
                tw.table.defs[id].single_use = SingleUse::Modified;
            } else {
                tw.undef.remove(&id);
                tw.table.defs[id].fixed_null = false;
                tw.table.defs[id].fixed = None;
            }
        }
    }
    // terser `reduce-vars.js` `mark_escaped`, called for every reference.
    mark_escaped(tw, id, node, fixed_value, 0, 1, ref_scope(tw, 0));
}

/// terser `reduce-vars.js` `mark_escaped`.
///
/// `scope` is the reference's scope, passed through every recursive step and
/// used only by `is_constant_expression`. Depth greater than 1 is how many
/// property reads happen before the value escapes. Transparent parents
/// (array, `&&`, object value, property read) recurse and then fall through,
/// so a value use still sets `direct_access`.
fn mark_escaped(
    tw: &mut Tw,
    id: usize,
    node: &N,
    value: Option<N>,
    level: usize,
    depth: u32,
    scope: Option<usize>,
) {
    if let Some(v) = &value {
        if is_constant_value(v) || matches!(v.data, Data::Class { stmt: false, .. }) {
            return;
        }
    }
    let Some(parent) = parent_at(tw, level).map(Rc::clone) else {
        if level == 0 {
            tw.table.defs[id].direct_access = true;
        }
        return;
    };
    let node_ptr = syms::ptr(node);
    let def_scope = tw.table.defs[id].scope;
    let escapes = match &parent.data {
        Data::Assign {
            op, right, logical, ..
        } if (*logical || op == "=") && syms::ptr(right) == node_ptr => true,
        Data::Call { expr, is_new, .. } if *is_new || syms::ptr(expr) != node_ptr => true,
        Data::Return { value: Some(v) } | Data::Throw { value: v }
            if syms::ptr(v) == node_ptr && node_scope_differs(tw, node, level, def_scope) =>
        {
            true
        }
        Data::Yield { expr: Some(v), .. }
            if syms::ptr(v) == node_ptr && node_scope_differs(tw, node, level, def_scope) =>
        {
            true
        }
        Data::VarDef { value: Some(v), .. } if syms::ptr(v) == node_ptr => true,
        _ => false,
    };
    if escapes {
        set_escaped(tw, id, value.as_ref(), depth, scope);
        return;
    }
    let mut held = false;
    if matches!(
        parent.data,
        Data::Array { .. } | Data::Await { .. } | Data::Spread { .. }
    ) || matches!(&parent.data, Data::Binary { op, .. } if matches!(op.as_str(), "&&" | "||" | "??"))
        || matches!(&parent.data, Data::Cond { cond, .. } if syms::ptr(cond) != node_ptr)
        || matches!(&parent.data, Data::Seq { exprs } if exprs.last().is_some_and(|e| syms::ptr(e) == node_ptr))
    {
        mark_escaped(
            tw,
            id,
            &parent,
            Some(Rc::clone(&parent)),
            level + 1,
            depth,
            scope,
        );
    } else if matches!(&parent.data, Data::Prop { value: v, .. } if syms::ptr(v) == node_ptr) {
        if let Some(obj) = parent_at(tw, level + 1).map(Rc::clone) {
            mark_escaped(tw, id, &obj, Some(Rc::clone(&obj)), level + 2, depth, scope);
        }
    } else if let Some(next) = prop_read(tw, &parent, node_ptr, value.as_ref()) {
        let (found, next_value) = next;
        mark_escaped(tw, id, &parent, next_value, level + 1, depth + 1, scope);
        if found {
            held = true;
        }
    }
    if held || level > 0 {
        return;
    }
    if let Data::Seq { exprs } = &parent.data {
        if exprs.last().is_some_and(|e| syms::ptr(e) != node_ptr) {
            return;
        }
    }
    if matches!(parent.data, Data::Simple { .. }) {
        return;
    }
    tw.table.defs[id].direct_access = true;
}

/// A symbol has a scope. Other nodes do not, so `node.scope !== d.scope` is true.
fn node_scope_differs(tw: &Tw, node: &N, level: usize, def_scope: usize) -> bool {
    if matches!(node.data, Data::Symbol { .. }) {
        ref_scope(tw, level) != Some(def_scope)
    } else {
        true
    }
}

fn set_escaped(tw: &mut Tw, id: usize, value: Option<&N>, mut depth: u32, scope: Option<usize>) {
    // terser `reduce-vars.js` `mark_escaped`: depth past 1 only stays when the
    // value is a constant expression. Otherwise the escape is immediate.
    if depth > 1 && !value.is_some_and(|v| const_expr_truthy(v, tw.table, scope)) {
        depth = 1;
    }
    let escaped = tw.table.defs[id].escaped;
    if escaped == 0 || escaped > depth {
        tw.table.defs[id].escaped = depth;
    }
}

/// Immediate parent is level 0. The node being walked is the last stack entry.
fn parent_at<'a>(tw: &'a Tw<'_>, level: usize) -> Option<&'a N> {
    let len = tw.parents.len();
    let index = len.checked_sub(2 + level)?;
    tw.parents.get(index)
}

/// terser `scope.js` `is_block_scope`: a loop (`AST_IterationStatement`) and a switch body
/// (`AST_Switch`, not its expression) are block scopes, so a symbol there has that scope.
/// The binder has no scope for them; true when one lies between the symbol and `ref_scope`.
/// A `let` / `const` in a `for` head belongs to that loop's scope, so it is not crossed for `id`.
fn in_unbound_block_scope(tw: &Tw, level: usize, id: usize) -> bool {
    let Some(start) = tw.parents.len().checked_sub(1 + level) else {
        return false;
    };
    for i in (1..=start).rev() {
        let (child, parent) = (&tw.parents[i], &tw.parents[i - 1]);
        if tw.table.scope_of(child).is_some() {
            return false;
        }
        match &parent.data {
            Data::For { init, .. } => {
                return !init
                    .as_ref()
                    .is_some_and(|init| declares_lexical(tw.table, init, id))
            }
            Data::ForIn { init, .. } | Data::ForOf { init, .. } => {
                return !declares_lexical(tw.table, init, id)
            }
            Data::While { .. } | Data::Do { .. } => return true,
            Data::Switch { expr, .. } if syms::ptr(expr) != syms::ptr(child) => return true,
            _ => {}
        }
    }
    false
}

fn declares_lexical(table: &SymTable, init: &N, id: usize) -> bool {
    let Data::Defs { kind, defs, .. } = &init.data else {
        return false;
    };
    !matches!(kind, ast::DefKind::Var)
        && defs
            .iter()
            .any(|d| matches!(&d.data, Data::VarDef { name, .. } if table.def_of(name) == Some(id)))
}

fn ref_scope(tw: &Tw, level: usize) -> Option<usize> {
    let len = tw.parents.len();
    let start = len.checked_sub(1 + level)?;
    for parent in tw.parents[..=start].iter().rev() {
        if let Some(&id) = tw.table.scope_of(parent).as_ref() {
            return Some(id);
        }
    }
    None
}

/// terser `evaluate.js` `AST_Node#is_constant`: a literal (a regular expression is not one), or a
/// `! ~ - + void` of a constant (`AST_Constant` here includes a regular expression).
fn is_constant_value(n: &N) -> bool {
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
        } if matches!(op.as_str(), "!" | "~" | "-" | "+" | "void") => {
            matches!(expr.data, Data::RegExp { .. }) || is_constant_value(expr)
        }
        _ => false,
    }
}

/// terser `read_property`'s `get_simple_key(key)`, then `"" + key` (`String(key)`).
fn const_key(n: &N) -> Option<String> {
    crate::hoist::sub_key(n)
}

/// terser `common.js` `read_property`. A symbol value is replaced by its `fixed` once.
fn read_property(tw: &Tw, obj: &N, key: &str, numeric: bool) -> Option<N> {
    let obj = chase_fixed(tw, obj);
    match &obj.data {
        Data::Array { elements } => {
            if key == "length" {
                return Some(num_node(elements.len() as f64));
            }
            if !numeric {
                return None;
            }
            let i = key.parse::<usize>().ok()?;
            let el = elements.get(i)?;
            if matches!(el.data, Data::Hole) {
                return None;
            }
            Some(chase_fixed(tw, el))
        }
        Data::Object { props } => {
            let mut found = None;
            for prop in props.iter().rev() {
                let Data::Prop {
                    method: None,
                    key: Key::Static { name, .. },
                    value,
                    ..
                } = &prop.data
                else {
                    return None;
                };
                if found.is_none() && name == key {
                    found = Some(Rc::clone(value));
                }
            }
            found.map(|v| chase_fixed(tw, &v))
        }
        _ => None,
    }
}

/// `Some((found, value))` when `parent` reads a property of `node`.
/// Missing properties still walk (`found` is false) so depth can escape.
fn prop_read(tw: &Tw, parent: &N, node_ptr: usize, value: Option<&N>) -> Option<(bool, Option<N>)> {
    match &parent.data {
        Data::Dot { expr, prop, .. } if syms::ptr(expr) == node_ptr => {
            let next = value.and_then(|v| read_property(tw, v, prop, false));
            let found = next.is_some();
            Some((found, next))
        }
        Data::Sub { expr, prop, .. } if syms::ptr(expr) == node_ptr => {
            let numeric = matches!(prop.data, Data::Number { .. });
            let next = const_key(prop)
                .and_then(|key| value.and_then(|v| read_property(tw, v, &key, numeric)));
            let found = next.is_some();
            Some((found, next))
        }
        _ => None,
    }
}

/// terser `lib/compress/inference.js` `is_lhs` for a reference sitting on an assignment or update.
/// terser `inference.js` `is_modified`. `level` 0 is the reference's parent.
fn is_modified(tw: &Tw, node: &N, value: Option<&N>, level: usize, immutable: bool) -> bool {
    let Some(parent) = parent_at(tw, level) else {
        return false;
    };
    let np = syms::ptr(node);
    // `is_lhs`
    match &parent.data {
        Data::Unary { op, expr, .. }
            if matches!(op.as_str(), "++" | "--" | "delete") && syms::ptr(expr) == np =>
        {
            return true
        }
        Data::Assign { left, .. } if syms::ptr(left) == np => return true,
        Data::ForIn { init, .. } | Data::ForOf { init, .. } if syms::ptr(init) == np => {
            return true
        }
        _ => {}
    }
    if !immutable {
        if let Data::Call { expr, is_new, .. } = &parent.data {
            if syms::ptr(expr) == np {
                let arrow = value.is_some_and(|v| {
                    matches!(
                        v.data,
                        Data::Func {
                            kind: FuncKind::Arrow,
                            ..
                        }
                    )
                });
                let class = value.is_some_and(|v| matches!(v.data, Data::Class { .. }));
                let pure = crate::call::pure_effects(parent).is_some();
                let function = value.is_some_and(|v| {
                    matches!(
                        v.data,
                        Data::Func {
                            kind: FuncKind::Expr,
                            ..
                        }
                    )
                });
                if !arrow
                    && !class
                    && !pure
                    && (!function || (!*is_new && value.is_some_and(crate::eval::contains_this)))
                {
                    return true;
                }
            }
        }
    }
    match &parent.data {
        Data::Array { .. } => {
            let parent = Rc::clone(parent);
            is_modified(tw, &parent, Some(&parent), level + 1, false)
        }
        Data::Prop { value: v, .. } if syms::ptr(v) == np => {
            let Some(obj) = parent_at(tw, level + 1).map(Rc::clone) else {
                return false;
            };
            is_modified(tw, &obj, Some(&obj), level + 2, false)
        }
        Data::Dot { expr, prop, .. } if syms::ptr(expr) == np => {
            if immutable {
                return false;
            }
            let parent = Rc::clone(parent);
            let read = value.and_then(|v| read_prop_lit(v, &PropKey::Name(prop.clone())));
            is_modified(tw, &parent, read.as_ref(), level + 1, false)
        }
        Data::Sub { expr, prop, .. } if syms::ptr(expr) == np => {
            if immutable {
                return false;
            }
            let parent = Rc::clone(parent);
            let key = match &prop.data {
                Data::String { value, .. } => Some(PropKey::Name(value.clone())),
                Data::Number { value, .. } => Some(PropKey::Index(*value)),
                _ => None,
            };
            let read = value.zip(key).and_then(|(v, k)| read_prop_lit(v, &k));
            is_modified(tw, &parent, read.as_ref(), level + 1, false)
        }
        _ => false,
    }
}

enum PropKey {
    Name(String),
    Index(f64),
}

/// terser `common.js` `read_property` on an array or object literal.
fn read_prop_lit(obj: &N, key: &PropKey) -> Option<N> {
    match (&obj.data, key) {
        (Data::Array { elements }, PropKey::Index(i)) if i.fract() == 0.0 && *i >= 0.0 => {
            elements.get(*i as usize).cloned()
        }
        (Data::Array { elements }, PropKey::Name(n)) => n
            .parse::<usize>()
            .ok()
            .and_then(|i| elements.get(i).cloned()),
        (Data::Object { props }, _) => {
            let want = match key {
                PropKey::Name(n) => n.clone(),
                PropKey::Index(i) => crate::eval::js_num_tostring(*i),
            };
            let mut found = None;
            for p in props.iter().rev() {
                match &p.data {
                    Data::Prop {
                        key: Key::Static { name, .. },
                        value,
                        method: None,
                        ..
                    } if *name == want => {
                        found = Some(Rc::clone(value));
                        break;
                    }
                    Data::Prop {
                        key: Key::Static { .. },
                        method: None,
                        ..
                    } => {}
                    _ => return None,
                }
            }
            found
        }
        _ => None,
    }
}

/// terser `reduce-vars.js` `is_immutable`.
fn is_immutable(v: &N) -> bool {
    is_constant_value(v) || matches!(v.data, Data::Func { .. } | Data::This)
}

/// terser `lib/compress/inference.js` `is_constant_expression` for constants, unary, and binary.
fn is_constant_expr(n: &N) -> bool {
    match &n.data {
        Data::Number { .. } | Data::String { .. } | Data::True | Data::False | Data::Null => true,
        Data::Unary { expr, .. } => is_constant_expr(expr),
        Data::Binary { left, right, .. } => is_constant_expr(left) && is_constant_expr(right),
        _ => false,
    }
}

fn is_literal(n: &N) -> bool {
    matches!(
        n.data,
        Data::Number { .. } | Data::String { .. } | Data::True | Data::False | Data::Null
    )
}

/// terser `lib/compress/inference.js` `has_side_effects` for the nodes a fixed value can be.
fn has_side_effects(n: &N) -> bool {
    match &n.data {
        // `AST_Constant` (a regexp and a bigint included) and `this`.
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::RegExp { .. }
        | Data::Infinity => false,
        Data::True | Data::False | Data::Null | Data::This => false,
        Data::Unary { op, expr, .. } => {
            matches!(op.as_str(), "delete" | "++" | "--") || has_side_effects(expr)
        }
        Data::Binary { left, right, .. } => has_side_effects(left) || has_side_effects(right),
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => false,
        Data::Hole => false,
        Data::Array { elements } => elements
            .iter()
            .any(|e| matches!(e.data, Data::Spread { .. }) || has_side_effects(e)),
        // `AST_ObjectKeyVal`: the computed key and the value; a method or accessor:
        // the computed key only.
        Data::Object { props } => props.iter().any(|p| match &p.data {
            Data::Prop {
                key, value, method, ..
            } => {
                matches!(key, Key::Computed(k) if has_side_effects(k))
                    || (method.is_none() && has_side_effects(value))
            }
            _ => true,
        }),
        // `AST_Lambda`.
        Data::Func { .. } => false,
        _ => true,
    }
}

/// terser `lib/compress/inference.js` `may_throw` for literals.
fn may_throw(n: &N) -> bool {
    match &n.data {
        Data::Array { elements } => elements
            .iter()
            .any(|e| matches!(e.data, Data::Spread { .. }) || may_throw(e)),
        Data::Object { props } => props.iter().any(|p| match &p.data {
            Data::Prop {
                key, value, method, ..
            } => {
                matches!(key, Key::Computed(k) if may_throw(k))
                    || (method.is_none() && may_throw(value))
            }
            _ => true,
        }),
        Data::Func { .. } => false,
        Data::Hole | Data::BigInt { .. } | Data::RegExp { .. } | Data::Infinity => false,
        _ => !is_literal(n) && !matches!(n.data, Data::Unary { .. } | Data::Binary { .. }),
    }
}

/// terser `lib/compress/index.js` `Compressor.exposed`.
fn exposed(def: &SymbolDef, env: &Env) -> bool {
    if def.exported {
        return true;
    }
    if !def.global {
        return false;
    }
    if def.is_defun {
        !env.toplevel_funcs
    } else {
        !env.toplevel_vars
    }
}

/// terser `reduce-vars.js` `suppress`: every symbol under `node` loses `fixed`.
fn suppress(n: &N, tw: &mut Tw) {
    match &n.data {
        Data::Symbol { .. } => {
            if let Some(id) = def_of(tw, n) {
                tw.undef.remove(&id);
                tw.table.defs[id].fixed_null = false;
                tw.table.defs[id].fixed = None;
                if matches!(
                    n.data,
                    Data::Symbol {
                        kind: SymKind::Ref,
                        ..
                    }
                ) {
                    tw.table.defs[id].references.push(n.id());
                }
            }
        }
        Data::Defs { defs, .. } => {
            for def in defs {
                suppress(def, tw);
            }
        }
        Data::VarDef { name, .. } => suppress(name, tw),
        // terser walks every symbol under the node (destructuring patterns,
        // defaults, property values) with its `walk(node, cb)` helper.
        _ => ast::transform_children(n, &mut |c| suppress(c, tw)),
    }
}

/// terser `reduce-vars.js` `handle_defined_after_hoist`: a hoisted function can
/// run before a `var` initializer it reads (directly or through other function
/// declarations), so such a variable is not fixed.
fn handle_defined_after_hoist(parent: &N, tw: &mut Tw) {
    let Some(parent_scope) = tw.table.scope_of(parent) else {
        return;
    };
    // `walk(parent, ...)`: function declarations, not inside other scopes or
    // expression statements.
    fn collect(n: &N, top: bool, out: &mut Vec<N>) {
        if !top {
            match &n.data {
                Data::Func {
                    kind: FuncKind::Decl,
                    ..
                } => {
                    out.push(Rc::clone(n));
                    return;
                }
                Data::Func { .. }
                | Data::Class { .. }
                | Data::StaticBlock { .. }
                | Data::Toplevel { .. }
                | Data::Simple { .. } => return,
                _ => {}
            }
        }
        ast::transform_children(n, &mut |c| collect(c, false, out));
    }
    let mut defuns = Vec::new();
    collect(parent, true, &mut defuns);
    let mut defun_deps: HashMap<usize, Vec<usize>> = HashMap::default();
    let mut deps: Vec<(usize, Vec<usize>)> = Vec::new();
    // Position of each function in `deps`.
    let mut dep_at: HashMap<usize, usize> = HashMap::default();
    let mut symbols_of_interest: FxSet<usize> = FxSet::default();
    let mut defuns_of_interest: FxSet<usize> = FxSet::default();
    for defun in &defuns {
        let Data::Func {
            name: Some(fname), ..
        } = &defun.data
        else {
            continue;
        };
        let Some(fname_def) = tw.table.def_of(fname) else {
            continue;
        };
        // `defun.enclosed`: definitions read inside the function and declared
        // outside it (in `parent`'s function scope, after the filter below).
        let mut enclosed: Vec<usize> = Vec::new();
        let mut seen: FxSet<usize> = FxSet::default();
        // Every reference in the function, in `ast::walk` order.
        fn refs(c: &N, table: &SymTable, seen: &mut FxSet<usize>, enclosed: &mut Vec<usize>) {
            if let Data::Symbol { kind, .. } = &c.data {
                if matches!(kind, SymKind::Ref) {
                    if let Some(id) = table.def_of(c) {
                        if seen.insert(id) {
                            enclosed.push(id);
                        }
                    }
                }
                return;
            }
            ast::walk_children(c, &mut |k| refs(k, table, seen, enclosed));
        }
        refs(defun, tw.table, &mut seen, &mut enclosed);
        let mut enclosing_defs = Vec::new();
        for id in enclosed {
            let d = &tw.table.defs[id];
            let fixed_false = d.fixed.is_none() && !d.fixed_null && !tw.undef.contains(&id);
            if fixed_false
                || id == fname_def
                || tw.table.fn_of.get(d.scope).copied() != Some(parent_scope)
            {
                continue;
            }
            symbols_of_interest.insert(id);
            // A reference to another function declaration.
            if d.assignments == 0 && d.orig_count == 1 && d.is_defun {
                defuns_of_interest.insert(id);
                defuns_of_interest.insert(fname_def);
                symbols_of_interest.insert(fname_def);
                defun_deps.entry(fname_def).or_default().push(id);
                continue;
            }
            enclosing_defs.push(id);
        }
        if !enclosing_defs.is_empty() {
            match dep_at.get(&fname_def) {
                Some(&at) => deps[at].1 = enclosing_defs,
                None => {
                    dep_at.insert(fname_def, deps.len());
                    deps.push((fname_def, enclosing_defs));
                }
            }
            defuns_of_interest.insert(fname_def);
            symbols_of_interest.insert(fname_def);
        }
    }
    if deps.is_empty() {
        return;
    }
    // `walk_parent`: symbols in AST order, last writes of the symbols of
    // interest and first (non-recursive) reads of the functions of interest.
    struct Order<'a> {
        table: &'a SymTable,
        symbols: &'a FxSet<usize>,
        defuns: &'a FxSet<usize>,
        index: usize,
        first_read: Vec<(usize, usize)>,
        /// Position of each function in `first_read`.
        read_at: HashMap<usize, usize>,
        last_write: HashMap<usize, usize>,
    }
    fn visit(n: &N, parent: Option<&N>, o: &mut Order) {
        if let Data::Symbol { kind, .. } = &n.data {
            if let Some(id) = o.table.def_of(n) {
                o.index += 1;
                if o.symbols.contains(&id) {
                    let decl = matches!(
                        kind,
                        SymKind::Var
                            | SymKind::Let
                            | SymKind::Const
                            | SymKind::Using
                            | SymKind::Funarg
                            | SymKind::Defun
                            | SymKind::Lambda
                            | SymKind::Class
                            | SymKind::DefClass
                            | SymKind::Catch
                            | SymKind::Import
                    );
                    if decl || parent.is_some_and(|p| is_lhs(n, p)) {
                        o.last_write.insert(id, o.index);
                    }
                }
                // terser `!is_recursive_ref(walk_info, id)` passes the id where the definition
                // belongs, so it is always true: the function's own name, and a read inside
                // it, count as its first read.
                if o.defuns.contains(&id) && !o.read_at.contains_key(&id) {
                    o.read_at.insert(id, o.first_read.len());
                    o.first_read.push((id, o.index));
                }
            }
            // A symbol has no children.
            return;
        }
        ast::transform_children(n, &mut |c| visit(c, Some(n), o));
    }
    let mut order = Order {
        table: tw.table,
        symbols: &symbols_of_interest,
        defuns: &defuns_of_interest,
        index: 1,
        first_read: Vec::new(),
        read_at: HashMap::default(),
        last_write: HashMap::default(),
    };
    visit(parent, None, &mut order);
    let Order {
        mut first_read,
        mut read_at,
        last_write,
        ..
    } = order;
    // Move each function's first read as early as the reads of the functions
    // that call it (a `Map` iterated while it grows).
    let mut i = 0;
    while i < first_read.len() {
        let (defun, defun_first_read) = first_read[i];
        let Some(first) = defun_deps.get(&defun) else {
            i += 1;
            continue;
        };
        let mut queue: Vec<usize> = Vec::new();
        let mut queued: FxSet<usize> = FxSet::default();
        for &d in first {
            if queued.insert(d) {
                queue.push(d);
            }
        }
        let mut q = 0;
        while q < queue.len() {
            let enclosed_defun = queue[q];
            q += 1;
            if let Some(&p) = read_at.get(&enclosed_defun) {
                if first_read[p].1 < defun_first_read {
                    continue;
                }
                first_read[p].1 = defun_first_read;
            } else {
                read_at.insert(enclosed_defun, first_read.len());
                first_read.push((enclosed_defun, defun_first_read));
            }
            for &d in defun_deps.get(&enclosed_defun).into_iter().flatten() {
                if queued.insert(d) {
                    queue.push(d);
                }
            }
        }
        i += 1;
    }
    for (defun, defs) in deps {
        let Some(&(_, defun_first_read)) = read_at.get(&defun).map(|&p| &first_read[p]) else {
            continue;
        };
        for id in defs {
            let d = &mut tw.table.defs[id];
            if d.fixed.is_none() && !d.fixed_null && !tw.undef.contains(&id) {
                continue;
            }
            let last_write = last_write.get(&id).copied().unwrap_or(0);
            if defun_first_read < last_write {
                d.fixed_null = false;
                d.fixed = None;
                tw.undef.remove(&id);
            }
        }
    }
}

/// terser `inference.js` `is_lhs`.
fn is_lhs(node: &N, parent: &N) -> bool {
    match &parent.data {
        Data::Unary { op, .. } => matches!(op.as_str(), "delete" | "++" | "--"),
        Data::Assign { left, .. } => Rc::ptr_eq(left, node),
        Data::ForIn { init, .. } | Data::ForOf { init, .. } => Rc::ptr_eq(init, node),
        _ => false,
    }
}

fn sym_str(n: &N) -> Option<String> {
    match &n.data {
        Data::Symbol { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// terser `common.js` `has_break_or_continue(loop)` (no parent): a `break` or `continue`
/// in the body whose `loopcontrol_target` is the loop, outside nested scopes.
fn has_break_or_continue(lp: &N) -> bool {
    fn rec(n: &N, stack: &mut Vec<N>, lp: &N) -> bool {
        match &n.data {
            Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. } => return false,
            Data::Break { .. } | Data::Continue { .. } => {
                return crate::loops::loop_target(n, stack).is_some_and(|t| t.id() == lp.id());
            }
            _ => {}
        }
        stack.push(Rc::clone(n));
        let mut found = false;
        ast::walk_children(n, &mut |c| {
            if !found {
                found = rec(c, stack, lp);
            }
        });
        stack.pop();
        found
    }
    let body = match &lp.data {
        Data::Do { body, .. } | Data::For { body, .. } | Data::While { body, .. } => body,
        _ => return false,
    };
    rec(body, &mut vec![Rc::clone(lp)], lp)
}

fn def_of(tw: &Tw, n: &N) -> Option<usize> {
    tw.table.def_of(n)
}

fn sym_ref(n: &N) -> Option<()> {
    match &n.data {
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => Some(()),
        _ => None,
    }
}

/// terser `lib/compress/reduce-vars.js` `mark_lambda`.
///
/// An anonymous IIFE's parameters become fixed to the call arguments so the
/// body can inline them: `(function(a){ return a })(1)`.
fn bind_iife_params(tw: &mut Tw, func: &N) {
    let Data::Func {
        kind,
        name,
        args,
        body,
        ..
    } = &func.data
    else {
        return;
    };
    if name.is_some() || matches!(kind, FuncKind::Decl) {
        return;
    }
    // `this.uses_arguments`: the scope analysis's flag (the nested arrows count, dead code
    // already gone does not matter), the body as written when the function is new.
    let uses_args = match tw.table.scope_of(func) {
        Some(s) => {
            !matches!(kind, FuncKind::Arrow)
                && tw
                    .table
                    .scope_uses_arguments
                    .get(s)
                    .copied()
                    .unwrap_or(false)
        }
        None => uses_arguments(kind, body),
    };
    if func_scope_pinned(tw.table, func) || uses_args {
        return;
    }
    let Some(parent) = tw.parents.iter().rev().nth(1).cloned() else {
        return;
    };
    let Data::Call {
        expr,
        args: call_args,
        ..
    } = &parent.data
    else {
        return;
    };
    if !Rc::ptr_eq(expr, func)
        || call_args
            .iter()
            .any(|a| matches!(a.data, Data::Spread { .. }))
    {
        return;
    }
    if args.iter().any(|a| {
        !matches!(
            a.data,
            Data::Symbol {
                kind: SymKind::Funarg,
                ..
            }
        )
    }) {
        return;
    }
    for (i, arg) in args.iter().enumerate() {
        let Some(id) = def_of(tw, arg) else { continue };
        if tw.table.defs[id].orig_count > 1 {
            continue;
        }
        // `d.fixed === undefined`, else `d.fixed = false`.
        if !tw.undef.contains(&id) {
            tw.undef.remove(&id);
            tw.table.defs[id].fixed_null = false;
            tw.table.defs[id].fixed = None;
            continue;
        }
        let value = call_args.get(i).cloned().unwrap_or_else(|| void0(func));
        tw.undef.remove(&id);
        tw.table.defs[id].fixed_null = false;
        tw.table.defs[id].fixed = Some(value);
        tw.loop_ids.insert(id, tw.in_loop);
        mark(tw, id, true);
    }
}

fn uses_arguments(kind: &FuncKind, body: &[N]) -> bool {
    if matches!(kind, FuncKind::Arrow) {
        return false;
    }
    body.iter().any(mentions_arguments)
}

fn mentions_arguments(n: &N) -> bool {
    match &n.data {
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } if name == "arguments" => true,
        Data::Func {
            kind: FuncKind::Arrow,
            args,
            body,
            ..
        } => args.iter().any(mentions_arguments) || body.iter().any(mentions_arguments),
        Data::Func { .. } => false,
        _ => {
            let mut hit = false;
            ast::walk_children(n, &mut |c| hit = hit || mentions_arguments(c));
            hit
        }
    }
}

fn is_lambda(n: &N) -> bool {
    matches!(n.data, Data::Func { .. })
}

fn is_lambda_or_class(n: &N) -> bool {
    matches!(n.data, Data::Func { .. } | Data::Class { .. })
}

fn func_name(n: &N) -> Option<String> {
    match &n.data {
        Data::Func {
            name: Some(name), ..
        }
        | Data::Class {
            name: Some(name), ..
        } => sym_str(name),
        _ => None,
    }
}

fn func_scope_pinned(table: &SymTable, func: &N) -> bool {
    // A direct `eval` or `with` inside pins the function (`uses_eval`).
    fn pins(n: &N, top: bool) -> bool {
        match &n.data {
            Data::With { .. } => true,
            Data::Call { expr, .. } if matches!(&expr.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval") => {
                true
            }
            Data::Func { .. } if !top => false,
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || pins(c, false));
                hit
            }
        }
    }
    if pins(func, true) {
        return true;
    }
    table
        .scope_of(func)
        .as_ref()
        .copied()
        .and_then(|s| table.scope_pinned.get(s).copied())
        .unwrap_or(false)
}

/// terser `lib/compress/common.js` `is_recursive_ref`.
fn is_recursive_ref(tw: &Tw, id: usize) -> bool {
    is_recursive_at(tw.table, &tw.parents, id)
}

fn is_recursive_at(table: &SymTable, parents: &[N], id: usize) -> bool {
    let name = table.defs[id].name.clone();
    parents
        .iter()
        .rev()
        .skip(1)
        .any(|parent| name_defines(table, parent, id, &name))
}

fn name_defines(table: &SymTable, node: &N, id: usize, name: &str) -> bool {
    let named = match &node.data {
        Data::Func { name: Some(n), .. } | Data::Class { name: Some(n), .. } => n,
        _ => return false,
    };
    if sym_str(named).as_deref() != Some(name) {
        return false;
    }
    if table.def_of(named) == Some(id) {
        return true;
    }
    match table.scope_of(node).as_ref().copied() {
        Some(scope) => scope == table.defs[id].scope,
        // A function expression built from the declaration (`expr_value`):
        // terser points its recursive refs at the new lambda name.
        None => matches!(
            named.data,
            Data::Symbol {
                kind: SymKind::Lambda,
                ..
            }
        ),
    }
}

/// terser `self.scope` of reference `n` to `id`: the scope it was bound in, which an
/// optimizer that moves the reference (a flatten, a collapse) does not change, lifted
/// out of block scopes as `symbol_scope` does. Without a bound scope, `symbol_scope`.
fn self_scope(table: &SymTable, parents: &[N], n: &N, id: usize) -> Option<usize> {
    let Some(mut s) = table.ref_scope_of(n) else {
        return symbol_scope(table, parents, id);
    };
    if !block_decl(&table.defs[id]) {
        while table.fn_of.get(s).is_some_and(|&f| f != s) && !table.class_scopes.contains(&s) {
            match table.scope_parent.get(s).copied().flatten() {
                Some(p) => s = p,
                None => break,
            }
        }
    }
    Some(s)
}

/// terser `compressor.find_scope()`: the nearest scope, block scopes included.
fn nearest_scope(table: &SymTable, parents: &[N]) -> Option<usize> {
    // The root is scope 0. `hoist` may have rebuilt the toplevel node, so its
    // pointer is not in `node_scope`.
    parents
        .iter()
        .rev()
        .skip(1)
        .find_map(|n| table.scope_of(n))
        .or(Some(0))
}

/// terser `AST_SymbolRef.scope` of the reference at the end of `parents` to `id`: the
/// nearest scope, moved out of block scopes to the defun scope unless the name is a
/// block declaration (`figure_out_scope`: `let`, `const`, `using`, a class
/// declaration or a catch parameter).
fn symbol_scope(table: &SymTable, parents: &[N], id: usize) -> Option<usize> {
    let block_decl = block_decl(&table.defs[id]);
    for n in parents.iter().rev().skip(1) {
        let Some(scope) = table.scope_of(n) else {
            continue;
        };
        if block_decl
            || matches!(
                n.data,
                Data::Func { .. } | Data::Class { .. } | Data::Toplevel { .. }
            )
        {
            return Some(scope);
        }
    }
    // The root is scope 0. `hoist` may have rebuilt the toplevel node, so its
    // pointer is not in `node_scope`.
    Some(0)
}

/// A name `figure_out_scope` leaves in its block scope.
fn block_decl(def: &SymbolDef) -> bool {
    def.block_scoped
        || def.lexical
        || matches!(
            def.init.as_ref().map(|i| &i.data),
            Some(Data::Class { stmt: true, .. })
        )
}

/// terser `lib/compress/inline.js` `inline_into_symbolref` lambda and class checks.
fn lambda_inline_ok(table: &SymTable, at: &At, id: usize, fixed: &N, sym: &N) -> bool {
    if retain_top(table, at, fixed) {
        return false;
    }
    let (def_scope, escaped, funarg) = {
        let def = &table.defs[id];
        (def.scope, def.escaped, def.funarg)
    };
    let sym_scope = self_scope(table, at.parents, sym, id);
    let cross = sym_scope != Some(def_scope);
    if cross
        && (escaped == 1
            || scope_is_inlined(table, fixed)
            || within_array_or_object(at.parents)
            || !at.reduce_funcs)
    {
        return false;
    }
    if is_recursive_at(table, at.parents, id) {
        return false;
    }
    if cross || funarg {
        let result = const_expr(fixed, table, sym_scope);
        if matches!(result, CExpr::Free) {
            mark_inlined(table, sym_scope, at.parents);
        }
        return !matches!(result, CExpr::No);
    }
    true
}

/// terser `common.js` `retain_top_func`: `TOP` is on a defun of the toplevel body.
fn retain_top(table: &SymTable, at: &At, func: &N) -> bool {
    let Some(keep) = at.top_retain else {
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
    table.def_of(name).is_some_and(|id| table.defs[id].global)
        && sym_str(name).is_some_and(|n| keep.retains(&n))
}

fn scope_is_inlined(table: &SymTable, func: &N) -> bool {
    table
        .scope_of(func)
        .as_ref()
        .copied()
        .is_some_and(|s| node_is_inlined(table, s, func))
}

/// terser `has_flag(fn, INLINED)`: the flag is on the nodes `mark_inlined` reached, not on
/// a later copy of them (which shares the scope index here).
fn node_is_inlined(table: &SymTable, scope: usize, func: &N) -> bool {
    if !table.inlined_scopes.borrow().contains(&scope) {
        return false;
    }
    match table.inlined_nodes.borrow().get(&scope) {
        Some(ids) if !ids.is_empty() => ids.contains(&func.id()),
        _ => true,
    }
}

fn mark_inlined(table: &SymTable, mut scope: Option<usize>, parents: &[N]) {
    let mut flagged = table.inlined_scopes.borrow_mut();
    let mut nodes = table.inlined_nodes.borrow_mut();
    while let Some(id) = scope {
        if id != 0 && table.fn_of.get(id).copied() == Some(id) {
            flagged.insert(id);
            let list = nodes.entry(id).or_default();
            for p in parents
                .iter()
                .filter(|p| matches!(p.data, Data::Func { .. }) && table.scope_of(p) == Some(id))
            {
                if !list.contains(&p.id()) {
                    list.push(p.id());
                }
            }
        }
        scope = table.scope_parent.get(id).copied().flatten();
    }
}

fn within_array_or_object(parents: &[N]) -> bool {
    for node in parents.iter().rev().skip(1) {
        if is_statement(&node.data) {
            return false;
        }
        if matches!(
            node.data,
            Data::Array { .. } | Data::Object { .. } | Data::Prop { .. }
        ) {
            return true;
        }
    }
    false
}

fn is_statement(data: &Data) -> bool {
    matches!(
        data,
        Data::Simple { .. }
            | Data::If { .. }
            | Data::Return { .. }
            | Data::Throw { .. }
            | Data::Defs { .. }
            | Data::Func {
                kind: FuncKind::Decl,
                ..
            }
            | Data::Block { .. }
            | Data::Toplevel { .. }
            | Data::For { .. }
            | Data::While { .. }
            | Data::Do { .. }
            | Data::Switch { .. }
            | Data::Try { .. }
            | Data::Labeled { .. }
            | Data::Break { .. }
            | Data::Continue { .. }
            | Data::Empty
            | Data::Debugger
            | Data::Class { stmt: true, .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::With { .. }
            | Data::Catch { .. }
            | Data::Finally { .. }
            | Data::StaticBlock { .. }
            | Data::Directive { .. }
    )
}

fn call_targets(parent: &N, sym: &N) -> bool {
    match &parent.data {
        Data::Call {
            expr,
            is_new: false,
            ..
        } => Rc::ptr_eq(expr, sym),
        _ => false,
    }
}

/// terser `parent.is_callee_pure(compressor) || has_annotation(parent, _NOINLINE)`,
/// the annotation half.
fn is_pure_or_noinline_call(n: &N) -> bool {
    matches!(n.data, Data::Call { .. })
        && (crate::call::is_callee_pure(n) || n.has_annotation(ast::ANN_NOINLINE))
}

fn named_recursive(table: &SymTable, func: &N) -> bool {
    let Some(name) = func_name(func) else {
        return false;
    };
    let name_node = match &func.data {
        Data::Func { name: Some(n), .. } | Data::Class { name: Some(n), .. } => n,
        _ => return false,
    };
    if let Some(id) = table.def_of(name_node) {
        if table.defs[id].recursive_refs > 0 {
            return true;
        }
    }
    let Some(&scope) = table.scope_of(func).as_ref() else {
        return false;
    };
    table.scope_defs.get(&scope).is_some_and(|ids| {
        ids.iter()
            .any(|&id| table.defs[id].name == name && table.defs[id].recursive_refs > 0)
    })
}

/// terser `lib/compress/inline.js` `scope_encloses_variables_in_this_scope`.
fn scope_encloses_conflict(table: &SymTable, nearest: usize, func: &N) -> bool {
    let Some(&func_scope) = table.scope_of(func).as_ref() else {
        return true;
    };
    let found = func_refs(func, table);
    let injected = injected_scopes(table, &found.nested);
    found.refs.iter().any(|(node, id, _)| {
        let Data::Symbol { name, .. } = &node.data else {
            return false;
        };
        if defined_inside(table, *id, func_scope, &found.nested)
            || injected_var(table, &injected, name)
        {
            return false;
        }
        find_var(table, nearest, name).is_some_and(|other| other != *id)
    })
}

/// terser `fixed.clone(true, toplevel)`: `figure_out_scope` on the copy
/// resolves each reference to a name outside it and pushes it onto that
/// definition, so the original and the copy both count until the next pass.
fn count_clone_refs(table: &SymTable, func: &N) {
    let Some(func_scope) = table.scope_of(func) else {
        return;
    };
    let found = func_refs(func, table);
    let injected = injected_scopes(table, &found.nested);
    for (node, id, count) in &found.refs {
        let Data::Symbol { name, .. } = &node.data else {
            continue;
        };
        if defined_inside(table, *id, func_scope, &found.nested)
            || injected_var(table, &injected, name)
        {
            continue;
        }
        let def = &table.defs[*id];
        def.clone_refs
            .set(def.clone_refs.get().saturating_add(*count));
    }
}

/// terser `figure_out_scope` on a `clone(true, toplevel)` copy: each name the
/// copy declares gets a new definition, whose `references` are the copy's
/// references to it (not the original's, which may count reads the optimizer
/// has removed since). Recorded by the copy's declaration names
/// (`SymTable.fresh_refs`), for `get_lhs`.
fn note_fresh_defs(table: &SymTable, func: &N, copy: &N) {
    let Some(func_scope) = table.scope_of(func) else {
        return;
    };
    let found = func_refs(func, table);
    let nested = &found.nested;
    let mut refs: HashMap<usize, usize> = HashMap::default();
    let mut decls: Vec<(ast::NodeId, usize)> = Vec::new();
    each_node(copy, &mut |node| {
        let Data::Symbol { kind, .. } = &node.data else {
            return;
        };
        let Some(id) = table.def_of(node) else { return };
        if !defined_inside(table, id, func_scope, nested) {
            return;
        }
        if matches!(kind, SymKind::Ref) {
            *refs.entry(id).or_default() += 1;
            table.fresh_ref_nodes.borrow_mut().insert(node.id());
        } else {
            decls.push((node.id(), id));
        }
    });
    let mut fresh = table.fresh_refs.borrow_mut();
    for (node, id) in decls {
        fresh.insert(
            node,
            (
                refs.get(&id).copied().unwrap_or(0),
                table.defs[id].replaced.get(),
            ),
        );
    }
}

/// terser `this.variables.has(def.name)`: a name `flatten_fn` injected into
/// the scope is one of its variables, though its definition is the callee's.
/// A copy of such a scope inlined into `func` (its `t` refs keep the callee's
/// definition) counts too: terser's `enclosed` of `func` is the one
/// `figure_out_scope` computed, which never saw that definition.
fn injected_var(table: &SymTable, scopes: &[usize], name: &str) -> bool {
    if scopes.is_empty() {
        return false;
    }
    let injected = table.injected_vars.borrow();
    scopes
        .iter()
        .any(|sc| injected.get(sc).is_some_and(|names| names.contains(name)))
}

/// The scopes of `nested` that have injected names at all: what [`injected_var`] asks.
fn injected_scopes(table: &SymTable, nested: &FxSet<usize>) -> Vec<usize> {
    let injected = table.injected_vars.borrow();
    if injected.is_empty() {
        return Vec::new();
    }
    nested
        .iter()
        .copied()
        .filter(|sc| injected.get(sc).is_some_and(|names| !names.is_empty()))
        .collect()
}

/// The definition is in `func_scope` or below it, or below a scope `nested`
/// in it by position (an inlined copy keeps its scope ids; a block in it the
/// optimizer rebuilt has no scope node of its own any more, but its
/// definitions still chain up to the copy's function).
fn defined_inside(
    table: &SymTable,
    def_id: usize,
    func_scope: usize,
    nested: &FxSet<usize>,
) -> bool {
    let mut scope = table.defs[def_id].scope;
    loop {
        if scope == func_scope || nested.contains(&scope) {
            return true;
        }
        scope = match table.scope_parent.get(scope).copied().flatten() {
            Some(parent) => parent,
            None => return false,
        };
    }
}

fn find_var(table: &SymTable, mut scope: usize, name: &str) -> Option<usize> {
    loop {
        if let Some(ids) = table.scope_defs.get(&scope) {
            if ids.len() > NAME_INDEX_MIN {
                if let Some(id) = indexed_def(table, scope, ids, name) {
                    return Some(id);
                }
            } else {
                for &id in ids {
                    if table.defs[id].name == name {
                        return Some(id);
                    }
                }
            }
        }
        scope = table.scope_parent.get(scope).copied().flatten()?;
    }
}

/// A scope with more definitions than this is searched through [`NAME_INDEX`].
const NAME_INDEX_MIN: usize = 16;

/// For one table ([`SymTable::serial`]): per scope, how many of its `scope_defs` are indexed and
/// the first definition of each name among them.
struct NameIndex {
    serial: u64,
    scopes: HashMap<usize, (usize, HashMap<Box<str>, usize>)>,
}

thread_local! {
    static NAME_INDEX: std::cell::RefCell<NameIndex> = std::cell::RefCell::new(NameIndex { serial: 0, scopes: HashMap::default() });
}

/// The first of `ids` (scope `scope`'s definitions, which only grow, with names that do not
/// change) named `name`: what the linear search finds.
fn indexed_def(table: &SymTable, scope: usize, ids: &[usize], name: &str) -> Option<usize> {
    NAME_INDEX.with(|cell| {
        let mut index = cell.borrow_mut();
        if index.serial != table.serial {
            index.serial = table.serial;
            index.scopes.clear();
        }
        let (done, names) = index
            .scopes
            .entry(scope)
            .or_insert_with(|| (0, HashMap::default()));
        for &id in &ids[*done..] {
            let key: &str = &table.defs[id].name;
            if !names.contains_key(key) {
                names.insert(key.into(), id);
            }
        }
        *done = ids.len();
        names.get(name).copied()
    })
}

enum CExpr {
    No,
    Yes,
    /// terser `is_constant_expression` result `"f"`: free refs resolve in the target scope.
    Free,
}

/// terser `fn.is_constant_expression(exp.scope)` for a lambda: `all_refs_local`.
pub(crate) fn lambda_is_constant(func: &N, table: &SymTable, scope: Option<usize>) -> bool {
    !matches!(all_refs_local(func, table, scope), CExpr::No)
}

/// terser `is_constant_expression(scope)`, `"f"` included.
pub(crate) fn is_constant_expression(n: &N, table: &SymTable, scope: Option<usize>) -> bool {
    const_expr_truthy(n, table, scope)
}

fn const_expr_truthy(n: &N, table: &SymTable, scope: Option<usize>) -> bool {
    !matches!(const_expr(n, table, scope), CExpr::No)
}

/// terser `lib/compress/inference.js` `is_constant_expression`.
fn const_expr(n: &N, table: &SymTable, scope: Option<usize>) -> CExpr {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::RegExp { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::Infinity
        // `AST_Hole` is an `AST_Atom`, so an `AST_Constant`.
        | Data::Hole => CExpr::Yes,
        Data::Unary { expr, .. } => const_expr(expr, table, None),
        Data::Binary { left, right, .. } => join_expr(const_expr(left, table, None), const_expr(right, table, None)),
        // inference.js: arrays, objects and their properties do not pass
        // `scope` down, so a lambda in them must have only local refs.
        Data::Array { elements } => elements.iter().fold(CExpr::Yes, |acc, el| join_expr(acc, const_expr(el, table, None))),
        Data::Object { props } => props.iter().fold(CExpr::Yes, |acc, prop| join_expr(acc, const_expr(prop, table, None))),
        Data::Prop { method: None, key: Key::Static { .. }, value, .. } => const_expr(value, table, None),
        Data::Func { .. } => all_refs_local(n, table, scope),
        // `AST_Class`: the heritage, computed keys and static values; then
        // `all_refs_local`.
        Data::Class { extends, props, .. } => {
            let mut acc = CExpr::Yes;
            if let Some(extends) = extends {
                acc = join_expr(acc, const_expr(extends, table, scope));
            }
            for prop in props {
                let (key, value, static_) = match &prop.data {
                    Data::StaticBlock { .. } => return CExpr::No,
                    Data::Field { key, value, static_, .. } => (key, value.as_ref(), *static_),
                    Data::Prop { key, value, static_, .. } => (key, Some(value), *static_),
                    _ => return CExpr::No,
                };
                if let Key::Computed(k) = key {
                    acc = join_expr(acc, const_expr(k, table, scope));
                }
                if static_ {
                    if let Some(v) = value {
                        acc = join_expr(acc, const_expr(v, table, scope));
                    }
                }
            }
            join_expr(acc, all_refs_local(n, table, scope))
        }
        _ => CExpr::No,
    }
}

fn join_expr(a: CExpr, b: CExpr) -> CExpr {
    match (a, b) {
        (CExpr::No, _) | (_, CExpr::No) => CExpr::No,
        (CExpr::Free, _) | (_, CExpr::Free) => CExpr::Free,
        _ => CExpr::Yes,
    }
}

/// terser `inference.js` `all_refs_local`.
fn all_refs_local(func: &N, table: &SymTable, scope: Option<usize>) -> CExpr {
    let Some(&func_scope) = table.scope_of(func).as_ref() else {
        return CExpr::No;
    };
    if node_is_inlined(table, func_scope, func) {
        return CExpr::No;
    }
    let arrow = matches!(
        func.data,
        Data::Func {
            kind: FuncKind::Arrow,
            ..
        }
    );
    let found = func_refs(func, table);
    if arrow && found.has_this {
        return CExpr::No;
    }
    let injected = injected_scopes(table, &found.nested);
    // The answer does not depend on the order of the references: any that fails makes it
    // `No`, else any free one makes it `Free`.
    let mut result = CExpr::Yes;
    for (node, id, _) in &found.refs {
        let id = *id;
        let Data::Symbol { name, .. } = &node.data else {
            continue;
        };
        // Locals and names defined in a nested function are not free references.
        if defined_inside(table, id, func_scope, &found.nested)
            || injected_var(table, &injected, name)
        {
            continue;
        }
        let Some(scope) = scope else { return CExpr::No };
        let looked = find_var(table, scope, name);
        if table.defs[id].undeclared {
            // Undeclared names live on the root scope here, so the
            // lookup can find the same undeclared def.
            if looked.is_none_or(|l| table.defs[l].undeclared) {
                result = CExpr::Free;
            } else {
                return CExpr::No;
            }
        } else if looked == Some(id) {
            result = CExpr::Free;
        } else {
            return CExpr::No;
        }
    }
    result
}

fn value_side_effects(n: &N) -> bool {
    if is_lambda_or_class(n) {
        return false;
    }
    has_side_effects(n)
}

/// terser `has_side_effects` / `may_throw` of an `AST_Class`: its heritage, computed
/// keys and static initializers run when the class is evaluated. A read of an
/// undeclared name there is an effect (`AST_SymbolRef.has_side_effects`).
fn class_side_effects(n: &N, table: &SymTable) -> bool {
    let Data::Class { extends, props, .. } = &n.data else {
        return false;
    };
    let fx = |e: &N| match &e.data {
        Data::Symbol {
            kind: SymKind::Ref,
            name,
            ..
        } => {
            table.def_of(e).is_none_or(|id| table.defs[id].undeclared)
                && !matches!(
                    name.as_str(),
                    "Number" | "String" | "Array" | "Object" | "Function" | "Promise"
                )
        }
        _ => has_side_effects(e) || may_throw(e),
    };
    extends.as_ref().is_some_and(|e| fx(e))
        || props.iter().any(|p| match &p.data {
            Data::Field {
                key,
                value,
                static_,
                ..
            } => {
                matches!(key, Key::Computed(k) if fx(k))
                    || (*static_ && value.as_ref().is_some_and(|v| fx(v)))
            }
            Data::Prop {
                key: Key::Computed(k),
                ..
            } => fx(k),
            Data::StaticBlock { body } => !body.is_empty(),
            _ => false,
        })
}

fn value_may_throw(n: &N) -> bool {
    if is_lambda_or_class(n) {
        return false;
    }
    may_throw(n)
}

/// Declaration forms become expressions when they replace a reference.
fn expr_value(n: &N) -> N {
    match &n.data {
        Data::Func {
            kind: FuncKind::Decl,
            name,
            args,
            body,
            async_,
            generator,
        } => span_node(
            n,
            Data::Func {
                kind: FuncKind::Expr,
                // terser `make_node(AST_Function, fixed, fixed)`: the name is
                // now an `AST_SymbolLambda` bound inside the function.
                name: name.as_ref().map(|nm| match &nm.data {
                    Data::Symbol { name, quote, .. } => span_node(
                        nm,
                        Data::Symbol {
                            name: name.clone(),
                            kind: SymKind::Lambda,
                            quote: *quote,
                        },
                    ),
                    _ => Rc::clone(nm),
                }),
                // A fresh copy, so the original declaration and the inlined
                // expression do not share symbol nodes (terser `clone(true)`).
                // Only a self-recursive function needs separate nodes: its
                // inner references move to the lambda name. Otherwise the
                // copy shares nodes, so they keep their definitions.
                args: args.clone(),
                body: body.clone(),
                async_: *async_,
                generator: *generator,
            },
        ),
        Data::Class {
            stmt: true,
            name,
            extends,
            props,
        } => span_node(
            n,
            Data::Class {
                stmt: false,
                // A new `AST_SymbolClass` node, so a rebind does not move the
                // declaration's name into the expression's scope.
                name: name.as_ref().map(|nm| match &nm.data {
                    Data::Symbol { name, quote, .. } => span_node(
                        nm,
                        Data::Symbol {
                            name: name.clone(),
                            kind: SymKind::Class,
                            quote: *quote,
                        },
                    ),
                    _ => Rc::clone(nm),
                }),
                extends: extends.clone(),
                props: props.clone(),
            },
        ),
        _ => Rc::clone(n),
    }
}

fn self_recursive(name: &Option<N>, body: &[N]) -> bool {
    let Some(nm) = name.as_ref().and_then(|n| sym_str(n)) else {
        return false;
    };
    fn rec(n: &N, nm: &str) -> bool {
        if matches!(&n.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == nm) {
            return true;
        }
        let mut hit = false;
        ast::walk_children(n, &mut |c| hit = hit || rec(c, nm));
        hit
    }
    body.iter().any(|s| rec(s, &nm))
}

fn chase_fixed(tw: &Tw, n: &N) -> N {
    let Data::Symbol {
        kind: SymKind::Ref, ..
    } = &n.data
    else {
        return Rc::clone(n);
    };
    let Some(id) = def_of(tw, n) else {
        return Rc::clone(n);
    };
    tw.table.defs[id]
        .fixed
        .clone()
        .unwrap_or_else(|| Rc::clone(n))
}

fn void0(span: &N) -> N {
    span_node(
        span,
        Data::Unary {
            op: "void".into(),
            expr: span_node(
                span,
                Data::Number {
                    value: 0.0,
                    raw: "0".into(),
                },
            ),
            prefix: true,
        },
    )
}

fn num_node(value: f64) -> N {
    Node::new(Data::Number {
        value,
        raw: if value == 0.0 {
            "0".into()
        } else {
            String::new()
        },
    })
}

/// new: terser `make_node(X, span, ..)` (il 297). The `Defun` to `Function` rewrite is terser's
/// shallow copy `make_node(AST_Function, fixed, fixed)` (il 247-250); the port deep-clones the declaration first.
fn span_node(span: &N, data: Data) -> N {
    Node::make(span, data)
}

/// Every node under `n`, pre-order, in the order of terser's `walk(node, cb)` helper.
fn each_node(n: &N, f: &mut impl FnMut(&N)) {
    f(n);
    ast::transform_children(n, &mut |child| each_node(child, f));
}
