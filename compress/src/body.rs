//! terser `lib/compress/tighten-body.js` `tighten_body`, without `collapse`
//! (that is `tighten.rs`, run as its own pass).
//!
//! The loop runs `eliminate_spurious_blocks`, `eliminate_dead_code`,
//! `handle_if_return`, `sequencesize`, `sequencesize_2`, and
//! `join_consecutive_vars` until nothing changes, at most 11 times. Nodes that
//! terser builds and then `.transform(compressor)`s go through `transform`
//! here, with the scope or block being tightened as the stack top.

use crate::{eval, transform, Cx};
use ast::{Data, DefKind, FuncKind, N};
use std::rc::Rc;

use crate::names::Names;

struct St {
    changed: bool,
    /// terser `def.references` still counts writes that `join_object_assignments`
    /// moved into the literal. Name → removed references, for `collapse`.
    phantom: ast::fx::FxHashMap<String, usize>,
}

pub(crate) fn tighten_body(mut stmts: Vec<N>, cx: &mut Cx) -> Vec<N> {
    let _x = ast::prof::excl("x.tighten");
    let mut st = St {
        changed: false,
        phantom: Default::default(),
    };
    let mut max_iter = 10;
    let mut collapsed = false;
    let mut iife = if cx.opts.collapse_vars {
        iife_context(cx)
    } else {
        None
    };
    let mut idle = None;
    loop {
        st.changed = false;
        eliminate_spurious_blocks(&mut stmts, &mut st);
        if cx.opts.dead_code {
            eliminate_dead_code(&mut stmts, cx, &mut st);
        }
        if cx.opts.if_return {
            handle_if_return(&mut stmts, cx, &mut st);
        }
        if cx.opts.sequences_limit > 0 {
            sequencesize(&mut stmts, cx, &mut st);
            sequencesize_2(&mut stmts, cx, &mut st);
        }
        if cx.opts.join_vars {
            join_consecutive_vars(&mut stmts, cx, &mut st);
        }
        // tighten-body.js `collapse`: `if (nearest_scope.pinned() || defun_scope.pinned())
        // return statements` (`uses_eval` / `uses_with` reach every enclosing scope).
        // The list collapse last left as it was (and the phantom counts it had): when the
        // passes above change nothing in the next round, collapse would see the same
        // statements with the same table and do nothing again.
        let idle_again = idle.as_ref().is_some_and(|(list, phantom): &(Vec<N>, _)| {
            list.len() == stmts.len()
                && list.iter().zip(&stmts).all(|(a, b)| Rc::ptr_eq(a, b))
                && *phantom == st.phantom
        });
        // No statement has anything `extract_candidates` could take and there is no IIFE
        // parameter for `extract_args`: collapse would do nothing, so none of what it asks
        // about the scope is made.
        let candidates = || {
            iife.as_ref().is_some_and(|i| !i.params.is_empty())
                || stmts
                    .iter()
                    .any(|s| crate::tighten::may_have_candidates(s, cx.syms.as_ref()))
        };
        if cx.opts.collapse_vars && !idle_again && !defun_scope_pinned(cx) && candidates() {
            let _x = ast::prof::excl("x.collapse.setup");
            let _xx = ast::prof::excl("x.su.scope");
            // `scope_bindings` of this body, when `collapse_scope` took it: asked again below.
            let mut own_bound: Option<Rc<ast::fx::FxHashSet<String>>> = None;
            let scope_ = collapse_scope(&stmts, cx, &mut own_bound);
            drop(_xx);
            if let Some(scope) = scope_ {
                let _xx = ast::prof::excl("x.su.names");
                crate::tighten::set_injected(visible_injected(cx));
                // Function-statement names visible here, innermost declaration wins.
                {
                    let mut defuns = crate::names::Shadowed::default();
                    let len = cx.parents.len();
                    let parents: Vec<N> = cx.parents[..len.saturating_sub(1)].to_vec();
                    for p in &parents {
                        let (args, body): (&[N], &[N]) = match &p.data {
                            Data::Func { args, body, .. } => (args, body),
                            Data::Toplevel { body } => (&[], body),
                            _ => continue,
                        };
                        let bound =
                            cx.cached_names(p, 0, |_| crate::tighten::scope_bindings(args, body));
                        let own = cx.cached_names(p, 2, |_| {
                            let (d, shadow) = crate::tighten::defun_names(args, body, false);
                            d.into_iter().filter(|n| !shadow.contains(n)).collect()
                        });
                        defuns.push(bound, own);
                    }
                    let me = self_node(cx);
                    let own_args: &[N] = match me.as_ref().map(|n| &n.data) {
                        Some(Data::Func { args, .. }) => args,
                        _ => &[],
                    };
                    let (d, shadow) = crate::tighten::defun_names(own_args, &stmts, true);
                    // The same set `collapse_scope` took for a function, the toplevel or a static block.
                    let bound = match own_bound.take() {
                        Some(set) => set,
                        None => Rc::new(crate::tighten::scope_bindings_summed(
                            own_args,
                            stmts.iter(),
                        )),
                    };
                    defuns.push(
                        Rc::clone(&bound),
                        Rc::new(d.into_iter().filter(|n| !shadow.contains(n)).collect()),
                    );
                    crate::tighten::set_defuns(defuns);
                    // terser `is_lhs_read_only`: a function expression's own name
                    // (`AST_SymbolLambda`), unless a binding inside shadows it.
                    let mut lambdas = crate::names::Shadowed::default();
                    let mut chain: Vec<N> = parents;
                    if let Some(me) = me.clone() {
                        chain.push(me);
                    }
                    let last = chain.last().cloned();
                    for p in &chain {
                        let Data::Func {
                            kind,
                            name,
                            args,
                            body,
                            ..
                        } = &p.data
                        else {
                            continue;
                        };
                        let bound = if last.as_ref().is_some_and(|l| Rc::ptr_eq(p, l)) {
                            if me.as_ref().is_some_and(|m| Rc::ptr_eq(p, m)) {
                                Rc::clone(&bound)
                            } else {
                                Rc::new(crate::tighten::scope_bindings_summed(args, stmts.iter()))
                            }
                        } else {
                            cx.cached_names(p, 0, |_| crate::tighten::scope_bindings(args, body))
                        };
                        // A parameter or `var` with the lambda's own name is the same
                        // definition, whose `orig[0]` is the `AST_SymbolLambda`.
                        let mut own = ast::fx::FxHashSet::default();
                        if !matches!(kind, ast::FuncKind::Decl) {
                            if let Some(Data::Symbol { name, .. }) = name.as_ref().map(|n| &n.data)
                            {
                                own.insert(name.clone());
                            }
                        }
                        lambdas.push(bound, Rc::new(own));
                    }
                    crate::tighten::set_lambdas(lambdas);
                }
                let _xx = ast::prof::excl("x.su.visible");
                crate::tighten::set_visible(visible_names(cx, foreign(cx)));
                // A default value or a pattern in the parameters reads names too.
                crate::tighten::set_param_reads(match self_node(cx).as_ref().map(|m| &m.data) {
                    Some(Data::Func { args, .. }) => args
                        .iter()
                        .filter(|a| !matches!(a.data, Data::Symbol { .. }))
                        .cloned()
                        .collect(),
                    _ => Vec::new(),
                });
                // What collapse asks the symbol table (`tighten.rs` `Facts`) is answered per
                // node while the statements are as they are here, so the table is lent to
                // the step; `may_throw_on_access` needs the compressor, so its set is made now.
                let mut lambda_def = None;
                let mut escape_defun = None;
                if let Some(table) = cx.syms.as_ref() {
                    // terser `is_lhs_read_only`: a definition whose `orig[0]` is the
                    // enclosing function expression's own name (`AST_SymbolLambda`),
                    // redeclared by a `var` (`usize::MAX - 1`).
                    lambda_def = cx
                        .parents
                        .iter()
                        .rev()
                        .find(|p| matches!(p.data, Data::Func { .. }))
                        .and_then(|f| match &f.data {
                            Data::Func {
                                kind: FuncKind::Expr,
                                name: Some(name),
                                ..
                            } => table.def_of(name),
                            _ => None,
                        });
                    escape_defun = cx
                        .parents
                        .iter()
                        .rev()
                        .find(|p| {
                            matches!(
                                p.data,
                                Data::Func { .. }
                                    | Data::Toplevel { .. }
                                    | Data::StaticBlock { .. }
                            )
                        })
                        .and_then(|p| table.scope_of(p))
                        .map(|scope| table.fn_of[scope]);
                    crate::tighten::set_table_escaped(None);
                    let mut safe = ast::fx::FxHashSet::default();
                    let _xx = ast::prof::excl("x.su.collect_safe_receivers");
                    // The receivers are listed in the statements' summaries, which the step's
                    // counts need as well: no walk of every statement (and of each nested
                    // block once per enclosing block) to find them.
                    for st in &stmts {
                        crate::summary::receivers(st, |expr| {
                            if !eval::may_throw_on_access(expr, cx) {
                                safe.insert(crate::syms::ptr(expr));
                            }
                        });
                    }
                    // An IIFE argument is a candidate value too (`extract_args`).
                    for arg in iife.iter().flat_map(|i| i.args.iter()) {
                        collect_safe_receivers(arg, cx, &mut safe);
                    }
                    crate::tighten::set_safe_receivers(safe);
                } else {
                    crate::tighten::set_spread_refs(Default::default(), Default::default());
                    crate::tighten::set_safe_receivers(Default::default());
                    crate::tighten::set_prop_writable(Default::default());
                    crate::tighten::set_table_escaped(Some(Default::default()));
                    crate::tighten::set_lexical_targets(Default::default());
                    crate::tighten::set_declared_refs(Default::default());
                }
                let _xx = ast::prof::excl("x.su.rest");
                let mut pure = ast::fx::FxHashMap::default();
                if cx.opts.unsafe_opt || cx.opts.pure_new {
                    for st in stmts.iter().chain(iife.iter().flat_map(|i| i.args.iter())) {
                        collect_pure_calls(st, cx, &mut pure);
                    }
                }
                crate::tighten::set_pure_calls(pure);
                // An IIFE's parameters and arguments are not in `stmts`: the sets are made
                // at once then, so a query about one of them finds nothing, as before.
                let eager = iife.is_some();
                crate::tighten::set_iife(iife.take());
                let _x2 = ast::prof::excl("x.collapse.step");
                if let Some(table) = cx.syms.take() {
                    crate::tighten::lend_facts(
                        crate::tighten::Facts {
                            table,
                            stmts: stmts.clone(),
                            lambda_def,
                            escape_defun,
                            unsafe_opt: cx.opts.unsafe_opt,
                        },
                        eager,
                    );
                }
                let (next, changed) = crate::tighten::collapse_step(
                    stmts,
                    cx.opts.unused,
                    cx.opts.toplevel_vars,
                    &scope.0,
                    &scope.1,
                    scope.2,
                    &st.phantom,
                    scope.3,
                );
                if let Some(table) = crate::tighten::return_facts() {
                    cx.syms = Some(table);
                }
                drop(_x2);
                iife = crate::tighten::take_iife();
                stmts = next;
                for id in crate::tighten::take_moved_writes() {
                    cx.write_only.borrow_mut().remove(&id);
                }
                for (value, reads) in crate::tighten::take_value_defs() {
                    if let Some(table) = cx.syms.as_mut() {
                        if let Some(id) = table.def_of(&value) {
                            table.defs[id].single_use = crate::syms::SingleUse::No;
                            // `value_def.replaced--` (`def.replaced` may go negative).
                            let d = &table.defs[id];
                            d.unreplaced.set(d.unreplaced.get() + reads as u32);
                        }
                    }
                }
                if changed {
                    st.changed = true;
                    collapsed = true;
                    idle = None;
                } else {
                    idle = Some((stmts.clone(), st.phantom.clone()));
                }
            }
        }
        let again = st.changed && max_iter > 0;
        max_iter -= 1;
        if !again {
            break;
        }
    }
    if let Some(iife) = iife.filter(|i| i.changed) {
        cx.iife_args.borrow_mut().insert(iife.call.id(), iife.args);
    }
    if collapsed && cx.opts.unused {
        if let Some(me) = self_node(cx) {
            if let Data::Func { args, .. } = &me.data {
                stmts = crate::tighten::drop_unmentioned_in(&stmts, args);
            }
        }
    }
    stmts
}

/// Locals of this body, every enclosing scope's bindings, and whether it is a
/// function. A nested block gets its loop and try state.
#[allow(clippy::type_complexity)]
/// `defun_scope.pinned()` for the statements being tightened: the innermost function or
/// toplevel on the stack, from the pass's scope table (`figure_out_scope` sets
/// `uses_eval` once per pass).
fn defun_scope_pinned(cx: &Cx) -> bool {
    let Some(table) = cx.syms.as_ref() else {
        return false;
    };
    cx.parents
        .iter()
        .rev()
        .find(|p| matches!(p.data, Data::Func { .. } | Data::Toplevel { .. }))
        .and_then(|p| table.scope_of(p))
        .and_then(|s| table.scope_pinned.get(s).copied())
        .unwrap_or(false)
}

fn collapse_scope(
    stmts: &[N],
    cx: &Cx,
    own_bound: &mut Option<Rc<ast::fx::FxHashSet<String>>>,
) -> Option<(Names, Names, bool, Option<(bool, bool)>)> {
    let mut bindings = |args: &[N]| {
        let set = Rc::new(crate::tighten::scope_bindings_summed(args, stmts.iter()));
        *own_bound = Some(Rc::clone(&set));
        let mut names = Names::new();
        names.push(set);
        names
    };
    let me = self_node(cx)?;
    let (locals, in_fn, block) = match &me.data {
        Data::Func { args, .. } => (bindings(args), true, None),
        Data::Toplevel { .. } => (bindings(&[]), false, None),
        Data::StaticBlock { .. } => (bindings(&[]), true, None),
        // A nested block: its own `let` / `const`, a `var` whose counts are
        // all here (`tighten.rs` `block_var`), or an assignment to a function
        // local (`block_assign`). terser collapses every block.
        // terser `find_loop_scope_try` gives the loop and try state.
        // A switch branch is an `AST_Block` too.
        Data::Block { .. } | Data::Case { .. } | Data::Default { .. } => {
            let names = crate::tighten::block_lexicals(stmts);
            let (mut in_loop, mut in_try) = (false, false);
            let len = cx.parents.len();
            for (i, p) in cx.parents[..len.saturating_sub(1)].iter().enumerate().rev() {
                match &p.data {
                    Data::Func { .. }
                    | Data::Toplevel { .. }
                    | Data::StaticBlock { .. }
                    | Data::Class { .. } => break,
                    Data::For { .. }
                    | Data::ForIn { .. }
                    | Data::ForOf { .. }
                    | Data::While { .. }
                    | Data::Do { .. } => in_loop = true,
                    Data::Try { body, .. } => {
                        if cx.parents.get(i + 1).is_some_and(|c| c.id() == body.id()) {
                            in_try = true;
                        }
                    }
                    _ => {}
                }
            }
            crate::tighten::set_block_candidates(names.clone());
            // `may_modify` measures against the enclosing function.
            let mut locals = Names::from(names);
            let mut block_in_fn = true;
            for p in cx.parents[..len.saturating_sub(1)].iter().rev() {
                if matches!(p.data, Data::Toplevel { .. }) {
                    block_in_fn = false;
                }
                let own = match &p.data {
                    Data::Func { .. } | Data::Toplevel { .. } => {
                        cx.cached_names(p, 0, |p| match &p.data {
                            Data::Func { args, body, .. } => {
                                crate::tighten::scope_bindings(args, body)
                            }
                            Data::Toplevel { body } => crate::tighten::scope_bindings(&[], body),
                            _ => Default::default(),
                        })
                    }
                    _ => continue,
                };
                locals.push(own);
                let lets = cx.cached_names(p, 3, |p| match &p.data {
                    Data::Func { body, .. } | Data::Toplevel { body } => {
                        crate::tighten::lexical_names_deep(body)
                    }
                    _ => Default::default(),
                });
                crate::tighten::set_block_lets(lets);
                break;
            }
            (locals, block_in_fn, Some((in_loop, in_try)))
        }
        _ => return None,
    };
    // A lambda tightened from where it was inlined: terser's `defun_scope`
    // is the enclosing scope, so none of the lambda's own names are local,
    // and `shadows` looks them up from the enclosing scope.
    let foreign = matches!(me.data, Data::Func { .. }) && foreign(cx);
    // A plain `clone(true)` copy (flatten's `expressions.map(exp => exp.clone(true))`):
    // its names keep the definitions of the function it was copied from, whose
    // `scope` is that other node, so none of them is local (`is_lhs_local`,
    // `may_modify`). The `variables` map is shared, so they do not shadow.
    let copied = matches!(me.data, Data::Func { .. })
        && cx
            .syms
            .as_ref()
            .is_some_and(|t| copied_lambda_cached(&me, t, cx));
    let (locals, own) = if foreign || copied {
        (Default::default(), locals)
    } else {
        (locals, Default::default())
    };
    let mut declared = locals.clone();
    let mut outer = Names::new();
    let len = cx.parents.len();
    for p in &cx.parents[..len.saturating_sub(1)] {
        let names = match &p.data {
            Data::Func { .. } | Data::Toplevel { .. } => cx.cached_names(p, 0, |p| match &p.data {
                Data::Func { args, body, .. } => crate::tighten::scope_bindings(args, body),
                Data::Toplevel { body } => crate::tighten::scope_bindings(&[], body),
                _ => Default::default(),
            }),
            _ => continue,
        };
        if foreign {
            outer.push(Rc::clone(&names));
        }
        declared.push(names);
    }
    let shadowed = if foreign {
        // Asked again for each round on the same lambda.
        let bound = cx.cached_names(&me, 5, |me| {
            let mut bound = Default::default();
            crate::tighten::bindings_deep(me, &mut bound);
            bound
        });
        let outer = visible_names(cx, true).unwrap_or(outer);
        declared.extend(&own);
        bound
            .iter()
            .filter(|n| outer.contains(n))
            .cloned()
            .collect()
    } else {
        Default::default()
    };
    crate::tighten::set_foreign_shadow(shadowed);
    Some((locals, declared, in_fn, block))
}

/// `copied_lambda`, remembered per function node until a copy is made: each collapse round
/// on a body asks, and the answer walks the whole body.
fn copied_lambda_cached(me: &N, table: &crate::syms::SymTable, cx: &Cx) -> bool {
    let len = table.copied_decls.borrow().len();
    if len == 0 {
        return false;
    }
    let key = Rc::as_ptr(me) as usize;
    if let Some((_, at, hit)) = cx.copied_lambdas.borrow().get(&key) {
        if *at == len {
            return *hit;
        }
    }
    let hit = copied_lambda(me, table);
    cx.copied_lambdas
        .borrow_mut()
        .insert(key, (Rc::clone(me), len, hit));
    hit
}

/// A lambda whose parameters or own `var` names are a plain `clone(true)` copy's
/// (`SymTable.copied_decls`).
pub(crate) fn copied_lambda(me: &N, table: &crate::syms::SymTable) -> bool {
    let Data::Func {
        args, body: stmts, ..
    } = &me.data
    else {
        return false;
    };
    let copied = table.copied_decls.borrow();
    fn decl(n: &N, copied: &ast::IdSet) -> bool {
        match &n.data {
            Data::Func { .. } | Data::Class { .. } => false,
            Data::VarDef { name, .. } => copied.contains(&name.id()),
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || decl(c, copied));
                hit
            }
        }
    }
    args.iter().any(|a| copied.contains(&a.id())) || stmts.iter().any(|s| decl(s, &copied))
}

/// terser `shadows`: the names `find_variable` reaches from `nearest_scope`
/// (`compressor.find_scope()`), read from the symbol table: the definitions
/// of every scope on the current ancestry, as `figure_out_scope` left them,
/// and the names `flatten_fn` appended (`append_var`). A `let` / `const` in
/// a nested block is not among them; neither are the globals. A lambda
/// tightened from the reference that inlined it (`skip_self`) is not on
/// terser's stack. `None` when the body's own scope is not in the table.
fn visible_names(cx: &Cx, skip_self: bool) -> Option<crate::names::Names> {
    let table = cx.syms.as_ref()?;
    let chain = &cx.parents[..cx.parents.len().saturating_sub(usize::from(skip_self))];
    let nearest = chain.iter().rev().find(|p| {
        matches!(
            p.data,
            Data::Func { .. }
                | Data::Toplevel { .. }
                | Data::Block { .. }
                | Data::StaticBlock { .. }
                | Data::Switch { .. }
                | Data::Catch { .. }
        )
    })?;
    table.scope_of(nearest)?;
    let mut out = crate::names::Names::new();
    let injected = cx.injected.borrow();
    for p in chain {
        let Some(id) = table.scope_of(p) else {
            continue;
        };
        if let Some(names) = scope_def_names(cx, table, id) {
            out.push(names);
        }
        if let Some(names) = injected.get(&crate::ScopeKey::Index(id)) {
            out.push_set(names.clone());
        }
    }
    // Every function but an arrow defines `arguments` (`AST_Lambda.init_scope_vars`), whether
    // or not it reads it: `find_variable("arguments")` finds that one, not the `arguments` of
    // a function in the value being moved.
    let defines_arguments = |p: &N| match (&p.data, table.scope_of(p)) {
        (Data::Func { .. }, Some(s)) => table.scope_defines_arguments(s),
        (Data::Func { kind, .. }, None) => !matches!(kind, FuncKind::Arrow),
        _ => false,
    };
    if chain.iter().any(defines_arguments) {
        thread_local! {
            static ARGUMENTS: Rc<ast::fx::FxHashSet<String>> = Rc::new(std::iter::once("arguments".to_string()).collect());
        }
        out.push(ARGUMENTS.with(Rc::clone));
    }
    Some(out)
}

/// The names of the declared definitions of scope `id` (`SymTable.scope_defs`), cached
/// until `define_hoisted` adds one.
fn scope_def_names(
    cx: &Cx,
    table: &crate::syms::SymTable,
    id: usize,
) -> Option<Rc<ast::fx::FxHashSet<String>>> {
    let defs = table.scope_defs.get(&id)?;
    let mut cache = cx.scope_def_names.borrow_mut();
    if let Some((len, names)) = cache.get(&id) {
        if *len == defs.len() {
            return Some(Rc::clone(names));
        }
    }
    let names: ast::fx::FxHashSet<String> = defs
        .iter()
        .filter(|&&d| !table.defs[d].undeclared)
        .map(|&d| table.defs[d].name.clone())
        .collect();
    let names = Rc::new(names);
    cache.insert(id, (defs.len(), Rc::clone(&names)));
    Some(names)
}

/// The vars `flatten_fn` injected that a name reaches from here, with their
/// reference counts (`Cx.injected_refs`): terser appends each to one scope's
/// `variables`, so a name resolves to it only through that scope, and only
/// when no nearer scope defines the name.
fn visible_injected(cx: &Cx) -> ast::fx::FxHashMap<String, usize> {
    let refs = cx.injected_refs.borrow();
    let mut out = ast::fx::FxHashMap::default();
    if refs.is_empty() {
        return out;
    }
    let mut shadowed = Names::new();
    for p in cx.parents.iter().rev() {
        let index = cx.syms.as_ref().and_then(|t| t.scope_of(p));
        let key = match index {
            Some(i) => crate::ScopeKey::Index(i),
            None if matches!(
                p.data,
                Data::Func { .. } | Data::Toplevel { .. } | Data::StaticBlock { .. }
            ) =>
            {
                crate::ScopeKey::Node(p.id())
            }
            None => continue,
        };
        for ((k, name), &count) in refs.iter() {
            if *k == key && !shadowed.contains(name) {
                out.entry(name.clone()).or_insert(count);
            }
        }
        if let (Some(i), Some(table)) = (index, cx.syms.as_ref()) {
            if let Some(names) = scope_def_names(cx, table, i) {
                shadowed.push(names);
            }
        }
        if let Some(names) = cx.injected.borrow().get(&key) {
            shadowed.push_set(names.clone());
        }
    }
    out
}

/// This body is a lambda's `pre_tighten` (`Cx.foreign_lambda`).
fn foreign(cx: &Cx) -> bool {
    cx.foreign_lambda.is_some() && self_node(cx).is_some_and(|s| Some(s.id()) == cx.foreign_lambda)
}

fn self_node(cx: &Cx) -> Option<N> {
    cx.parents.last().cloned()
}

fn can_evict(n: &N) -> bool {
    crate::can_evict(n)
}

fn eliminate_spurious_blocks(stmts: &mut Vec<N>, st: &mut St) {
    let mut seen_dirs: Vec<String> = Vec::new();
    let mut i = 0;
    while i < stmts.len() {
        let stat = Rc::clone(&stmts[i]);
        match &stat.data {
            Data::Block { body } if body.iter().all(can_evict) => {
                st.changed = true;
                let mut inner = body.clone();
                eliminate_spurious_blocks(&mut inner, st);
                let len = inner.len();
                stmts.splice(i..i + 1, inner);
                i += len;
            }
            Data::Empty => {
                st.changed = true;
                stmts.remove(i);
            }
            Data::Directive { value, .. } => {
                if seen_dirs.iter().any(|v| v == value) {
                    st.changed = true;
                    stmts.remove(i);
                } else {
                    seen_dirs.push(value.clone());
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
}

/// terser `tighten-body.js` `loop_body`.
fn loop_body(x: &N) -> N {
    match &x.data {
        Data::For { body, .. }
        | Data::ForIn { body, .. }
        | Data::ForOf { body, .. }
        | Data::While { body, .. }
        | Data::Do { body, .. } => {
            if matches!(body.data, Data::Block { .. }) {
                Rc::clone(body)
            } else {
                Rc::clone(x)
            }
        }
        _ => Rc::clone(x),
    }
}

fn is_iteration(n: &N) -> bool {
    matches!(
        n.data,
        Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::While { .. }
            | Data::Do { .. }
    )
}

fn eliminate_dead_code(stmts: &mut Vec<N>, cx: &Cx, st: &mut St) {
    let self_n = self_node(cx);
    let len = stmts.len();
    let mut out: Vec<N> = Vec::with_capacity(len);
    let mut has_quit: Option<Vec<N>> = None;
    for i in 0..len {
        let stat = Rc::clone(&stmts[i]);
        let mut keep = true;
        if matches!(stat.data, Data::Break { .. } | Data::Continue { .. }) {
            if let (Some(lct), Some(me)) = (
                crate::loops::loop_target(&stat, &cx.parents),
                self_n.as_ref(),
            ) {
                let drop = match &stat.data {
                    Data::Break { .. } => !is_iteration(lct) && Rc::ptr_eq(&loop_body(lct), me),
                    _ => Rc::ptr_eq(&loop_body(lct), me),
                };
                keep = !drop;
                if drop {
                    crate::loops::remove_label_ref(&stat, cx);
                }
            }
        }
        if keep {
            out.push(Rc::clone(&stat));
        }
        if eval::aborts(&stat) {
            has_quit = Some(stmts[i + 1..].to_vec());
            break;
        }
    }
    let n = out.len();
    // terser assigns, it does not OR: an earlier `CHANGED` is reset here.
    st.changed = n != len;
    if let Some(rest) = has_quit {
        for stat in &rest {
            eval::extract_unreachable(stat, &mut out, cx, true);
        }
    }
    *stmts = out;
}

/// terser `inference.js` `aborts`, returning the node.
fn aborts_node(n: Option<&N>) -> Option<N> {
    let n = n?;
    match &n.data {
        Data::Return { .. } | Data::Throw { .. } | Data::Break { .. } | Data::Continue { .. } => {
            Some(Rc::clone(n))
        }
        Data::Block { body } | Data::StaticBlock { body } => {
            body.iter().find(|s| eval::aborts(s)).cloned()
        }
        Data::If { body, alt, .. } => {
            if alt.is_some() && eval::aborts(body) && alt.as_ref().is_some_and(eval::aborts) {
                Some(Rc::clone(n))
            } else {
                None
            }
        }
        Data::Class { props, .. } => props
            .iter()
            .find(|p| matches!(p.data, Data::StaticBlock { .. }) && eval::aborts(p))
            .cloned(),
        _ => None,
    }
}

fn as_statement_array(n: Option<&N>) -> Vec<N> {
    match n {
        None => Vec::new(),
        Some(n) => match &n.data {
            Data::Block { body } => body.clone(),
            Data::Empty => Vec::new(),
            _ => vec![Rc::clone(n)],
        },
    }
}

fn declarations_only(n: &N) -> bool {
    match &n.data {
        Data::Defs { defs, .. } => defs
            .iter()
            .all(|d| matches!(d.data, Data::VarDef { value: None, .. })),
        _ => false,
    }
}

fn is_var_decls_only(n: &N) -> bool {
    matches!(
        n.data,
        Data::Defs {
            kind: DefKind::Var,
            ..
        }
    ) && declarations_only(n)
}

fn is_return_void(value: &Option<N>) -> bool {
    match value {
        None => true,
        Some(v) => matches!(&v.data, Data::Unary { op, prefix: true, .. } if op == "void"),
    }
}

fn block(span: &N, body: Vec<N>) -> N {
    eval::atom(span, Data::Block { body })
}

fn if_parts(n: &N) -> Option<(&N, &N, Option<&N>)> {
    match &n.data {
        Data::If { cond, body, alt } => Some((cond, body, alt.as_ref())),
        _ => None,
    }
}

fn handle_if_return(stmts: &mut Vec<N>, cx: &mut Cx, st: &mut St) {
    let self_n = self_node(cx);
    let in_lambda = self_n
        .as_ref()
        .is_some_and(|s| matches!(s.data, Data::Func { .. }))
        && !foreign(cx);
    let multiple_if_returns = {
        let mut n = 0;
        stmts.iter().rev().any(|s| {
            if matches!(if_parts(s), Some((_, b, _)) if matches!(b.data, Data::Return { .. })) {
                n += 1;
            }
            n > 1
        })
    };
    let next_index = |stmts: &Vec<N>, i: usize| -> usize {
        let mut j = i + 1;
        while j < stmts.len() && is_var_decls_only(&stmts[j]) {
            j += 1;
        }
        j
    };
    let prev_index = |stmts: &Vec<N>, i: usize| -> Option<usize> {
        let mut j = i;
        while j > 0 {
            j -= 1;
            if !is_var_decls_only(&stmts[j]) {
                return Some(j);
            }
        }
        None
    };
    let mut i = stmts.len().min(500);
    while i > 0 {
        i -= 1;
        if i >= stmts.len() {
            continue;
        }
        let stat = Rc::clone(&stmts[i]);
        let j = next_index(stmts, i);
        let next = stmts.get(j).cloned();

        if in_lambda && next.is_none() {
            if let Data::Return { value } = &stat.data {
                match value {
                    None => {
                        st.changed = true;
                        stmts.remove(i);
                        continue;
                    }
                    Some(v) => {
                        if let Data::Unary {
                            op,
                            expr,
                            prefix: true,
                        } = &v.data
                        {
                            if op == "void" {
                                st.changed = true;
                                stmts[i] = eval::simple(&stat, Rc::clone(expr));
                                continue;
                            }
                        }
                    }
                }
            }
        }

        if let Some((cond, body, alt)) = if_parts(&stat) {
            let (cond, body, alt) = (Rc::clone(cond), Rc::clone(body), alt.cloned());
            let ab = aborts_node(Some(&body));
            if let Some(ab) =
                ab.filter(|ab| can_merge_flow(ab, stmts, i, in_lambda, self_n.as_ref(), cx))
            {
                if let Some(new_else) = as_statement_array_with_return(&body, &ab) {
                    crate::loops::remove_label_ref(&ab, cx);
                    st.changed = true;
                    let mut then_body = as_statement_array(alt.as_ref());
                    then_body.extend(extract_defuns(stmts, i));
                    let neg = eval::negate_expr(&cond, cx);
                    let new_if = eval::atom(
                        &stat,
                        Data::If {
                            cond: neg,
                            body: block(&stat, then_body),
                            alt: Some(block(&stat, new_else)),
                        },
                    );
                    stmts[i] = transform(&new_if, cx);
                    continue;
                }
            }
            let ab = aborts_node(alt.as_ref());
            if let Some(ab) =
                ab.filter(|ab| can_merge_flow(ab, stmts, i, in_lambda, self_n.as_ref(), cx))
            {
                let alt_n = alt.clone().unwrap();
                if let Some(new_else) = as_statement_array_with_return(&alt_n, &ab) {
                    crate::loops::remove_label_ref(&ab, cx);
                    st.changed = true;
                    let mut then_body = as_statement_array(Some(&body));
                    then_body.extend(extract_defuns(stmts, i));
                    let new_if = eval::atom(
                        &stat,
                        Data::If {
                            cond: Rc::clone(&cond),
                            body: block(&body, then_body),
                            alt: Some(block(&alt_n, new_else)),
                        },
                    );
                    stmts[i] = transform(&new_if, cx);
                    continue;
                }
            }
        }

        if let Some((cond, body, alt)) = if_parts(&stat) {
            let Data::Return { value } = &body.data else {
                continue;
            };
            let (cond, body, has_alt) = (Rc::clone(cond), Rc::clone(body), alt.is_some());
            let value = value.clone();
            let next_is_return = next
                .as_ref()
                .is_some_and(|n| matches!(n.data, Data::Return { .. }));
            let next_return_value = match next.as_ref().map(|n| &n.data) {
                Some(Data::Return { value }) => value.clone(),
                _ => None,
            };
            // if (foo()) return; return; ==> foo(); return;
            if value.is_none()
                && !has_alt
                && (in_lambda && next.is_none() || next_is_return && next_return_value.is_none())
            {
                st.changed = true;
                stmts[i] = eval::simple(&cond, Rc::clone(&cond));
                continue;
            }
            // if (foo()) return x; return y; ==> return foo() ? x : y;
            if value.is_some() && !has_alt && next_is_return && next_return_value.is_some() {
                st.changed = true;
                let new_if = eval::atom(
                    &stat,
                    Data::If {
                        cond,
                        body,
                        alt: next.clone(),
                    },
                );
                stmts[i] = transform(&new_if, cx);
                stmts.remove(j);
                continue;
            }
            // if (foo()) return x; [ return ; ] ==> return foo() ? x : undefined;
            if value.is_some()
                && !has_alt
                && (next.is_none() && in_lambda && multiple_if_returns || next_is_return)
            {
                st.changed = true;
                let alt = next
                    .clone()
                    .unwrap_or_else(|| eval::atom(&stat, Data::Return { value: None }));
                let new_if = eval::atom(
                    &stat,
                    Data::If {
                        cond,
                        body,
                        alt: Some(alt),
                    },
                );
                stmts[i] = transform(&new_if, cx);
                if next.is_some() {
                    stmts.remove(j);
                }
                continue;
            }
            // if (a) return b; if (c) return d; e; ==> return a ? b : c ? d : void e;
            let prev = prev_index(stmts, i).map(|p| Rc::clone(&stmts[p]));
            let prev_if_return = prev
                .as_ref()
                .and_then(if_parts)
                .is_some_and(|(_, b, _)| matches!(b.data, Data::Return { .. }));
            if cx.opts.sequences_limit > 0
                && in_lambda
                && !has_alt
                && prev_if_return
                && next_index(stmts, j) == stmts.len()
                && next
                    .as_ref()
                    .is_some_and(|n| matches!(n.data, Data::Simple { .. }))
            {
                st.changed = true;
                let next_n = next.clone().unwrap();
                let alt = block(
                    &next_n,
                    vec![
                        Rc::clone(&next_n),
                        eval::atom(&next_n, Data::Return { value: None }),
                    ],
                );
                let new_if = eval::atom(
                    &stat,
                    Data::If {
                        cond,
                        body,
                        alt: Some(alt),
                    },
                );
                stmts[i] = transform(&new_if, cx);
                stmts.remove(j);
                continue;
            }
        }
    }
}

fn can_merge_flow(
    ab: &N,
    stmts: &[N],
    i: usize,
    in_lambda: bool,
    self_n: Option<&N>,
    cx: &Cx,
) -> bool {
    for s in &stmts[i + 1..] {
        if matches!(
            s.data,
            Data::Defs {
                kind: DefKind::Let | DefKind::Const | DefKind::Using,
                ..
            }
        ) {
            return false;
        }
    }
    match &ab.data {
        Data::Return { value } => in_lambda && is_return_void(value),
        Data::Continue { .. } => {
            let Some(me) = self_n else { return false };
            crate::loops::loop_target(ab, &cx.parents)
                .is_some_and(|lct| loop_body(lct).id() == me.id())
        }
        Data::Break { .. } => {
            let Some(me) = self_n else { return false };
            crate::loops::loop_target(ab, &cx.parents)
                .is_some_and(|lct| matches!(lct.data, Data::Block { .. }) && Rc::ptr_eq(lct, me))
        }
        _ => false,
    }
}

fn extract_defuns(stmts: &mut Vec<N>, i: usize) -> Vec<N> {
    let tail = stmts.split_off(i + 1);
    let mut out = Vec::new();
    for stat in tail {
        if matches!(
            stat.data,
            Data::Func {
                kind: FuncKind::Decl,
                ..
            }
        ) {
            stmts.push(stat);
        } else {
            out.push(stat);
        }
    }
    out
}

fn as_statement_array_with_return(node: &N, ab: &N) -> Option<Vec<N>> {
    let mut body = as_statement_array(Some(node));
    if !body.last().is_some_and(|l| Rc::ptr_eq(l, ab)) {
        return None;
    }
    body.pop();
    if !body.iter().all(can_evict) {
        return None;
    }
    if let Data::Return { value: Some(v) } = &ab.data {
        let inner = match &v.data {
            Data::Unary { expr, .. } => Rc::clone(expr),
            _ => Rc::clone(v),
        };
        body.push(eval::simple(v, inner));
    }
    Some(body)
}

fn merge_sequence(seq: &mut Vec<N>, n: N) {
    if let Data::Seq { exprs } = &n.data {
        seq.extend(exprs.iter().cloned());
    } else {
        seq.push(n);
    }
}

fn make_sequence(span: &N, mut exprs: Vec<N>) -> N {
    if exprs.len() == 1 {
        return exprs.pop().unwrap();
    }
    eval::atom(span, Data::Seq { exprs })
}

fn sequencesize(stmts: &mut Vec<N>, cx: &Cx, st: &mut St) {
    if stmts.len() < 2 {
        return;
    }
    let limit = cx.opts.sequences_limit as usize;
    let len = stmts.len();
    let mut out: Vec<N> = Vec::with_capacity(len);
    let mut seq: Vec<N> = Vec::new();
    let push_seq = |out: &mut Vec<N>, seq: &mut Vec<N>| {
        if seq.is_empty() {
            return;
        }
        let exprs = std::mem::take(seq);
        let first = Rc::clone(&exprs[0]);
        // terser `make_sequence` and `make_node(AST_SimpleStatement)`: new
        // nodes with no flags, so the descend after the scope's `drop_unused`
        // optimizes them (and an `a||(b||c)` an if-return put in the sequence).
        let body = make_sequence(&first, exprs);
        out.push(eval::simple(&body, body.clone()));
    };
    for stat in stmts.iter() {
        match &stat.data {
            Data::Simple { body } => {
                if seq.len() >= limit {
                    push_seq(&mut out, &mut seq);
                }
                let body = if !seq.is_empty() {
                    crate::unary::drop_side_effect_free(body, cx, false)
                } else {
                    Some(Rc::clone(body))
                };
                if let Some(body) = body {
                    merge_sequence(&mut seq, body);
                }
            }
            Data::Defs {
                kind: DefKind::Var | DefKind::Let | DefKind::Const,
                ..
            } if declarations_only(stat) => {
                out.push(Rc::clone(stat));
            }
            Data::Func {
                kind: FuncKind::Decl,
                ..
            } => out.push(Rc::clone(stat)),
            _ => {
                push_seq(&mut out, &mut seq);
                out.push(Rc::clone(stat));
            }
        }
    }
    push_seq(&mut out, &mut seq);
    if out.len() != len {
        st.changed = true;
    }
    *stmts = out;
}

fn to_simple_statement(block: Option<&N>, decls: &mut Vec<N>) -> Result<Option<N>, ()> {
    let Some(block) = block else {
        return Ok(None);
    };
    let Data::Block { body } = &block.data else {
        return Ok(Some(Rc::clone(block)));
    };
    let mut stat: Option<N> = None;
    for line in body {
        if is_var_decls_only(line) {
            decls.push(Rc::clone(line));
        } else if stat.is_some()
            || matches!(
                line.data,
                Data::Defs {
                    kind: DefKind::Let | DefKind::Const | DefKind::Using,
                    ..
                }
            )
        {
            return Err(());
        } else {
            stat = Some(Rc::clone(line));
        }
    }
    Ok(stat)
}

fn has_in_operator(n: &N) -> bool {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } => false,
        Data::Binary { op, .. } if op == "in" => true,
        _ => crate::child_refs(&n.data).into_iter().any(has_in_operator),
    }
}

fn sequencesize_2(stmts: &mut Vec<N>, cx: &mut Cx, st: &mut St) {
    let input = std::mem::take(stmts);
    let mut out: Vec<N> = Vec::with_capacity(input.len());
    let mut prev: Option<N> = None;
    for stat in input {
        let mut stat = stat;
        if let Some(prev_stat) = prev.clone() {
            let Data::Simple { body: left } = &prev_stat.data else {
                unreachable!()
            };
            let left = Rc::clone(left);
            let cons_seq = |right: N, out: &mut Vec<N>, cx: &mut Cx, st: &mut St| -> N {
                out.pop();
                st.changed = true;
                let seq = eval::atom(
                    &left,
                    Data::Seq {
                        exprs: vec![Rc::clone(&left), right],
                    },
                );
                transform(&seq, cx)
            };
            // keep: `sequencesize_2` edits the next statement's slot in place (tb 1317-1347).
            match &stat.data {
                Data::Return { value } => {
                    let right = match value {
                        Some(v) => Rc::clone(v),
                        None => {
                            let v = eval::void0(&stat);
                            transform(&v, cx)
                        }
                    };
                    let v = cons_seq(right, &mut out, cx, st);
                    stat = eval::edit(&stat, Data::Return { value: Some(v) });
                }
                Data::Throw { value } => {
                    let v = cons_seq(Rc::clone(value), &mut out, cx, st);
                    stat = eval::edit(&stat, Data::Throw { value: v });
                }
                Data::For {
                    init,
                    cond,
                    step,
                    body,
                } => {
                    let init_is_defs = init
                        .as_ref()
                        .is_some_and(|i| matches!(i.data, Data::Defs { .. }));
                    if !init_is_defs && !has_in_operator(&left) {
                        let new_init = match init {
                            Some(i) => cons_seq(Rc::clone(i), &mut out, cx, st),
                            None => {
                                out.pop();
                                st.changed = true;
                                Rc::clone(&left)
                            }
                        };
                        stat = eval::edit(
                            &stat,
                            Data::For {
                                init: Some(new_init),
                                cond: cond.clone(),
                                step: step.clone(),
                                body: Rc::clone(body),
                            },
                        );
                    }
                }
                Data::ForIn { init, object, body } => {
                    if !matches!(init.data, Data::Defs { .. })
                        || matches!(
                            init.data,
                            Data::Defs {
                                kind: DefKind::Var,
                                ..
                            }
                        )
                    {
                        let o = cons_seq(Rc::clone(object), &mut out, cx, st);
                        stat = eval::edit(
                            &stat,
                            Data::ForIn {
                                init: Rc::clone(init),
                                object: o,
                                body: Rc::clone(body),
                            },
                        );
                    }
                }
                Data::ForOf {
                    init,
                    object,
                    body,
                    await_,
                } => {
                    if !matches!(init.data, Data::Defs { .. })
                        || matches!(
                            init.data,
                            Data::Defs {
                                kind: DefKind::Var,
                                ..
                            }
                        )
                    {
                        let o = cons_seq(Rc::clone(object), &mut out, cx, st);
                        stat = eval::edit(
                            &stat,
                            Data::ForOf {
                                init: Rc::clone(init),
                                object: o,
                                body: Rc::clone(body),
                                await_: *await_,
                            },
                        );
                    }
                }
                Data::If { cond, body, alt } => {
                    let c = cons_seq(Rc::clone(cond), &mut out, cx, st);
                    stat = eval::edit(
                        &stat,
                        Data::If {
                            cond: c,
                            body: Rc::clone(body),
                            alt: alt.clone(),
                        },
                    );
                }
                Data::Switch { expr, body } => {
                    let e = cons_seq(Rc::clone(expr), &mut out, cx, st);
                    stat = eval::edit(
                        &stat,
                        Data::Switch {
                            expr: e,
                            body: body.clone(),
                        },
                    );
                }
                Data::With { expr, body } => {
                    let e = cons_seq(Rc::clone(expr), &mut out, cx, st);
                    stat = eval::edit(
                        &stat,
                        Data::With {
                            expr: e,
                            body: Rc::clone(body),
                        },
                    );
                }
                _ => {}
            }
        }
        if cx.opts.conditionals {
            if let Data::If { cond, body, alt } = &stat.data {
                let mut decls = Vec::new();
                let b = to_simple_statement(Some(body), &mut decls);
                let a = to_simple_statement(alt.as_ref(), &mut decls);
                if let (Ok(b), Ok(a)) = (b, a) {
                    if !decls.is_empty() {
                        out.extend(decls);
                        // terser `make_node(AST_If, ...)`: a fresh node with no flags.
                        let made = eval::atom(
                            &stat,
                            Data::If {
                                cond: Rc::clone(cond),
                                body: b.unwrap_or_else(|| eval::empty(body)),
                                alt: a,
                            },
                        );
                        out.push(made);
                        prev = None;
                        st.changed = true;
                        continue;
                    }
                }
            }
        }
        prev = if matches!(stat.data, Data::Simple { .. }) {
            Some(Rc::clone(&stat))
        } else {
            None
        };
        out.push(stat);
    }
    *stmts = out;
}

/// terser `tighten-body.js` `join_object_assignments`: leading `name.prop = const`
/// writes after `var name = {...}` move into the literal. Returns the new
/// definitions and the expressions left over.
fn join_object_assignments(
    defn: &N,
    body: &N,
    cx: &Cx,
    phantom: &mut ast::fx::FxHashMap<String, usize>,
) -> Option<(N, Vec<N>)> {
    let Data::Defs { kind, defs, await_ } = &defn.data else {
        return None;
    };
    if *kind == DefKind::Using {
        return None;
    }
    let last = defs.last()?;
    let Data::VarDef {
        name: def_name,
        value: Some(obj),
    } = &last.data
    else {
        return None;
    };
    let Data::Object { props } = &obj.data else {
        return None;
    };
    let Data::Symbol {
        name: def_name_str, ..
    } = &def_name.data
    else {
        return None;
    };
    let mut exprs: Vec<N> = match &body.data {
        Data::Assign { logical: false, .. } => vec![Rc::clone(body)],
        Data::Seq { exprs } => exprs.clone(),
        _ => return None,
    };
    let mut props = props.clone();
    let strict_es5 = cx.opts.ecma < 2015 && cx.lookup("use strict").is_some();
    let mut trimmed = false;
    while let Some(node) = exprs.first() {
        let Data::Assign {
            op,
            left,
            right,
            logical: false,
        } = &node.data
        else {
            break;
        };
        if op != "=" {
            break;
        }
        let sym = match &left.data {
            Data::Dot {
                expr,
                optional: false,
                private: false,
                ..
            }
            | Data::Sub {
                expr,
                optional: false,
                ..
            } => expr,
            _ => break,
        };
        let Data::Symbol {
            name: sname,
            kind: ast::SymKind::Ref,
            ..
        } = &sym.data
        else {
            break;
        };
        if sname != def_name_str {
            break;
        }
        if !constant_expression(right, cx) {
            break;
        }
        // `prop.evaluate(compressor)`, then `"" + prop`.
        let key = match &left.data {
            Data::Dot { prop, .. } => prop.clone(),
            Data::Sub { prop, .. } => match property_key(prop, cx) {
                Some(key) => key,
                None => break,
            },
            _ => break,
        };
        // `diff`: no method or computed key may already use the name.
        let clash = props.iter().any(|p| match &p.data {
            Data::Prop {
                key: ast::Key::Static { name, .. },
                method: Some(_),
                ..
            } => *name == key,
            Data::Prop {
                key: ast::Key::Static { name, .. },
                method: None,
                ..
            } => name.is_empty() || strict_es5 && *name == key,
            Data::Prop {
                key: ast::Key::Computed(k),
                ..
            } => matches!(&k.data, Data::Symbol { name, .. } if *name == key),
            Data::Prop { .. } => false,
            // `node.key && ...`: a spread has no key.
            _ => true,
        });
        if clash {
            break;
        }
        let existing = props.iter().position(|p| matches!(&p.data, Data::Prop { key: ast::Key::Static { name, .. }, method: None, .. } if *name == key));
        match existing {
            Some(i) => {
                let Data::Prop {
                    method,
                    key: k,
                    value,
                    static_,
                    private,
                    generator,
                    async_,
                } = &props[i].data
                else {
                    break;
                };
                // new: `new AST_Sequence({ start: p.start, expressions: [p.value.clone(),
                // node.right.clone()], end: p.end })` (tb 1428). terser spans it on the property
                // and clones both values; the port spans it on the value and shares them.
                let joined = eval::atom(
                    value,
                    Data::Seq {
                        exprs: vec![Rc::clone(value), Rc::clone(right)],
                    },
                );
                // keep: `p.value = ..` (tb 1428).
                props[i] = eval::edit(
                    &props[i],
                    Data::Prop {
                        method: *method,
                        key: k.clone(),
                        value: joined,
                        static_: *static_,
                        private: *private,
                        generator: *generator,
                        async_: *async_,
                    },
                );
            }
            None => {
                let quote = if is_identifier_name(&key) {
                    None
                } else {
                    Some('"')
                };
                props.push(eval::atom(
                    node,
                    Data::Prop {
                        method: None,
                        key: ast::Key::Static { name: key, quote },
                        value: Rc::clone(right),
                        static_: false,
                        private: false,
                        generator: false,
                        async_: false,
                    },
                ));
            }
        }
        exprs.remove(0);
        *phantom.entry(def_name_str.clone()).or_insert(0) += 1;
        trimmed = true;
    }
    if !trimmed {
        return None;
    }
    // keep: `def.value.properties.push(..)` edits the object, its definition and the `var` in
    // place (tb 1423).
    let new_obj = eval::edit(obj, Data::Object { props });
    let new_last = eval::edit(
        last,
        Data::VarDef {
            name: Rc::clone(def_name),
            value: Some(new_obj),
        },
    );
    let mut new_defs = defs.clone();
    *new_defs.last_mut().unwrap() = new_last;
    Some((
        eval::edit(
            defn,
            Data::Defs {
                kind: *kind,
                defs: new_defs,
                await_: *await_,
            },
        ),
        exprs,
    ))
}

fn is_identifier_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// terser `node.right.is_constant_expression(nearest_scope)`, `nearest_scope` being
/// `compressor.find_scope()`.
fn constant_expression(n: &N, cx: &Cx) -> bool {
    let Some(table) = cx.syms.as_ref() else {
        return object_const_expr(n);
    };
    // A single-use lambda optimized where it is referenced (`fixed.optimize(compressor)`)
    // is not on terser's stack: `find_scope()` is the scope of the reference.
    let skip = usize::from(foreign(cx));
    let scope = cx
        .parents
        .iter()
        .rev()
        .skip(skip)
        .find_map(|p| table.scope_of(p))
        .or(Some(0));
    crate::reduce_vars::is_constant_expression(n, table, scope)
}

/// terser `prop.evaluate(compressor)` of a computed property, as `"" + prop`: `None` when it
/// stays a node. A safe regexp evaluates to itself (`/rx/`).
fn property_key(prop: &N, cx: &Cx) -> Option<String> {
    use crate::eval::Lit;
    if let Data::RegExp { source, flags } = &prop.data {
        if !cx.opts.evaluate || !regexp_is_safe(source) {
            return None;
        }
        let sorted: String = "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect();
        return Some(format!("/{source}/{sorted}"));
    }
    // `AST_Node.evaluate`: `if (!compressor.option("evaluate")) return this;`, a node, so
    // the join stops (a literal key too).
    if !cx.opts.evaluate {
        return None;
    }
    match crate::eval::eval_lit(
        prop,
        cx.syms.as_ref().filter(|_| cx.opts.reduce_vars),
        &cx.parents,
    )? {
        Lit::Num(v) => Some(crate::eval::js_num_tostring(v)),
        Lit::Str(v) => Some(v),
        Lit::Bool(b) => Some(b.to_string()),
        Lit::Null => Some("null".into()),
        Lit::Undef => Some("undefined".into()),
        Lit::BigInt(n) => Some(n.to_string()),
        Lit::RegExp(source, flags) => Some(format!("/{source}/{flags}")),
        // `evaluate` gives no object value.
        _ => None,
    }
}

/// terser `utils/index.js` `regexp_is_safe`: `/^[\\/|\0\s\w^$.[\]()]*$/`.
fn regexp_is_safe(source: &str) -> bool {
    source.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || (c.is_whitespace() && c != '\u{85}')
            || c == '\u{feff}'
            || matches!(
                c,
                '\\' | '/' | '|' | '\0' | '_' | '^' | '$' | '.' | '[' | ']' | '(' | ')'
            )
    })
}

/// terser `is_constant_expression` without lambdas.
fn object_const_expr(n: &N) -> bool {
    match &n.data {
        Data::Number { .. } | Data::String { .. } | Data::BigInt { .. } | Data::RegExp { .. } | Data::True | Data::False | Data::Null | Data::Infinity => true,
        Data::Unary { expr, .. } => object_const_expr(expr),
        Data::Binary { left, right, .. } => object_const_expr(left) && object_const_expr(right),
        Data::Array { elements } => elements.iter().all(object_const_expr),
        Data::Object { props } => props.iter().all(|p| matches!(&p.data, Data::Prop { key: ast::Key::Static { .. }, method: None, value, .. } if object_const_expr(value))),
        _ => false,
    }
}

/// Where terser's `defs` (`join_consecutive_vars`) is in the joined list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DefsAt {
    Stmt(usize),
    ForInit(usize),
}

fn defs_node(out: &[N], at: DefsAt) -> N {
    match at {
        DefsAt::Stmt(i) => Rc::clone(&out[i]),
        DefsAt::ForInit(i) => match &out[i].data {
            Data::For {
                init: Some(init), ..
            } => Rc::clone(init),
            _ => Rc::clone(&out[i]),
        },
    }
}

/// `defs.definitions = defs.definitions.concat(..)`.
fn append_to_defs(out: &mut [N], at: DefsAt, list: &[N]) {
    match at {
        DefsAt::Stmt(i) => out[i] = append_defs(&out[i], list),
        DefsAt::ForInit(i) => {
            let Data::For {
                init: Some(init),
                cond,
                step,
                body,
            } = &out[i].data
            else {
                return;
            };
            let init = append_defs(init, list);
            // keep: the `for` holds the `defs` object terser edits.
            out[i] = eval::edit(
                &out[i],
                Data::For {
                    init: Some(init),
                    cond: cond.clone(),
                    step: step.clone(),
                    body: Rc::clone(body),
                },
            );
        }
    }
}

fn join_consecutive_vars(stmts: &mut Vec<N>, cx: &Cx, st: &mut St) {
    let input = std::mem::take(stmts);
    let mut out: Vec<N> = Vec::with_capacity(input.len());
    // Where terser's `defs` is: a statement of `out`, or the `init` of the `for` at that
    // index once `stat.init = prev` moved it there (later declarations still join it).
    let mut defs: Option<DefsAt> = None;
    for stat in input {
        let prev_idx = out.len().checked_sub(1);
        match &stat.data {
            Data::Defs {
                kind,
                defs: list,
                await_,
            } if *kind != DefKind::Using => {
                let prev_same = prev_idx.is_some_and(
                    |p| matches!(&out[p].data, Data::Defs { kind: pk, .. } if pk == kind),
                );
                if prev_same {
                    let p = prev_idx.unwrap();
                    out[p] = append_defs(&out[p], list);
                    st.changed = true;
                } else if defs.is_some_and(|d| matches!(&defs_node(&out, d).data, Data::Defs { kind: dk, .. } if dk == kind))
                    && declarations_only(&stat)
                {
                    append_to_defs(&mut out, defs.unwrap(), list);
                    st.changed = true;
                } else {
                    let _ = await_;
                    out.push(Rc::clone(&stat));
                    defs = Some(DefsAt::Stmt(out.len() - 1));
                }
            }
            Data::Defs {
                kind: DefKind::Using,
                defs: list,
                await_,
            } => {
                let merge = prev_idx.is_some_and(|p| {
                    matches!(&out[p].data, Data::Defs { kind: DefKind::Using, await_: pa, .. } if pa == await_)
                });
                if merge {
                    let p = prev_idx.unwrap();
                    out[p] = append_defs(&out[p], list);
                } else {
                    // terser falls through to the last `else` only for other
                    // statement types; a lone `using` is dropped from the list
                    // there. Keep it, which is what every real input needs.
                    out.push(Rc::clone(&stat));
                }
            }
            Data::For {
                init,
                cond,
                step,
                body,
            } => {
                // `join_object_assignments(prev, stat.init)`.
                let joined = match (prev_idx, init) {
                    (Some(p), Some(i)) => join_object_assignments(&out[p], i, cx, &mut st.phantom),
                    _ => None,
                };
                if let Some((defs_node, rest)) = joined {
                    st.changed = true;
                    out[prev_idx.unwrap()] = defs_node;
                    let new_init =
                        (!rest.is_empty()).then(|| make_sequence(init.as_ref().unwrap(), rest));
                    // keep: `stat.init = ..` (tb 1469).
                    out.push(eval::edit(
                        &stat,
                        Data::For {
                            init: new_init,
                            cond: cond.clone(),
                            step: step.clone(),
                            body: Rc::clone(body),
                        },
                    ));
                    continue;
                }
                let prev = prev_idx.map(|p| Rc::clone(&out[p]));
                let prev_is_var = prev.as_ref().is_some_and(|p| {
                    matches!(
                        p.data,
                        Data::Defs {
                            kind: DefKind::Var,
                            ..
                        }
                    )
                });
                let init_same_type = match init {
                    None => true,
                    Some(i) => matches!(
                        i.data,
                        Data::Defs {
                            kind: DefKind::Var,
                            ..
                        }
                    ),
                };
                if prev_is_var && init_same_type {
                    let p = prev_idx.unwrap();
                    let mut new_init = Rc::clone(&out[p]);
                    if let Some(i) = init {
                        if let Data::Defs { defs: list, .. } = &i.data {
                            new_init = append_defs(&new_init, list);
                        }
                    }
                    // keep: `stat.init = prev` (tb 1477).
                    out[p] = eval::edit(
                        &stat,
                        Data::For {
                            init: Some(new_init),
                            cond: cond.clone(),
                            step: step.clone(),
                            body: Rc::clone(body),
                        },
                    );
                    // `prev` is `defs` (a `var` reaches `statements` only as `defs`).
                    if defs == Some(DefsAt::Stmt(p)) {
                        defs = Some(DefsAt::ForInit(p));
                    }
                    st.changed = true;
                } else if defs.is_some_and(|d| {
                    matches!(
                        defs_node(&out, d).data,
                        Data::Defs {
                            kind: DefKind::Var,
                            ..
                        }
                    )
                }) && init.as_ref().is_some_and(|i| {
                    matches!(
                        i.data,
                        Data::Defs {
                            kind: DefKind::Var,
                            ..
                        }
                    ) && declarations_only(i)
                }) {
                    if let Some(Data::Defs { defs: list, .. }) = init.as_ref().map(|i| &i.data) {
                        append_to_defs(&mut out, defs.unwrap(), list);
                    }
                    // keep: `stat.init = null` (tb 1486).
                    out.push(eval::edit(
                        &stat,
                        Data::For {
                            init: None,
                            cond: cond.clone(),
                            step: step.clone(),
                            body: Rc::clone(body),
                        },
                    ));
                    st.changed = true;
                } else {
                    out.push(Rc::clone(&stat));
                }
            }
            Data::Simple { body } => {
                let joined = prev_idx
                    .and_then(|p| join_object_assignments(&out[p], body, cx, &mut st.phantom));
                match joined {
                    Some((defs_node, rest)) => {
                        st.changed = true;
                        out[prev_idx.unwrap()] = defs_node;
                        if !rest.is_empty() {
                            // keep: `stat.body = make_sequence(..)` (tb 1502).
                            out.push(eval::edit(
                                &stat,
                                Data::Simple {
                                    body: make_sequence(body, rest),
                                },
                            ));
                        }
                    }
                    None => out.push(Rc::clone(&stat)),
                }
            }
            Data::Return { value: Some(v) }
            | Data::Throw { value: v }
            | Data::If { cond: v, .. }
            | Data::Switch { expr: v, .. }
            | Data::With { expr: v, .. }
            | Data::ForIn { object: v, .. }
            | Data::ForOf { object: v, .. } => {
                // `extract_object_assignments`
                let joined =
                    prev_idx.and_then(|p| join_object_assignments(&out[p], v, cx, &mut st.phantom));
                match joined {
                    Some((defs_node, rest)) => {
                        st.changed = true;
                        out[prev_idx.unwrap()] = defs_node;
                        let new_v = if !rest.is_empty() {
                            make_sequence(v, rest)
                        } else {
                            match &v.data {
                                Data::Seq { exprs } => match &exprs.last().unwrap().data {
                                    Data::Assign { left, .. } => Rc::clone(left),
                                    _ => Rc::clone(v),
                                },
                                Data::Assign { left, .. } => Rc::clone(left),
                                _ => Rc::clone(v),
                            }
                        };
                        out.push(replace_slot(&stat, new_v));
                    }
                    None => out.push(Rc::clone(&stat)),
                }
            }
            _ => out.push(Rc::clone(&stat)),
        }
    }
    *stmts = out;
}

/// The statement with its `extract_object_assignments` slot replaced. keep: `stat.value =` /
/// `stat.condition =` / .. (tb 1463-1508).
fn replace_slot(stat: &N, v: N) -> N {
    let data = match &stat.data {
        Data::Return { .. } => Data::Return { value: Some(v) },
        Data::Throw { .. } => Data::Throw { value: v },
        Data::If { body, alt, .. } => Data::If {
            cond: v,
            body: Rc::clone(body),
            alt: alt.clone(),
        },
        Data::Switch { body, .. } => Data::Switch {
            expr: v,
            body: body.clone(),
        },
        Data::With { body, .. } => Data::With {
            expr: v,
            body: Rc::clone(body),
        },
        Data::ForIn { init, body, .. } => Data::ForIn {
            init: Rc::clone(init),
            object: v,
            body: Rc::clone(body),
        },
        Data::ForOf {
            init, body, await_, ..
        } => Data::ForOf {
            init: Rc::clone(init),
            object: v,
            body: Rc::clone(body),
            await_: *await_,
        },
        _ => return Rc::clone(stat),
    };
    eval::edit(stat, data)
}

fn append_defs(n: &N, more: &[N]) -> N {
    let Data::Defs { kind, defs, await_ } = &n.data else {
        return Rc::clone(n);
    };
    let mut defs = defs.clone();
    defs.extend(more.iter().cloned());
    // keep: `prev.definitions = prev.definitions.concat(..)` (tb 1447, 1461).
    eval::edit(
        n,
        Data::Defs {
            kind: *kind,
            defs,
            await_: *await_,
        },
    )
}

/// The sets collapse reads from the symbol table, over `stmts` (`tighten.rs` `Facts`): the
/// `demand_*` functions below answer the same per node.
pub(crate) fn collect_table_facts(
    stmts: &[N],
    table: &crate::syms::SymTable,
    lambda_def: Option<usize>,
    unsafe_opt: bool,
) {
    let _x = ast::prof::excl("x.su.materialize");
    let mut map = ast::fx::FxHashMap::default();
    let mut orig = ast::fx::FxHashMap::default();
    for st in stmts {
        collect_vardef_refs(st, table, &mut map, &mut orig);
    }
    if let Some(lam) = lambda_def {
        for st in stmts {
            mark_lambda_vardefs(st, table, lam, &mut map);
        }
    }
    crate::tighten::set_referenced(map, orig);
    let mut lexical = ast::fx::FxHashSet::default();
    for st in stmts {
        collect_lexical_targets(st, table, &mut lexical);
    }
    crate::tighten::set_lexical_targets(lexical);
    let mut declared = ast::fx::FxHashMap::default();
    for st in stmts {
        collect_declared_refs(st, table, unsafe_opt, &mut declared);
    }
    crate::tighten::set_declared_refs(declared);
    let mut spread = ast::fx::FxHashMap::default();
    let mut targets = ast::fx::FxHashMap::default();
    for st in stmts {
        collect_spread_refs(st, table, &mut spread, &mut targets);
    }
    crate::tighten::set_spread_refs(spread, targets);
    let mut writable = ast::fx::FxHashSet::default();
    for st in stmts {
        collect_prop_writable(st, table, &mut writable);
    }
    crate::tighten::set_prop_writable(writable);
}

/// `collect_lexical_targets` for one assignment or `++` / `--` target outside nested functions.
pub(crate) fn demand_lexical_target(t: &N, table: &crate::syms::SymTable) -> bool {
    matches!(t.data, Data::Symbol { .. })
        && table.def_of(t).is_some_and(|id| table.defs[id].lexical)
}

/// `collect_declared_refs` for one node.
pub(crate) fn demand_declared_ref(
    n: &N,
    table: &crate::syms::SymTable,
    unsafe_opt: bool,
) -> Option<bool> {
    let Data::Symbol {
        kind: ast::SymKind::Ref | ast::SymKind::Export,
        name,
        ..
    } = &n.data
    else {
        return None;
    };
    let id = table.def_of(n)?;
    Some(!table.defs[id].undeclared || (unsafe_opt && crate::pure_access_global(name)))
}

/// `collect_vardef_refs` and `mark_lambda_vardefs` for the name of one `var` definition
/// outside nested functions and classes: (`REFERENCED`, `ORIG`).
pub(crate) fn demand_vardef(
    name: &N,
    table: &crate::syms::SymTable,
    lambda_def: Option<usize>,
) -> Option<(usize, usize)> {
    let id = table.def_of(name)?;
    let referenced = if lambda_def == Some(id) || table.defs[id].lambda_name {
        usize::MAX - 1
    } else {
        table.referenced(name).unwrap_or(usize::MAX)
    };
    Some((
        referenced,
        table.defs[id]
            .orig_count
            .saturating_sub(table.defs[id].eliminated.get()) as usize,
    ))
}

/// terser `is_lhs_read_only`: the symbol's definition starts with a function expression's name.
pub(crate) fn demand_lambda_name(n: &N, table: &crate::syms::SymTable) -> bool {
    table.def_of(n).is_some_and(|id| table.defs[id].lambda_name)
}

/// `collect_spread_refs` for the operand of one spread.
pub(crate) fn demand_spread_ref(expr: &N, table: &crate::syms::SymTable) -> Option<usize> {
    if !matches!(
        expr.data,
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        }
    ) {
        return None;
    }
    table.def_of(expr).map(|id| table.defs[id].ref_count())
}

/// `collect_spread_refs` for one assignment or `++` / `--` target.
pub(crate) fn demand_target_ref(t: &N, table: &crate::syms::SymTable) -> Option<usize> {
    if !matches!(
        t.data,
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        }
    ) {
        return None;
    }
    table.referenced(t)
}

/// `collect_prop_writable` for one assignment or `++` / `--` target.
pub(crate) fn demand_prop_writable(t: &N, table: &crate::syms::SymTable) -> bool {
    matches!(t.data, Data::Dot { .. } | Data::Sub { .. }) && !lhs_read_only(t, table)
}

// The `collect_*` walks below do not enter a nested function. Collapse only asks about
// nodes it can reach: `extract_candidates`, the scanner and `expr_effects` / `expr_may_throw`
// / `node_effects` all stop at a function (a class is entered for its `extends`, computed
// keys, static fields and static blocks, whose methods are functions again), and a collapse
// moves a value between such places, never out of a function. So an entry for a node inside
// one was never read, and each block no longer walks every function below it.

/// Assignment and `++` / `--` targets that resolve to a `let` / `const` definition.
fn collect_lexical_targets(
    n: &N,
    table: &crate::syms::SymTable,
    out: &mut ast::fx::FxHashSet<usize>,
) {
    let target = match &n.data {
        Data::Func { .. } => return,
        Data::Assign { left, .. } => Some(left),
        Data::Unary { op, expr, .. } if op == "++" || op == "--" => Some(expr),
        _ => None,
    };
    if let Some(t) = target {
        if matches!(t.data, Data::Symbol { .. })
            && table.def_of(t).is_some_and(|id| table.defs[id].lexical)
        {
            out.insert(crate::syms::ptr(t));
        }
    }
    ast::transform_children(n, &mut |c| collect_lexical_targets(c, table, out));
}

/// `def.references.length` of each symbol spread in an argument list or array
/// (`...x`): the collapse scanner stops at one with more than one reference.
/// And `def.references.length - def.replaced` of each assignment or `++` / `--`
/// target (`replace_all_symbols`).
fn collect_spread_refs(
    n: &N,
    table: &crate::syms::SymTable,
    out: &mut ast::fx::FxHashMap<usize, usize>,
    targets: &mut ast::fx::FxHashMap<usize, usize>,
) {
    if matches!(n.data, Data::Func { .. }) {
        return;
    }
    if let Data::Spread { expr } = &n.data {
        if let (
            Data::Symbol {
                kind: ast::SymKind::Ref,
                ..
            },
            Some(id),
        ) = (&expr.data, table.def_of(expr))
        {
            out.insert(crate::syms::ptr(expr), table.defs[id].ref_count());
        }
    }
    let target = match &n.data {
        Data::Assign { left, .. } => Some(left),
        Data::Unary { op, expr, .. } if op == "++" || op == "--" => Some(expr),
        _ => None,
    };
    if let Some(t) = target.filter(|t| {
        matches!(
            t.data,
            Data::Symbol {
                kind: ast::SymKind::Ref,
                ..
            }
        )
    }) {
        if let Some(r) = table.referenced(t) {
            targets.insert(crate::syms::ptr(t), r);
        }
    }
    ast::walk_children(n, &mut |c| collect_spread_refs(c, table, out, targets));
}

/// The property access targets of assignments and `++` / `--` here that
/// terser's collapse `is_lhs_read_only` lets through.
fn collect_prop_writable(
    n: &N,
    table: &crate::syms::SymTable,
    out: &mut ast::fx::FxHashSet<usize>,
) {
    if matches!(n.data, Data::Func { .. }) {
        return;
    }
    let target = match &n.data {
        Data::Assign { left, .. } => Some(left),
        Data::Unary { op, expr, .. } if op == "++" || op == "--" => Some(expr),
        _ => None,
    };
    if let Some(t) = target.filter(|t| matches!(t.data, Data::Dot { .. } | Data::Sub { .. })) {
        if !lhs_read_only(t, table) {
            out.insert(crate::syms::ptr(t));
        }
    }
    ast::walk_children(n, &mut |c| collect_prop_writable(c, table, out));
}

/// terser tighten-body.js `is_lhs_read_only`.
fn lhs_read_only(n: &N, table: &crate::syms::SymTable) -> bool {
    // `AST_SymbolRef.is_immutable` / `orig[0] instanceof AST_SymbolLambda`: a
    // function expression's own name.
    let lambda_name = |sym: &N| -> bool {
        let Some(id) = table.def_of(sym) else {
            return false;
        };
        let def = &table.defs[id];
        def.orig_count == 1
            && matches!(def.init.as_ref().map(|i| &i.data), Some(Data::Func { kind: FuncKind::Expr, name: Some(name), .. }) if table.def_of(name) == Some(id))
    };
    match &n.data {
        Data::This => true,
        Data::Symbol {
            kind: ast::SymKind::Ref,
            ..
        } => lambda_name(n),
        Data::Dot { expr, .. } | Data::Sub { expr, .. } => {
            let value = if matches!(
                expr.data,
                Data::Symbol {
                    kind: ast::SymKind::Ref,
                    ..
                }
            ) {
                if lambda_name(expr) {
                    return false;
                }
                // `lhs.fixed_value()`
                match table.def_of(expr) {
                    Some(id)
                        if !table.unfixed_ref(expr) && !table.defs[id].suppress_fixed.get() =>
                    {
                        table.defs[id].fixed.clone()
                    }
                    _ => None,
                }
            } else {
                Some(Rc::clone(expr))
            };
            match value.as_ref().map(|v| &v.data) {
                None => true,
                Some(Data::RegExp { .. }) => false,
                Some(
                    Data::Number { .. }
                    | Data::String { .. }
                    | Data::BigInt { .. }
                    | Data::True
                    | Data::False
                    | Data::Null
                    | Data::Infinity,
                ) => true,
                Some(_) => lhs_read_only(value.as_ref().unwrap(), table),
            }
        }
        _ => false,
    }
}

/// The symbols read as the object of a property access (`x.p`, `x[k]`) that
/// terser's `may_throw_on_access` clears: `pure_getters` and a value that is
/// not null, undefined or an object with a getter (`_dot_throw`).
fn collect_safe_receivers(n: &N, cx: &Cx, out: &mut ast::fx::FxHashSet<usize>) {
    if matches!(n.data, Data::Func { .. }) {
        return;
    }
    if let Data::Dot {
        expr,
        optional: false,
        ..
    }
    | Data::Sub {
        expr,
        optional: false,
        ..
    } = &n.data
    {
        if matches!(
            expr.data,
            Data::Symbol {
                kind: ast::SymKind::Ref,
                ..
            }
        ) && !eval::may_throw_on_access(expr, cx)
        {
            out.insert(crate::syms::ptr(expr));
        }
    }
    ast::walk_children(n, &mut |c| collect_safe_receivers(c, cx, out));
}

/// The calls here that the `unsafe` natives or `pure_new` make
/// side-effect free, for collapse's `has_side_effects` / `may_throw`.
fn collect_pure_calls(
    n: &N,
    cx: &Cx,
    out: &mut ast::fx::FxHashMap<usize, crate::tighten::PureCall>,
) {
    if matches!(n.data, Data::Func { .. }) {
        return;
    }
    if let Data::Call { expr, .. } = &n.data {
        if crate::natives::callee_pure_by_options(n, cx) {
            out.insert(crate::syms::ptr(n), crate::tighten::PureCall::Callee);
        } else if crate::natives::is_call_pure(expr, cx) {
            out.insert(crate::syms::ptr(n), crate::tighten::PureCall::Method);
        }
    }
    ast::walk_children(n, &mut |c| collect_pure_calls(c, cx, out));
}

/// terser `is_declared` of every reference here the symbol table knows.

fn collect_declared_refs(
    n: &N,
    table: &crate::syms::SymTable,
    unsafe_opt: bool,
    out: &mut ast::fx::FxHashMap<usize, bool>,
) {
    if matches!(n.data, Data::Func { .. }) {
        return;
    }
    if let Data::Symbol {
        kind: ast::SymKind::Ref | ast::SymKind::Export,
        name,
        ..
    } = &n.data
    {
        if let Some(id) = table.def_of(n) {
            // `is_declared`: `unsafe` declares `global_names`.
            out.insert(
                crate::syms::ptr(n),
                !table.defs[id].undeclared || (unsafe_opt && crate::pure_access_global(name)),
            );
        }
        return;
    }
    ast::walk_children(n, &mut |c| collect_declared_refs(c, table, unsafe_opt, out));
}

/// `AST_Scope.pinned()` without the symbol table: a `with` or a direct `eval` in the
/// function, outside nested functions.
fn func_pinned(func: &N) -> bool {
    fn rec(n: &N) -> bool {
        match &n.data {
            Data::With { .. } => true,
            Data::Func { .. } => false,
            Data::Call { expr, .. } if matches!(&expr.data, Data::Symbol { name, .. } if name == "eval") => {
                true
            }
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c));
                hit
            }
        }
    }
    match &func.data {
        Data::Func { body, .. } => body.iter().any(rec),
        _ => false,
    }
}

/// terser collapse `extract_args`' conditions and inputs: the body being
/// tightened is a function expression or arrow with no name, no `arguments`
/// and no `eval` / `with`, the expression of the call above it, and no
/// argument is a spread or holds an `await`.
fn iife_context(cx: &Cx) -> Option<crate::tighten::Iife> {
    if !cx.opts.unused {
        return None;
    }
    let len = cx.parents.len();
    let me = cx.parents.last()?;
    if foreign(cx) {
        return None;
    }
    let Data::Func {
        kind: kind @ (FuncKind::Expr | FuncKind::Arrow),
        name: None,
        args: params,
        body,
        ..
    } = &me.data
    else {
        return None;
    };
    let parent = cx.parents.get(len.checked_sub(2)?)?;
    let Data::Call { expr, args, .. } = &parent.data else {
        return None;
    };
    if expr.id() != me.id() {
        return None;
    }
    let arrow = matches!(kind, FuncKind::Arrow);
    let table = cx.syms.as_ref();
    let scope = table.and_then(|t| t.scope_of(me));
    // `fn.uses_arguments`: `arguments` read in the body or the parameters,
    // arrows included, nested functions not.
    fn mentions_arguments(n: &N) -> bool {
        match &n.data {
            Data::Symbol {
                name,
                kind: ast::SymKind::Ref,
                ..
            } => name == "arguments",
            Data::Func {
                kind: FuncKind::Arrow,
                ..
            } => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || mentions_arguments(c));
                hit
            }
            Data::Func { .. } => false,
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || mentions_arguments(c));
                hit
            }
        }
    }
    let uses_arguments = match cx.lambda_uses_arguments(me) {
        Some(u) => u,
        None => params.iter().any(mentions_arguments) || body.iter().any(mentions_arguments),
    };
    if !arrow && uses_arguments {
        return None;
    }
    // `fn.pinned()`: a direct `eval` or a `with` in it.
    let pinned = match (table, scope) {
        (Some(t), Some(s)) => t.scope_pinned.get(s).copied().unwrap_or(false),
        _ => func_pinned(me),
    };
    if pinned {
        return None;
    }
    // `arg_is_injectable`: not a spread, no `await` anywhere in it.
    fn has_await(n: &N) -> bool {
        if matches!(n.data, Data::Await { .. }) {
            return true;
        }
        let mut hit = false;
        ast::walk_children(n, &mut |c| hit = hit || has_await(c));
        hit
    }
    if args
        .iter()
        .any(|a| matches!(a.data, Data::Spread { .. }) || has_await(a))
    {
        return None;
    }
    // `fn_strict`: the function's own `"use strict"`.
    let fn_strict = body
        .iter()
        .any(|s| matches!(&s.data, Data::Directive { value, .. } if value == "use strict"));
    // `fn.variables`: its parameters and declarations, and `arguments`.
    let mut vars: ast::fx::FxHashSet<String> = match (table, scope) {
        (Some(t), Some(s)) => t
            .scope_defs
            .get(&s)
            .map(|d| d.iter().map(|&d| t.defs[d].name.clone()).collect())
            .unwrap_or_default(),
        _ => crate::tighten::scope_bindings(params, body),
    };
    vars.extend(crate::tighten::block_lexicals(body));
    if !arrow {
        vars.insert("arguments".to_string());
    }
    // `has_overlapping_symbol(fn, arg, fn_strict)`. A reference whose definition
    // is not global is found: `redefined_within_scope` sees the name in the
    // definition's own scope, and `defun_scope` (this function) never encloses
    // an argument's scopes. `this` counts outside nested non-arrow functions.
    fn overlapping(
        n: &N,
        scan_this: bool,
        strict: bool,
        vars: &ast::fx::FxHashSet<String>,
        table: Option<&crate::syms::SymTable>,
    ) -> bool {
        match &n.data {
            Data::Symbol {
                name,
                kind: ast::SymKind::Ref,
                ..
            } => {
                if vars.contains(name) {
                    return true;
                }
                match table.and_then(|t| t.def_of(n).map(|d| &t.defs[d])) {
                    Some(def) => !def.global,
                    None => true,
                }
            }
            Data::This => strict || scan_this,
            Data::Func {
                kind: FuncKind::Arrow,
                ..
            } => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| {
                    hit = hit || overlapping(c, scan_this, strict, vars, table)
                });
                hit
            }
            Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. } => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| {
                    hit = hit || overlapping(c, false, strict, vars, table)
                });
                hit
            }
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| {
                    hit = hit || overlapping(c, scan_this, strict, vars, table)
                });
                hit
            }
        }
    }
    let overlap = args
        .iter()
        .map(|a| {
            let pinned_lambda = matches!(a.data, Data::Func { .. })
                && match table.and_then(|t| t.scope_of(a)) {
                    Some(s) => table.unwrap().scope_pinned.get(s).copied().unwrap_or(false),
                    None => func_pinned(a),
                };
            pinned_lambda || overlapping(a, !arrow, fn_strict, &vars, table)
        })
        .collect();
    let def_of = |p: &N| -> Option<usize> {
        let sym = match &p.data {
            Data::Spread { expr } => expr,
            _ => p,
        };
        if !matches!(sym.data, Data::Symbol { .. }) {
            return None;
        }
        table.and_then(|t| t.def_of(sym))
    };
    let reassigned = params
        .iter()
        .map(|p| match (&p.data, def_of(p)) {
            (Data::Symbol { .. }, Some(d)) => table.unwrap().defs[d].orig_count > 1,
            (Data::Symbol { name, .. }, None) => {
                crate::tighten::scope_bindings(&[], body).contains(name)
            }
            _ => false,
        })
        .collect();
    let referenced = params
        .iter()
        .map(|p| {
            let sym = match &p.data {
                Data::Spread { expr } => expr,
                _ => p,
            };
            // `usize::MAX`: a `clone(true)` copy's name, not in `def.orig` (no lhs).
            def_of(p).map(|_| table.unwrap().referenced(sym).unwrap_or(usize::MAX))
        })
        .collect();
    let rest_refs = params
        .iter()
        .map(|p| match &p.data {
            Data::Spread { expr } => {
                table.and_then(|t| t.def_of(expr).map(|d| t.defs[d].ref_count()))
            }
            _ => None,
        })
        .collect();
    Some(crate::tighten::Iife {
        call: parent.clone(),
        args: args.clone(),
        overlap,
        params: params.clone(),
        reassigned,
        referenced,
        rest_refs,
        changed: false,
    })
}

/// terser collapse `may_modify`'s last test, `def.references.some(ref =>
/// ref.scope.get_defun_scope() !== defun_scope)`, for the definitions of the
/// defun scope being collapsed (its block scopes included), by name. A
/// reference keeps the scope it was bound in when an optimizer moves it, and
/// one an optimizer dropped is still counted.
pub(crate) fn table_escaped(
    table: &crate::syms::SymTable,
    defun: Option<usize>,
) -> ast::fx::FxHashSet<String> {
    let _x = ast::prof::excl("x.su.table_escaped");
    let mut out = ast::fx::FxHashSet::default();
    let Some(defun) = defun else { return out };
    let ref_scope = table.ref_scope.borrow();
    for &d in table
        .scope_defs
        .get(&defun)
        .map(|v| v.as_slice())
        .unwrap_or(&[])
    {
        let def = &table.defs[d];
        if def.undeclared {
            continue;
        }
        if def
            .references
            .iter()
            .any(|r| ref_scope.get(r).is_some_and(|&s| table.fn_of[s] != defun))
        {
            out.insert(def.name.clone());
        }
    }
    out
}

/// Per `var` name node: terser `def.references.length - def.replaced`, and
/// `def.orig.length` (`get_lhs`'s `declared`).
fn mark_lambda_vardefs(
    n: &N,
    table: &crate::syms::SymTable,
    lam: usize,
    out: &mut ast::fx::FxHashMap<usize, usize>,
) {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } => {}
        Data::VarDef { name, .. } if table.def_of(name) == Some(lam) => {
            out.insert(crate::syms::ptr(name), usize::MAX - 1);
        }
        _ => ast::walk_children(n, &mut |c| mark_lambda_vardefs(c, table, lam, out)),
    }
}

fn collect_vardef_refs(
    n: &N,
    table: &crate::syms::SymTable,
    out: &mut ast::fx::FxHashMap<usize, usize>,
    orig: &mut ast::fx::FxHashMap<usize, usize>,
) {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } => {}
        Data::VarDef { name, .. } => {
            if let Some(id) = table.def_of(name) {
                // `usize::MAX`: the name is not in `def.orig` (a plain copy); `usize::MAX - 1`: a
                // function expression's name redeclared (`is_lhs_read_only`).
                let referenced = if table.defs[id].lambda_name {
                    usize::MAX - 1
                } else {
                    table.referenced(name).unwrap_or(usize::MAX)
                };
                out.insert(crate::syms::ptr(name), referenced);
                orig.insert(
                    crate::syms::ptr(name),
                    table.defs[id]
                        .orig_count
                        .saturating_sub(table.defs[id].eliminated.get())
                        as usize,
                );
            }
        }
        _ => {
            ast::transform_children(n, &mut |c| collect_vardef_refs(c, table, out, orig));
        }
    }
}
