//! Port of terser `lib/compress/drop-unused.js`.
//!
//! `drop_unused` is three walks over one scope:
//! 1. `scan_ref_scoped` fills `in_use_ids`. `assign_as_unused` (`=` of a symbol)
//!    is not a use. A definition's value is walked here only when it has side effects.
//! 2. Initializers of names that are in use are walked, so `var a = b` keeps `b` when `a` is read.
//! 3. The `tt` transformer drops declarations that are not in use, and a write-only
//!    `name = expr` becomes `expr` (or is removed when the value is discarded and pure).
//!
//! `fixed_ids` records an initializer that is still the only write. A later `=` is
//! not that node, so it can be replaced only when the name was not written again.

use crate::syms::{self, SymTable};
use ast::fx::{FxMap as HashMap, FxSet as HashSet};
use ast::{Data, DefKind, Key, Node, Seg, SymKind, N};
use std::rc::Rc;

/// `strict`: the root is in strict code (`module`, or an enclosing `"use strict"`).
pub fn drop_unused(root: &N, toplevel_vars: bool, toplevel_funcs: bool, strict: bool) -> N {
    drop_unused_in(root, toplevel_vars, toplevel_funcs, strict, None)
}

/// `drop_unused` inside a compress pass: a dropped definition's value is
/// `drop_side_effect_free(compressor)`'d as in drop-unused.js.
pub(crate) fn drop_unused_cx(
    root: &N,
    toplevel_vars: bool,
    toplevel_funcs: bool,
    cx: &crate::Cx,
) -> N {
    ast::prof::time("compress.transform.drop_unused", || {
        drop_unused_in(
            root,
            toplevel_vars,
            toplevel_funcs,
            cx.lookup("use strict").is_some(),
            Some(cx),
        )
    })
}

fn drop_unused_in(
    root: &N,
    toplevel_vars: bool,
    toplevel_funcs: bool,
    strict: bool,
    cx: Option<&crate::Cx>,
) -> N {
    let table = ast::prof::time("compress.drop_unused.scope", || {
        syms::bind_defs(root, strict)
    });
    // `if (self.pinned()) return`: a direct `eval` or a `with` anywhere inside, which the
    // bind marks on every enclosing scope up to the root.
    debug_assert_eq!(
        table.scope_pinned.first().copied().unwrap_or(false),
        pinned(root)
    );
    if table.scope_pinned.first().copied().unwrap_or(false) {
        return Rc::clone(root);
    }
    let saved = NESTED.with(|d| d.replace(0));
    let saved_root = ROOT.with(|r| r.replace(ptr(root)));
    let marks = block_defs(&table);
    // The walk of a root function's body runs a pass on a block with names of its own or
    // a trigger, drops the unread name of a function expression of this scope and of a
    // class expression anywhere, and no more: without any of these it changes nothing.
    let quiet = matches!(root.data, Data::Func { .. })
        && table.noted
        && !table.rewrite_triggers
        && !table.named_class
        && !table.own_named_fn
        && !marks
            .iter()
            .zip(&table.fn_of)
            .any(|(mark, f)| *mark && *f == 1);
    let saved_quiet = QUIET.with(|q| q.replace(quiet));
    let saved_defs = BLOCK_DEFS.with(|b| b.replace(marks));
    let saved_dirty = BLOCK_DIRTY.with(|d| d.replace(0));
    let out = scope(root, &table, toplevel_vars, toplevel_funcs, cx);
    QUIET.with(|q| q.set(saved_quiet));
    NESTED.with(|d| d.set(saved));
    ROOT.with(|r| r.set(saved_root));
    BLOCK_DEFS.with(|b| *b.borrow_mut() = saved_defs);
    BLOCK_DIRTY.with(|d| d.set(saved_dirty));
    syms::keep(root, strict, table);
    out
}

/// For each scope: whether a declared definition lives in it or in a block scope below it
/// (up to the next function). Only such a block has names of its own to drop.
fn block_defs(table: &SymTable) -> Vec<bool> {
    let mut marks = vec![false; table.scope_parent.len()];
    for d in &table.defs {
        if d.undeclared {
            continue;
        }
        let mut s = d.scope;
        while s < marks.len() && !marks[s] && table.fn_of.get(s).copied() != Some(s) {
            marks[s] = true;
            match table.scope_parent[s] {
                Some(p) => s = p,
                None => break,
            }
        }
    }
    marks
}

/// What the passes change in a block whatever its names: a block statement in a list that
/// can be spliced into it, a definition without a value after one with (they are
/// reordered), an empty object pattern (dropped under `pure_getters`).
fn block_pass_trigger(n: &N) -> bool {
    match &n.data {
        Data::Block { body } | Data::Case { body, .. } | Data::Default { body } => body
            .iter()
            .any(|s| matches!(&s.data, Data::Block { body } if body.iter().all(evictable))),
        Data::Defs { defs, .. } => {
            let mut valued = false;
            defs.iter().any(|d| match &d.data {
                Data::VarDef { name, value } => {
                    let hit = (value.is_none() && valued) || matches!(&name.data, Data::Destructuring { array: false, names } if names.is_empty());
                    valued |= value.is_some();
                    hit
                }
                _ => false,
            })
        }
        _ => false,
    }
}

/// terser `def.value.drop_side_effect_free(compressor)`. Outside a compress pass the
/// value is kept whole when it may have side effects.
fn value_effects(v: &N, u: &Use) -> Option<N> {
    match u.cx {
        Some(cx) => crate::unary::drop_side_effect_free(v, cx, false),
        None => has_side_effects(v).then(|| Rc::clone(v)),
    }
}

thread_local! {
    /// Depth of function scopes below the one `drop_unused` runs on.
    /// drop-unused.js `if (scope !== self) return;`: nested scopes only have
    /// their uses counted, their declarations are left for their own call.
    static NESTED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static ROOT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The walk of the root function's body has nothing to do (`drop_unused_in`).
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// `block_defs` of the bind `drop_unused_in` runs on.
    static BLOCK_DEFS: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Counts what makes a block's own pass necessary (`block_pass_trigger`, a pass that
    /// ran, a statement the scope walk changed): a block the count did not move under, and
    /// without definitions, is left alone.
    static BLOCK_DIRTY: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// The toplevel definitions `top_retain` keeps, for the toplevel's `passes`.
    static RETAINED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// `in_use_ids` of the last `passes` run, for the root lambda's own parameters.
    static LAST_IN_USE: std::cell::RefCell<InUse> = std::cell::RefCell::new(InUse::default());
}

/// Forget what the last pass's runs learned about its tree.
pub(crate) fn clear_caches() {
    syms::clear_kept();
}

thread_local! {
    /// Parameter symbols (by id) that `drop_unused` of their own function found in use. A
    /// parameter is `UNUSED` only once `drop_unused` has flagged it: a function whose body
    /// lost the read after that keeps the flag it had (`has_flag(sym, UNUSED)` stays false).
    static SEEN_USED: std::cell::RefCell<ast::IdSet> = std::cell::RefCell::new(ast::IdSet::default());
    /// Parameter symbols (by id) `drop_unused` has flagged `UNUSED`. `CLEAR_BETWEEN_PASSES` is
    /// `SQUEEZED | OPTIMIZED | TOP`: the flag outlives the pass, so a call in the next pass
    /// that sits inside its own callee (reached before that function's `drop_unused` runs)
    /// already trims the arguments of the parameter.
    static FLAGGED: std::cell::RefCell<ast::IdSet> = std::cell::RefCell::new(ast::IdSet::default());
}

/// A pass starts with no parameter seen in use (`param_unused` is then the scan of the body).
pub(crate) fn clear_param_flags() {
    SEEN_USED.with(|s| s.borrow_mut().clear());
}

/// A `compress` run starts with no flag set.
pub(crate) fn clear_unused_flags() {
    FLAGGED.with(|s| s.borrow_mut().clear());
}

/// `has_flag(sym, UNUSED)` for a parameter symbol an earlier `drop_unused` flagged.
pub(crate) fn param_flagged(sym: &N) -> bool {
    FLAGGED.with(|s| s.borrow().contains(&sym.id()))
}

/// `clear_flag(argname, UNUSED)`: `arguments[i]` became a read of the parameter.
pub(crate) fn unflag_param(sym: &N) {
    FLAGGED.with(|s| s.borrow_mut().remove(&sym.id()));
    SEEN_USED.with(|s| s.borrow_mut().insert(sym.id()));
}

/// `drop_unused` found this parameter symbol in use (a plain parameter, or the `left` of a
/// default, or the expression of a rest parameter).
pub(crate) fn param_seen_used(sym: &N) -> bool {
    SEEN_USED.with(|s| s.borrow().contains(&sym.id()))
}

/// du 262-285 for the root function: the parameters in use keep an unflagged symbol.
fn note_params(params: &[N], table: &SymTable, in_use: &InUse) {
    SEEN_USED.with(|s| {
        let mut s = s.borrow_mut();
        for p in params {
            let mut sym = p;
            if let Data::Spread { expr } = &sym.data {
                sym = expr;
            }
            if let Data::DefaultAssign { left, .. } = &sym.data {
                sym = left;
            }
            if matches!(sym.data, Data::Destructuring { .. }) {
                continue;
            }
            // `set_flag(sym, UNUSED)` for a parameter not in use, whatever an earlier run saw.
            let id = def_id(table, sym);
            if id.is_some_and(|id| in_use.contains(&id)) {
                s.insert(sym.id());
            } else {
                s.remove(&sym.id());
                if id.is_some() {
                    FLAGGED.with(|f| f.borrow_mut().insert(sym.id()));
                }
            }
        }
    });
}

thread_local! {
    /// The compress options this pass reads off the compressor: `unused` matching
    /// `/keep_assign/`, and `top_retain` (set by `compress_pass`).
    static OPTIONS: std::cell::RefCell<(bool, Option<crate::TopRetain>)> = const { std::cell::RefCell::new((false, None)) };
}

thread_local! {
    /// `keep_fargs`, `keep_fnames`, `keep_classnames` (set by `compress_pass`).
    static KEEP: std::cell::RefCell<(bool, crate::KeepName, crate::KeepName)> =
        const { std::cell::RefCell::new((true, crate::KeepName::Off, crate::KeepName::Off)) };
}

/// Set `keep_fargs`, `keep_fnames` and `keep_classnames` for this compress pass.
pub(crate) fn set_keep(
    keep_fargs: bool,
    keep_fnames: crate::KeepName,
    keep_classnames: crate::KeepName,
) {
    KEEP.with(|k| *k.borrow_mut() = (keep_fargs, keep_fnames, keep_classnames));
    clear_caches();
}

fn keep_fargs() -> bool {
    KEEP.with(|k| k.borrow().0)
}

fn keep_fname(name: &str) -> bool {
    KEEP.with(|k| k.borrow().1.keeps(name))
}

fn keep_classname(name: &str) -> bool {
    KEEP.with(|k| k.borrow().2.keeps(name))
}

/// Set the options `drop_unused` reads for this compress pass.
pub(crate) fn set_options(keep_assign: bool, top_retain: Option<crate::TopRetain>) {
    OPTIONS.with(|o| *o.borrow_mut() = (keep_assign, top_retain));
}

fn keep_assign() -> bool {
    OPTIONS.with(|o| o.borrow().0)
}

fn nested() -> bool {
    NESTED.with(|d| d.get() > 0)
}

/// The scope walk; a node without children comes back at the call.
#[inline(always)]
fn scope(n: &N, table: &SymTable, drop_vars: bool, drop_funcs: bool, cx: Option<&crate::Cx>) -> N {
    if childless(n) {
        return Rc::clone(n);
    }
    scope_node(n, table, drop_vars, drop_funcs, cx)
}

fn scope_node(
    n: &N,
    table: &SymTable,
    drop_vars: bool,
    drop_funcs: bool,
    cx: Option<&crate::Cx>,
) -> N {
    if matches!(
        n.data,
        Data::Block { .. } | Data::Case { .. } | Data::Default { .. } | Data::Defs { .. }
    ) && !nested()
        && block_pass_trigger(n)
    {
        BLOCK_DIRTY.with(|d| d.set(d.get().wrapping_add(1)));
    }
    match &n.data {
        Data::Toplevel { body: original } => {
            let body = map_same(original, |s| scope(s, table, true, true, cx));
            let body: &[N] = body.as_deref().unwrap_or(original);
            let scope_id = table.scope_of(n).as_ref().copied();
            // `if (self instanceof AST_Toplevel && compressor.top_retain)`: the toplevel's
            // `variables` it retains are in use.
            let retained: Vec<usize> = OPTIONS.with(|o| match (&o.borrow().1, scope_id) {
                (Some(keep), Some(s)) => table
                    .scope_defs
                    .get(&s)
                    .map(|ids| {
                        ids.iter()
                            .copied()
                            .filter(|&id| {
                                !table.defs[id].undeclared && keep.retains(&table.defs[id].name)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            });
            RETAINED.with(|r| *r.borrow_mut() = retained);
            let (out, _) = passes(
                None,
                body,
                original,
                &[],
                table,
                scope_id,
                drop_vars,
                drop_funcs,
                true,
                cx,
            );
            RETAINED.with(|r| r.borrow_mut().clear());
            if same_list(&out, original) {
                return Rc::clone(n);
            }
            renode(n, Data::Toplevel { body: out })
        }
        Data::Func {
            kind,
            name,
            args,
            body,
            async_,
            generator,
        } => {
            let original = body;
            // The function `drop_unused` runs on is not nested; its body is not either.
            let is_root = ROOT.with(|r| r.get()) == ptr(n);
            let outer_nested = nested();
            if !is_root {
                NESTED.with(|d| d.set(d.get() + 1));
            }
            // Below another scope's function the walk only drops the names of class
            // expressions: none without one (the function's bind noted them).
            let settled = if is_root {
                QUIET.with(|q| q.get())
            } else {
                syms::kept_without_named_class(n)
            };
            let dirty = BLOCK_DIRTY.with(|d| d.get());
            let mapped = if settled && !cfg!(debug_assertions) {
                None
            } else {
                map_same(original, |s| scope(s, table, true, true, cx))
            };
            // The parameters are children of the function too (`argnames = do_list(..)`): a
            // default value can hold a named function or class expression.
            let mapped_args = if settled && !cfg!(debug_assertions) {
                None
            } else {
                map_same(args, |p| scope(p, table, true, true, cx))
            };
            debug_assert!(
                !(settled && (mapped.is_some() || mapped_args.is_some())),
                "drop_unused: the scope walk changed a function it was to leave alone"
            );
            debug_assert!(
                !(settled && is_root && BLOCK_DIRTY.with(|d| d.get()) != dirty),
                "drop_unused: a block pass in a quiet function"
            );
            if !is_root {
                NESTED.with(|d| d.set(d.get() - 1));
            }
            // drop-unused.js: an `AST_Function` name nothing reads is removed
            // (`keep_fnames` off), when the function sits in this scope.
            let name2 = match (kind, name) {
                (ast::FuncKind::Expr, Some(nm))
                    if !outer_nested
                        && def_id(table, nm).is_some_and(|id| {
                            !keep_fname(&table.defs[id].name)
                                && (table.defs[id].orig_count > 1
                                    || table.defs[id].name == "arguments"
                                    || !name_read(original, args, table, id))
                        }) =>
                {
                    None
                }
                _ => name.clone(),
            };
            let mut params: Option<Vec<N>> = None;
            let args_now: &[N] = mapped_args.as_deref().unwrap_or(args);
            let body: Option<Vec<N>> = if is_root {
                let stmts: &[N] = mapped.as_deref().unwrap_or(original);
                let (out, rewritten) = passes(
                    Some(n),
                    stmts,
                    original,
                    args_now,
                    table,
                    table.scope_of(n).as_ref().copied(),
                    true,
                    true,
                    true,
                    cx,
                );
                params = rewritten;
                (!same_list(&out, original)).then_some(out)
            } else {
                mapped
            };
            if is_root {
                LAST_IN_USE.with(|l| note_params(args_now, table, &l.borrow()));
            }
            // du 262: `!keep_fargs` trims the root lambda's own unused trailing
            // parameters too (not an accessor's: a method's function).
            let mut args2: Option<Vec<N>> = None;
            if is_root && !keep_fargs() {
                let accessor = cx.is_some_and(|cx| {
                    cx.parent().is_some_and(|p| {
                        matches!(
                            p.data,
                            Data::Prop {
                                method: Some(_),
                                ..
                            }
                        )
                    })
                });
                if !accessor {
                    let in_use = LAST_IN_USE.with(|l| std::mem::take(&mut *l.borrow_mut()));
                    let mut trimmed = params.clone().unwrap_or_else(|| args_now.to_vec());
                    pop_unused_params(&mut trimmed, table, &in_use);
                    if trimmed.len() != args.len() {
                        args2 = Some(trimmed);
                    }
                }
            }
            let args2 = args2.or(params).or(mapped_args);
            if body.is_none() && args2.is_none() && same_opt(&name2, name) {
                return Rc::clone(n);
            }
            renode(
                n,
                Data::Func {
                    kind: *kind,
                    name: name2,
                    args: args2.unwrap_or_else(|| args.clone()),
                    body: body.unwrap_or_else(|| original.clone()),
                    async_: *async_,
                    generator: *generator,
                },
            )
        }
        // terser `AST_ClassStaticBlock.drop_unused`: a scope of its own (`drop_funcs` and
        // `drop_vars` hold, it is not the toplevel).
        Data::StaticBlock { body: original } => {
            let is_root = ROOT.with(|r| r.get()) == ptr(n);
            if !is_root {
                NESTED.with(|d| d.set(d.get() + 1));
            }
            let mapped = map_same(original, |s| scope(s, table, true, true, cx));
            if !is_root {
                NESTED.with(|d| d.set(d.get() - 1));
            }
            let body: Option<Vec<N>> = if is_root {
                let stmts: &[N] = mapped.as_deref().unwrap_or(original);
                let (out, _) = passes(
                    None,
                    stmts,
                    original,
                    &[],
                    table,
                    table.scope_of(n).as_ref().copied(),
                    true,
                    true,
                    true,
                    cx,
                );
                (!same_list(&out, original)).then_some(out)
            } else {
                mapped
            };
            match body {
                Some(body) => renode(n, Data::StaticBlock { body }),
                None => Rc::clone(n),
            }
        }
        Data::Block { body: original } => {
            // The count before this block's own trigger (counted at entry).
            let dirty = |before: u32| BLOCK_DIRTY.with(|d| d.get()) != before;
            let before = BLOCK_DIRTY
                .with(|d| d.get())
                .wrapping_sub(u32::from(!nested() && block_pass_trigger(n)));
            let mapped = map_same(original, |s| scope(s, table, drop_vars, drop_funcs, cx));
            let body: Option<Vec<N>> = if let (Some(id), false) = (table.scope_of(n), nested()) {
                // Nothing for the passes to do: no name of this block (or of a loop in
                // it) to drop, and none of the rewrites that need no name.
                let idle = mapped.is_none()
                    && !dirty(before)
                    && !BLOCK_DEFS.with(|b| b.borrow().get(id).copied().unwrap_or(true));
                if idle && !cfg!(debug_assertions) {
                    None
                } else {
                    let stmts: &[N] = mapped.as_deref().unwrap_or(original);
                    let (out, _) = passes(
                        None,
                        stmts,
                        original,
                        &[],
                        table,
                        Some(id),
                        true,
                        drop_funcs,
                        false,
                        cx,
                    );
                    let changed = !same_list(&out, original);
                    debug_assert!(
                        !(idle && changed),
                        "drop_unused: a block pass that was to be skipped changed the block"
                    );
                    if !idle {
                        BLOCK_DIRTY.with(|d| d.set(d.get().wrapping_add(1)));
                    }
                    changed.then_some(out)
                }
            } else {
                mapped
            };
            match body {
                Some(body) => renode(n, Data::Block { body }),
                None => Rc::clone(n),
            }
        }
        other => map_scope(n, other, table, drop_vars, drop_funcs, cx),
    }
}

fn same_list(a: &[N], b: &[N]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Rc::ptr_eq(x, y))
}

/// terser `in_use_ids`: the definitions in use, as a flag per definition and in the order
/// they were marked.
#[derive(Default, Clone)]
struct InUse {
    flags: Vec<bool>,
    ids: Vec<usize>,
}

impl InUse {
    /// Whether `id` is new.
    #[inline]
    fn insert(&mut self, id: usize) -> bool {
        if id >= self.flags.len() {
            self.flags.resize(id + 1, false);
        }
        if std::mem::replace(&mut self.flags[id], true) {
            return false;
        }
        self.ids.push(id);
        true
    }

    #[inline]
    fn contains(&self, id: &usize) -> bool {
        self.flags.get(*id).copied().unwrap_or(false)
    }
}

impl FromIterator<usize> for InUse {
    fn from_iter<I: IntoIterator<Item = usize>>(iter: I) -> Self {
        let mut out = InUse::default();
        for id in iter {
            out.insert(id);
        }
        out
    }
}

/// A node without children: a walk has nothing to do below it.
#[inline(always)]
fn childless(n: &N) -> bool {
    matches!(
        n.data,
        Data::Symbol { .. }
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
            | Data::Empty
            | Data::Debugger
            | Data::Directive { .. }
            | Data::ImportMeta
    )
}

struct Use<'a> {
    /// Pass 1's `tw.has_directive("use strict")` at the node being scanned.
    strict: std::cell::Cell<bool>,
    /// Depth of nested scopes pass 3 is in (terser `scope !== self`).
    nested: std::cell::Cell<u32>,
    /// Depth of the functions pass 1 is inside (terser `scope !== self` in `scan_ref_scoped`):
    /// a definition there is not held back for its own use, its value is walked.
    scanning: std::cell::Cell<u32>,
    /// The compressor, inside a compress pass.
    cx: Option<&'a crate::Cx>,
    in_use: InUse,
    /// def id → initializer nodes (`initializations` in drop-unused.js).
    inits: HashMap<usize, Vec<N>>,
    /// terser `fixed_ids`: def id → the `VarDef` or `=` (by pointer) whose value is the
    /// definition's final `fixed` value, when no compound assignment or update
    /// computed it (`!def.chained`).
    fixed_ids: std::cell::RefCell<HashMap<usize, usize>>,
    /// The scope `drop_unused` runs on (terser `self`).
    scope: Option<usize>,
    /// terser `var_defs_by_id`: each `var` definition of a name, in source
    /// order, by `VarDef` pointer. The index plus `orig_offset` is the
    /// position in `sym.orig`.
    var_defs: std::cell::RefCell<HashMap<usize, Vec<usize>>>,
    orig_index: HashMap<usize, usize>,
    /// Scope ids of the loops and `switch`es in this scope body (terser block
    /// scopes that are not `AST_Scope`): their `let` / `const` belong to this pass.
    /// Debug builds only: the same from a walk of the body, to check `scope_loopish`.
    loop_scopes: Option<HashSet<usize>>,
    /// terser `sym.eliminated`.
    eliminated: std::cell::RefCell<HashMap<usize, usize>>,
    /// terser `drop_funcs`: also for a function declaration in a block of this
    /// scope (sloppy mode binds it in this scope, `scope.js` `AST_SymbolDefun`).
    drop_funcs: bool,
}

/// Passes 1–3 of `AST_Scope.drop_unused`.
/// `original` is the body before nested scopes were rewritten: its loop nodes still have their scope ids.
/// `lambdas`: `stmts` is the body of the scope itself (not a block in it), whose lambdas
/// have their parameters trimmed (du 262-285).
fn passes(
    func: Option<&N>,
    stmts: &[N],
    original: &[N],
    params: &[N],
    table: &SymTable,
    scope_id: Option<usize>,
    drop_vars: bool,
    drop_funcs: bool,
    lambdas: bool,
    cx: Option<&crate::Cx>,
) -> (Vec<N>, Option<Vec<N>>) {
    // `self.pinned()`: `drop_unused_in` returned before any scope walk for a root holding a
    // `with`, so there is none under `stmts`.
    debug_assert!(!contains_with(stmts));
    let mut u = Use {
        strict: Default::default(),
        nested: Default::default(),
        scanning: Default::default(),
        cx,
        in_use: RETAINED.with(|r| r.borrow().iter().copied().collect()),
        inits: HashMap::default(),
        fixed_ids: Default::default(),
        scope: scope_id,
        var_defs: Default::default(),
        orig_index: HashMap::default(),
        eliminated: Default::default(),
        loop_scopes: cfg!(debug_assertions).then(|| loop_scopes(original, table)),
        drop_funcs,
    };
    {
        // terser `var_defs_by_id`: the scope's parameters (`AST_SymbolFunarg`, walked
        // before the body), then its `var` definitions.
        let mut by_id: HashMap<usize, Vec<usize>> = HashMap::default();
        for p in params {
            collect_funargs(p, table, &mut by_id);
        }
        // No `var` under the root of this bind: nothing to collect.
        if table.has_var || cfg!(debug_assertions) {
            let funargs = by_id.len();
            for stmt in stmts {
                collect_var_defs(stmt, table, cx, &mut by_id);
            }
            debug_assert!(
                table.has_var || by_id.len() == funargs,
                "drop_unused: a `var` the bind did not see"
            );
        }
        for (id, list) in &by_id {
            // `sym.orig.indexOf(def.name)`: a function name is `orig[0]` before the
            // `var`s; a parameter is in the list itself.
            let offset = usize::from(table.defs[*id].is_defun);
            // A catch parameter's `orig` is the parameter alone: its `var`s are not in it (-1).
            if is_catch_def(table, *id) {
                continue;
            }
            for (i, p) in list.iter().enumerate() {
                u.orig_index.insert(*p, i + offset);
            }
        }
        *u.var_defs.borrow_mut() = by_id;
    }
    // Pass 1 starts at `self` with no directives above it: `has_directive("use strict")`
    // sees `self`'s own and those inside it.
    u.strict.set(strict_body(stmts));
    if lambdas && !u.strict.get() {
        if let Some(s) = scope_id {
            let sticky = func.is_some_and(|f| sticky_uses_arguments(f, cx));
            uses_arguments_params(params, s, table, sticky, &mut u);
        }
    }
    // `self.walk(tw)` walks the parameters before the body: a default value, a computed
    // key or a default inside a pattern reads names (`(a, b = () => a)` uses `a`).
    for p in params {
        scan_ref_scoped(p, table, &mut u, true);
    }
    for stmt in stmts {
        scan_ref_scoped(stmt, table, &mut u, true);
    }
    // terser `compressor.exposed(def)`: an exported binding is always in use.
    if let Some(scope_id) = scope_id {
        if let Some(ids) = table.scope_defs.get(&scope_id) {
            for id in ids {
                if table.defs[*id].exported || table.defs[*id].export_listed {
                    u.in_use.insert(*id);
                }
                // Pass 1: `!drop_funcs` keeps a global defun or class declaration, `!drop_vars`
                // every global name a definition declares (`toplevel` `"vars"` / `"funcs"`).
                let d = &table.defs[*id];
                let class_decl = matches!(
                    d.init.as_ref().map(|i| &i.data),
                    Some(Data::Class { stmt: true, .. })
                );
                if d.global
                    && !d.undeclared
                    && ((!drop_funcs && (d.is_defun || class_decl)) || (!drop_vars && d.var_decl))
                {
                    u.in_use.insert(*id);
                }
            }
        }
    }
    // Pass 2: walk initializers of names that are in use.
    // terser `in_use_ids.forEach` also visits ids added during the walk, so
    // this runs until no new name is marked.
    // (Pass 2 records no initializer, so each round has only the names the last one marked.)
    let mut seen = 0;
    loop {
        let mut ready: Vec<usize> = u.in_use.ids[seen..]
            .iter()
            .copied()
            .filter(|id| u.inits.contains_key(id))
            .collect();
        seen = u.in_use.ids.len();
        if ready.is_empty() {
            break;
        }
        ready.sort_unstable();
        for id in ready {
            let inits = u.inits.get(&id).cloned().unwrap_or_default();
            for init in &inits {
                scan_ref_scoped(init, table, &mut u, false);
            }
        }
    }
    // Pass 3 leaves the scope as it is when every name it could drop (one with a
    // declaration or a write to remove, so not a plain parameter) is in use, no write
    // of one is overwritten, no `var` is declared twice, and the bind saw none of the
    // rewrites that need no name. (For the scope's own body only, and only when the block
    // passes below changed nothing: `stmts` is then the tree the bind looked at.)
    let idle = lambdas
        && !table.rewrite_triggers
        && same_list(stmts, original)
        && u.var_defs.borrow().values().all(|v| v.len() < 2)
        && u.fixed_ids
            .borrow()
            .keys()
            .all(|id| table.defs[*id].write_sites < 2)
        && scope_id.is_some_and(|s| {
            table.defs.iter().enumerate().all(|(id, d)| {
                d.undeclared
                    || !d.droppable
                    || u.in_use.contains(&id)
                    || !chain_reaches(table, d.scope, s)
            })
        });
    let mut out = Vec::new();
    // The parameters are transformed too (`argnames = do_list(argnames, tw)`): a default
    // value or a computed key can write a name nothing reads.
    let mut new_params: Option<Vec<N>> = None;
    if idle && !cfg!(debug_assertions) {
        out.extend(stmts.iter().cloned());
    } else {
        new_params = map_same(params, |p| {
            rewrite_expr(p, table, &u, scope_id, drop_vars, false).unwrap_or_else(|| num0(p))
        });
        for stmt in stmts {
            rewrite_stmt(stmt, table, &u, scope_id, drop_vars, drop_funcs, &mut out);
        }
        debug_assert!(
            !idle || (same_list(&out, stmts) && new_params.is_none()),
            "drop_unused: pass 3 changed a scope that was to be left alone"
        );
    }
    LAST_IN_USE.with(|l| *l.borrow_mut() = u.in_use.clone());
    if lambdas {
        let keep = keep_fargs();
        // With `keep_fargs` only an IIFE is trimmed, and there is none (nor an assignment
        // that leaves one as it is dropped) without a call of something other than a name.
        let idle = keep && !table.odd_callee;
        if !idle || cfg!(debug_assertions) {
            let trimmed: Vec<N> = out
                .iter()
                .map(|s| trim_iifes(s, table, &u.in_use, keep))
                .collect();
            debug_assert!(
                !idle || same_list(&trimmed, &out),
                "drop_unused: trim_iifes changed a scope without an odd callee"
            );
            out = trimmed;
        }
    }
    (out, new_params)
}

/// drop-unused.js 262-285, for the lambdas in this scope (`scope === self`, so not in a
/// nested function or class): the parameters nothing uses are `UNUSED` and, when `trim`,
/// popped from the end up to the first one in use or destructuring. `keep_fargs` is on
/// (the port has no option for it), so `trim` holds only for an IIFE that does not refer
/// to its name and is not `pinned()`. The call's arguments were already replaced by
/// `0` or dropped (`def_optimize(AST_Call)`, `call.rs` `trim_unused`).
fn trim_iifes(n: &N, table: &SymTable, in_use: &InUse, keep_fargs: bool) -> N {
    match &n.data {
        // `!(node instanceof AST_Accessor)`: a method's or accessor's function keeps
        // its parameters; it is a scope of its own either way.
        Data::Prop {
            method: Some(_), ..
        } if !keep_fargs => Rc::clone(n),
        // `!compressor.option("keep_fargs")`: every lambda in this scope is trimmed.
        Data::Func { .. } if !keep_fargs => {
            trim_params(n, table, in_use, true).unwrap_or_else(|| Rc::clone(n))
        }
        Data::Func { .. } | Data::Class { .. } => Rc::clone(n),
        Data::Call {
            expr,
            args,
            optional,
            is_new,
        } if matches!(expr.data, Data::Func { .. }) => {
            let callee =
                trim_params(expr, table, in_use, !keep_fargs).unwrap_or_else(|| Rc::clone(expr));
            let mut changed = !Rc::ptr_eq(&callee, expr);
            let args: Vec<N> = args
                .iter()
                .map(|a| {
                    let m = trim_iifes(a, table, in_use, keep_fargs);
                    changed |= !Rc::ptr_eq(&m, a);
                    m
                })
                .collect();
            if !changed {
                return Rc::clone(n);
            }
            renode(
                n,
                Data::Call {
                    expr: callee,
                    args,
                    optional: *optional,
                    is_new: *is_new,
                },
            )
        }
        _ => ast::map_children_same(n, &mut |c| trim_iifes(c, table, in_use, keep_fargs)),
    }
}

/// terser `before` runs `drop_unused` on a class too (`AST_Class` is an `AST_Scope`): an
/// IIFE in a field value, a computed key, `extends` or a static block (not an
/// `AST_Scope` change in `tt`) has its parameters trimmed there, not in the enclosing
/// scope. `None` when nothing changes.
#[inline]
pub(crate) fn trim_class_iifes(n: &N) -> Option<N> {
    if !matches!(n.data, Data::Class { .. }) {
        return None;
    }
    trim_class_iifes_in(n)
}

fn trim_class_iifes_in(n: &N) -> Option<N> {
    if !has_iife(n) {
        return None;
    }
    let table = syms::bind(n);
    let mut kids = Vec::new();
    ast::walk_children(n, &mut |c| kids.push(Rc::clone(c)));
    let in_use = scan_in_use(&kids, &table);
    let out = trim_iifes_in(n, &table, &in_use);
    (!Rc::ptr_eq(&out, n)).then_some(out)
}

fn has_iife(n: &N) -> bool {
    fn rec(n: &N, top: bool) -> bool {
        match &n.data {
            Data::Func { .. } => false,
            Data::Class { .. } if !top => false,
            Data::Call { expr, .. } if matches!(expr.data, Data::Func { .. }) => true,
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c, false));
                hit
            }
        }
    }
    rec(n, true)
}

/// Passes 1 and 2 of `drop_unused` over `nodes`, for `in_use_ids` only.
fn scan_in_use(nodes: &[N], table: &SymTable) -> InUse {
    let mut u = Use {
        strict: Default::default(),
        nested: Default::default(),
        scanning: Default::default(),
        cx: None,
        in_use: InUse::default(),
        inits: HashMap::default(),
        fixed_ids: Default::default(),
        scope: None,
        var_defs: Default::default(),
        orig_index: HashMap::default(),
        eliminated: Default::default(),
        loop_scopes: None,
        drop_funcs: false,
    };
    for n in nodes {
        scan_ref_scoped(n, table, &mut u, true);
    }
    let mut seen = 0;
    loop {
        let mut ready: Vec<usize> = u.in_use.ids[seen..]
            .iter()
            .copied()
            .filter(|id| u.inits.contains_key(id))
            .collect();
        seen = u.in_use.ids.len();
        if ready.is_empty() {
            break;
        }
        ready.sort_unstable();
        for id in ready {
            for init in u.inits.get(&id).cloned().unwrap_or_default() {
                scan_ref_scoped(&init, table, &mut u, false);
            }
        }
    }
    u.in_use
}

/// `trim_iifes` on the children of `n` (the scope itself is not a lambda in it).
fn trim_iifes_in(n: &N, table: &SymTable, in_use: &InUse) -> N {
    ast::map_children_same(n, &mut |c| trim_iifes(c, table, in_use, true))
}

/// The callee of an IIFE with its unused trailing parameters popped (`a.pop()`, in place).
/// `force` is `!keep_fargs`: any lambda, whatever its name or `pinned()`.
fn trim_params(func: &N, table: &SymTable, in_use: &InUse, force: bool) -> Option<N> {
    let Data::Func {
        kind,
        name,
        args,
        body,
        async_,
        generator,
    } = &func.data
    else {
        return None;
    };
    // `!node.name || node.name.unreferenced()`: a name still here after the name drop
    // (du 251-259) is read.
    if !force
        && (!matches!(kind, ast::FuncKind::Expr | ast::FuncKind::Arrow)
            || name.is_some()
            || lambda_pinned(body))
    {
        return None;
    }
    let mut params = args.clone();
    pop_unused_params(&mut params, table, in_use);
    if params.len() == args.len() {
        return None;
    }
    Some(renode(
        func,
        Data::Func {
            kind: *kind,
            name: name.clone(),
            args: params,
            body: body.clone(),
            async_: *async_,
            generator: *generator,
        },
    ))
}

/// `a.pop()` while the last parameter is unused (du 269-285).
fn pop_unused_params(params: &mut Vec<N>, table: &SymTable, in_use: &InUse) {
    while let Some(last) = params.last() {
        let mut sym = last;
        if let Data::Spread { expr } = &sym.data {
            sym = expr;
        }
        if let Data::DefaultAssign { left, .. } = &sym.data {
            sym = left;
        }
        // Destructuring parameters stay: "they constitute a type assertion of sorts".
        if matches!(sym.data, Data::Destructuring { .. })
            || def_id(table, sym).is_none_or(|id| in_use.contains(&id))
        {
            break;
        }
        params.pop();
    }
}

/// terser `AST_Scope.pinned()`: `uses_eval` (an `eval` read whose parent is a call) or
/// `uses_with`, both set on every enclosing scope.
fn lambda_pinned(body: &[N]) -> bool {
    fn is_eval(n: &N) -> bool {
        matches!(&n.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval")
    }
    fn rec(n: &N) -> bool {
        match &n.data {
            Data::With { .. } => true,
            Data::Call { expr, args, .. } if is_eval(expr) || args.iter().any(is_eval) => true,
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c));
                hit
            }
        }
    }
    body.iter().any(rec)
}

/// terser `AST_Scope.pinned()` of `n`: `uses_with` or `uses_eval`, which a `with` or an
/// `eval` reference whose parent is a call sets on every enclosing scope.
fn pinned(n: &N) -> bool {
    let is_eval =
        |n: &N| matches!(&n.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval");
    let mut hit = false;
    ast::walk(n, &mut |c| {
        if hit {
            return true;
        }
        hit = match &c.data {
            Data::With { .. } => true,
            Data::Call { expr, args, .. } => is_eval(expr) || args.iter().any(is_eval),
            _ => false,
        };
        hit
    });
    hit
}

fn strict_body(body: &[N]) -> bool {
    body.iter()
        .map_while(|s| match &s.data {
            Data::Directive { value, .. } => Some(value == "use strict"),
            _ => None,
        })
        .any(|strict| strict)
}

/// `scan_ref_scoped` in drop-unused.js. `record_inits` is pass 1; pass 2 only marks refs.
/// A reference is marked and a node without children passed here, at the call.
#[inline(always)]
fn scan_ref_scoped(n: &N, table: &SymTable, u: &mut Use, record_inits: bool) {
    if let Data::Symbol { kind, .. } = &n.data {
        if *kind == SymKind::Ref {
            mark_ref(n, table, u);
        }
    } else if !childless(n) {
        scan_node(n, table, u, record_inits);
    }
}

/// A reference in `scan_ref_scoped`: its definition is in use.
#[inline(always)]
fn mark_ref(n: &N, table: &SymTable, u: &mut Use) {
    if let Some(id) = table.def_of(n) {
        if u.in_use.insert(id) && is_catch_def(table, id) {
            // A read of a catch parameter keeps the function's `var` of the
            // same name (`redef`, du 486).
            if let Some(redef) = function_def_named(table, id) {
                u.in_use.insert(redef);
            }
        }
    }
}

fn scan_node(n: &N, table: &SymTable, u: &mut Use, record_inits: bool) {
    // `self.variables.get(sym.name) === sym.definition()`: only this scope's own bindings.
    let writes = matches!(n.data, Data::Assign { .. } | Data::Unary { .. });
    if let Some((sym, id)) = writes
        .then(|| assign_as_unused(n, table, u))
        .flatten()
        .and_then(|sym| Some((sym, owned(table, u, sym, u.scope)?)))
    {
        if let Data::Assign { right, .. } = &n.data {
            scan_ref_scoped(right, table, u, record_inits);
            if fixed_is(u, sym, right) {
                u.fixed_ids.borrow_mut().insert(id, ptr(n));
            }
        }
        return;
    }
    if let Data::Func { args, body, .. } = &n.data {
        // du 148: a lambda that uses `arguments` outside strict mode uses its
        // parameters (pass 1 only).
        let strict = u.strict.get() || strict_body(body);
        if record_inits && !strict {
            if let Some(s) = table.scope_of(n) {
                let sticky = sticky_uses_arguments(n, u.cx);
                uses_arguments_params(args, s, table, sticky, u);
            }
        }
        if !(record_inits
            && matches!(
                n.data,
                Data::Func {
                    kind: ast::FuncKind::Decl,
                    ..
                }
            ))
        {
            let saved = u.strict.replace(strict);
            u.scanning.set(u.scanning.get() + 1);
            ast::walk_children(n, &mut |c| scan_ref_scoped(c, table, u, record_inits));
            u.scanning.set(u.scanning.get() - 1);
            u.strict.set(saved);
            return;
        }
    }
    match &n.data {
        // drop-unused.js `scan_ref_scoped`: a function declaration's body is
        // walked only once its name is in use (an `initializations` entry).
        Data::Func {
            kind: ast::FuncKind::Decl,
            name: Some(nm),
            ..
        }
        | Data::Class {
            stmt: true,
            name: Some(nm),
            ..
        } if record_inits && def_id(table, nm).is_some() => {
            // drop-unused.js pass 1: a class with side effects has its parts that run
            // at definition time walked (all of it when it refers to itself).
            if !class_pure(n, table, u.cx) {
                if class_self_referential(n, table) {
                    ast::walk_children(n, &mut |c| scan_ref_scoped(c, table, u, record_inits));
                } else {
                    class_nondeferred_parts(n, &mut |c| scan_ref_scoped(c, table, u, record_inits));
                }
            }
            let id = def_id(table, nm).unwrap();
            u.inits.entry(id).or_default().push(Rc::clone(n));
        }
        // `node instanceof AST_Definitions && in_root_scope`: below another function a
        // definition is an ordinary node, and the reads in its value are uses.
        Data::Defs { defs, .. } if record_inits && u.scanning.get() == 0 => {
            for def in defs {
                let Data::VarDef { name, value } = &def.data else {
                    continue;
                };
                if let Some(id) = def_id(table, name) {
                    if let Some(value) = value {
                        u.inits.entry(id).or_default().push(Rc::clone(value));
                        if fixed_is(u, name, value) {
                            u.fixed_ids.borrow_mut().insert(id, ptr(def));
                        }
                        // Pass 1 walks the value only when it has side effects.
                        if side_effects(value, u) {
                            scan_ref_scoped(value, table, u, record_inits);
                        }
                    }
                } else {
                    // `def.name instanceof AST_Destructuring`: walk the pattern and the value.
                    scan_ref_scoped(name, table, u, record_inits);
                    if let Some(value) = value {
                        scan_ref_scoped(value, table, u, record_inits);
                    }
                }
            }
        }
        Data::ForIn { init, object, body }
        | Data::ForOf {
            init, object, body, ..
        } => {
            mark_names(init, table, u);
            scan_ref_scoped(object, table, u, record_inits);
            scan_ref_scoped(body, table, u, record_inits);
        }
        _ => ast::walk_children(n, &mut |c| scan_ref_scoped(c, table, u, record_inits)),
    }
}

/// `!def.chained && sym.fixed_value() === value`, from the pass's symbol table
/// (reduce_vars ran on it); `fixed` holds the value node it was given, followed
/// through rebuilds.
fn fixed_is(u: &Use, sym: &N, value: &N) -> bool {
    let Some(t) = u.cx.and_then(|cx| cx.syms.as_ref()) else {
        return false;
    };
    let Some(d) = t.def_of(sym) else { return false };
    let d = &t.defs[d];
    !d.chained && d.fixed.as_ref().is_some_and(|f| f.id() == value.id())
}

/// `fixed_ids.has(def.id) && fixed_ids.get(def.id) !== node`.
fn overwritten(u: &Use, id: usize, n: &N) -> bool {
    u.fixed_ids.borrow().get(&id).is_some_and(|p| *p != ptr(n))
}

/// `scan_ref_scoped`'s `assign_as_unused(node)` with `!is_ref_of(node.left,
/// AST_SymbolBlockDeclaration)`: an assignment to a `let`/`const` stays a use, so the
/// binding is not dropped. A `WRITE_ONLY` update has no `left` (`is_ref_of(undefined)`
/// is false), so `i++` of a `let` is not a use.
fn assign_as_unused<'a>(n: &'a N, table: &SymTable, u: &Use) -> Option<&'a N> {
    let sym = assign_as_unused_tt(n, u)?;
    if matches!(n.data, Data::Assign { .. })
        && def_id(table, sym).is_some_and(|id| table.defs[id].block_scoped)
    {
        return None;
    }
    Some(sym)
}

/// `self.variables.get(name) === def`. An undeclared global is in `globals`, not `variables`.
fn owned(table: &SymTable, u: &Use, n: &N, scope_id: Option<usize>) -> Option<usize> {
    owned_def(table, u, def_id(table, n)?, scope_id)
}

/// [`owned`] for definition `id`.
fn owned_def(table: &SymTable, u: &Use, id: usize, scope_id: Option<usize>) -> Option<usize> {
    if table.defs[id].undeclared {
        return None;
    }
    if let Some(s) = scope_id {
        // A loop's or a `switch`'s `let` is this scope's to drop.
        let mut sc = table.defs[id].scope;
        #[cfg(debug_assertions)]
        if let Some(set) = &u.loop_scopes {
            let mut old = sc;
            while old != s && set.contains(&old) {
                match table.scope_parent.get(old).copied().flatten() {
                    Some(p) => old = p,
                    None => break,
                }
            }
            assert_eq!(
                old == s,
                chain_reaches(table, sc, s),
                "drop_unused: scope_loopish disagrees with the loops under the body"
            );
        }
        while sc != s && table.scope_loopish.get(sc).copied().unwrap_or(false) {
            match table.scope_parent.get(sc).copied().flatten() {
                Some(p) => sc = p,
                None => break,
            }
        }
        if sc != s {
            return None;
        }
    }
    Some(id)
}

/// Whether the scopes from `sc` up to `s` are all loop scopes (then `owned` climbs to `s`).
fn chain_reaches(table: &SymTable, mut sc: usize, s: usize) -> bool {
    while sc != s && table.scope_loopish.get(sc).copied().unwrap_or(false) {
        match table.scope_parent.get(sc).copied().flatten() {
            Some(p) => sc = p,
            None => return false,
        }
    }
    sc == s
}

/// Scope ids of the loops and `switch`es under `stmts`, outside nested functions and classes.
fn loop_scopes(stmts: &[N], table: &SymTable) -> HashSet<usize> {
    fn rec(n: &N, table: &SymTable, out: &mut HashSet<usize>) {
        match &n.data {
            Data::Func { .. } | Data::Class { .. } => return,
            Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::While { .. }
            | Data::Do { .. }
            | Data::Switch { .. }
            | Data::Catch { .. } => {
                if let Some(id) = table.scope_of(n) {
                    out.insert(id);
                }
            }
            _ => {}
        }
        ast::walk_children(n, &mut |c| rec(c, table, out));
    }
    let mut out = HashSet::default();
    for s in stmts {
        rec(s, table, &mut out);
    }
    out
}

fn rewrite_stmt(
    n: &N,
    table: &SymTable,
    u: &Use,
    scope_id: Option<usize>,
    drop_vars: bool,
    drop_funcs: bool,
    out: &mut Vec<N>,
) {
    if u.nested.get() > 0 {
        // In a nested scope statements are only descended (`rewrite_expr`).
        out.extend(rewrite_expr(n, table, u, scope_id, drop_vars, true));
        return;
    }
    if let Data::Defs { kind, defs, await_ } = &n.data {
        if matches!(kind, DefKind::Using) {
            out.push(Rc::clone(n));
            return;
        }
        // drop-unused.js `tt` `AST_Definitions`: `head` (no value), `tail`
        // (with value), and side effects of dropped or repeated definitions.
        let mut head: Vec<N> = Vec::new();
        let mut tail: Vec<N> = Vec::new();
        let mut body: Vec<N> = Vec::new();
        let mut side: Vec<N> = Vec::new();
        let mut changed = false;
        for def in defs {
            let Data::VarDef { name, value } = &def.data else {
                head.push(Rc::clone(def));
                continue;
            };
            let value2 = value.as_ref().map(|v| {
                rewrite_expr(v, table, u, scope_id, drop_vars, false).unwrap_or_else(|| num0(v))
            });
            if let (Some(a), Some(b)) = (value, &value2) {
                if !Rc::ptr_eq(a, b) {
                    changed = true;
                }
            }
            let is_sym = matches!(name.data, Data::Symbol { .. });
            let id = owned(table, u, name, scope_id);
            // du 330: an empty object pattern is unused when `pure_getters` is `true`.
            let empty_pattern = matches!(&name.data, Data::Destructuring { array: false, names } if names.is_empty())
                && u.cx
                    .is_some_and(|cx| cx.opts.pure_getters == crate::PureGetters::On);
            let in_use = !drop_vars
                || (!is_sym && !empty_pattern)
                || (is_sym && id.is_none_or(|id| u.in_use.contains(&id)));
            if in_use {
                // du 334: an initializer a later write overwrites before any read.
                let value2 = match (value2, id) {
                    (Some(v), Some(id)) if overwritten(u, id, def) => {
                        changed = true;
                        value_effects(&v, u)
                    }
                    (v, _) => v,
                };
                if let (DefKind::Var, Some(id), true) = (kind, id, is_sym) {
                    let dp = ptr(def);
                    let listed = u
                        .var_defs
                        .borrow()
                        .get(&id)
                        .is_some_and(|v| v.contains(&dp));
                    let count = if listed {
                        u.var_defs.borrow().get(&id).map_or(0, |v| v.len())
                    } else {
                        0
                    };
                    let elim = u.eliminated.borrow().get(&id).copied().unwrap_or(0);
                    let idx = u.orig_index.get(&dp).copied().unwrap_or(0);
                    if count > 1 && (value2.is_none() || idx > elim) {
                        if let Some(v) = value2 {
                            let sym = match &name.data {
                                // copy: `make_node(AST_SymbolRef, def.name, def.name)` (du 343)
                                // keeps `thedef`.
                                Data::Symbol {
                                    name: nm, quote, ..
                                } => node(
                                    name,
                                    Data::Symbol {
                                        name: nm.clone(),
                                        kind: SymKind::Ref,
                                        quote: *quote,
                                    },
                                ),
                                _ => Rc::clone(name),
                            };
                            // `assign.transform(tt)`: an overwritten one is its value
                            // (`maintain_this_binding` in the definitions' context).
                            let fixed = u.fixed_ids.borrow().get(&id).copied();
                            if fixed == Some(dp) || fixed.is_none() {
                                let assign = node(
                                    def,
                                    Data::Assign {
                                        op: "=".into(),
                                        left: sym,
                                        right: v,
                                        logical: false,
                                    },
                                );
                                if fixed == Some(dp) {
                                    u.fixed_ids.borrow_mut().insert(id, ptr(&assign));
                                }
                                side.push(assign);
                            } else {
                                side.push(v);
                            }
                        }
                        if let Some(list) = u.var_defs.borrow_mut().get_mut(&id) {
                            list.retain(|p| *p != dp);
                        }
                        *u.eliminated.borrow_mut().entry(id).or_insert(0) += 1;
                        changed = true;
                        continue;
                    }
                }
                match value2 {
                    Some(v) => {
                        let mut v = v;
                        if !side.is_empty() {
                            if !tail.is_empty() {
                                side.push(v);
                                v = seq(def, std::mem::take(&mut side));
                            } else {
                                body.push(simple(n, seq(n, std::mem::take(&mut side))));
                            }
                            changed = true;
                        }
                        let same = value.as_ref().is_some_and(|a| Rc::ptr_eq(a, &v));
                        tail.push(if same {
                            Rc::clone(def)
                        } else {
                            renode(
                                def,
                                Data::VarDef {
                                    name: Rc::clone(name),
                                    value: Some(v),
                                },
                            )
                        });
                    }
                    None => {
                        if !tail.is_empty() {
                            changed = true;
                        }
                        head.push(if value.is_some() {
                            renode(
                                def,
                                Data::VarDef {
                                    name: Rc::clone(name),
                                    value: None,
                                },
                            )
                        } else {
                            Rc::clone(def)
                        });
                    }
                }
            } else if id.is_some_and(|id| is_catch_def(table, id)) {
                // du 369: `sym.orig[0] instanceof AST_SymbolCatch` (a `var` naming the
                // catch parameter): the name stays, its value goes.
                changed = true;
                if let Some(v) = value2 {
                    if let Some(kept) = value_effects(&v, u) {
                        side.push(kept);
                    }
                }
                head.push(if value.is_some() {
                    renode(
                        def,
                        Data::VarDef {
                            name: Rc::clone(name),
                            value: None,
                        },
                    )
                } else {
                    Rc::clone(def)
                });
            } else {
                changed = true;
                if let Some(v) = value2 {
                    if let Some(kept) = value_effects(&v, u) {
                        side.push(kept);
                    }
                }
                if let Some(id) = id {
                    *u.eliminated.borrow_mut().entry(id).or_insert(0) += 1;
                }
            }
        }
        if !changed {
            out.push(Rc::clone(n));
            return;
        }
        if !head.is_empty() || !tail.is_empty() {
            head.extend(tail);
            body.push(renode(
                n,
                Data::Defs {
                    kind: *kind,
                    defs: head,
                    await_: *await_,
                },
            ));
        }
        if !side.is_empty() {
            body.push(simple(n, seq(n, side)));
        }
        out.extend(body);
        return;
    }
    // drop-unused.js `tt` `AST_For`: the init is rewritten like a statement.
    // Side effects of dropped definitions move in front of the loop.
    if let Data::For {
        init: Some(init),
        cond,
        step,
        body,
    } = &n.data
    {
        if matches!(init.data, Data::Defs { .. }) {
            let mut tmp = Vec::new();
            rewrite_stmt(init, table, u, scope_id, drop_vars, drop_funcs, &mut tmp);
            let same = tmp.len() == 1 && Rc::ptr_eq(&tmp[0], init);
            if !same {
                let last = tmp.pop();
                out.extend(tmp);
                let new_init = last.map(|l| match &l.data {
                    Data::Simple { body } => Rc::clone(body),
                    _ => l,
                });
                // The rest is descended too (its definitions are this scope's).
                let go = |c: &N| {
                    rewrite_expr(c, table, u, scope_id, drop_vars, false).unwrap_or_else(|| num0(c))
                };
                let cond = cond.as_ref().map(go);
                let step = step.as_ref().map(go);
                let body = one(body, table, u, scope_id, drop_vars);
                out.push(renode(
                    n,
                    Data::For {
                        init: new_init,
                        cond,
                        step,
                        body,
                    },
                ));
                return;
            }
        }
    }
    // drop-unused.js `tt` `AST_LabeledStatement` with an `AST_For` body: what the loop's
    // init left in front of the loop goes in front of the label.
    if let Data::Labeled { label, body } = &n.data {
        if matches!(body.data, Data::For { .. }) {
            let mut tmp = Vec::new();
            rewrite_stmt(body, table, u, scope_id, drop_vars, drop_funcs, &mut tmp);
            if let Some(last) = tmp.pop() {
                out.extend(tmp);
                let same = Rc::ptr_eq(&last, body);
                out.push(if same {
                    Rc::clone(n)
                } else {
                    renode(
                        n,
                        Data::Labeled {
                            label: Rc::clone(label),
                            body: last,
                        },
                    )
                });
            }
            return;
        }
    }
    // drop-unused.js `AST_DefClass`: an unused class declaration is replaced by its
    // `drop_side_effect_free`, after its own descend.
    if drop_funcs {
        if let Data::Class {
            stmt: true,
            name: Some(name),
            ..
        } = &n.data
        {
            if owned(table, u, name, scope_id).is_some_and(|id| !u.in_use.contains(&id)) {
                if class_pure(n, table, u.cx) {
                    return;
                }
                let kept = rewrite_expr(n, table, u, scope_id, drop_vars, true)
                    .unwrap_or_else(|| Rc::clone(n));
                match u.cx {
                    // `kept == null`: `in_list ? MAP.skip : AST_EmptyStatement`.
                    Some(cx) => out.extend(crate::unary::drop_class_statement(&kept, cx)),
                    None => out.push(kept),
                }
                return;
            }
        }
    }
    if drop_funcs {
        if let Data::Func {
            name: Some(name), ..
        } = &n.data
        {
            if owned(table, u, name, scope_id).is_some_and(|id| !u.in_use.contains(&id)) {
                return;
            }
        }
    }
    if let Some(stmt) = rewrite_expr(n, table, u, scope_id, drop_vars, true) {
        // drop-unused.js `tt` `AST_BlockStatement`: in a list, a block whose
        // statements can all leave it is spliced.
        if let Data::Block { body } = &stmt.data {
            if body.iter().all(evictable) {
                out.extend(body.iter().cloned());
                return;
            }
        }
        out.push(stmt);
    }
}

/// terser `common.js` `can_be_evicted_from_block`.
fn evictable(n: &N) -> bool {
    !matches!(
        n.data,
        Data::Class { stmt: true, .. }
            | Data::Func {
                kind: ast::FuncKind::Decl,
                ..
            }
            | Data::Defs {
                kind: DefKind::Let | DefKind::Const | DefKind::Using,
                ..
            }
            | Data::Import { .. }
            | Data::Export { .. }
    )
}

/// Pass 3 `tt` for `assign_as_unused`. `discarded` is `!is_used_in_expression`.
/// `None` is `MAP.skip` in a list; a caller with a single slot puts `0` there.
/// Inside a nested scope (`scope !== self`, `u.nested`) only the `assign_as_unused`
/// rule and the `after` sequence cleanup apply.
#[inline(always)]
fn rewrite_expr(
    n: &N,
    table: &SymTable,
    u: &Use,
    scope_id: Option<usize>,
    drop_vars: bool,
    discarded: bool,
) -> Option<N> {
    // Nothing to rewrite in a node without children.
    if childless(n) {
        return Some(Rc::clone(n));
    }
    rewrite_node(n, table, u, scope_id, drop_vars, discarded)
}

fn rewrite_node(
    n: &N,
    table: &SymTable,
    u: &Use,
    scope_id: Option<usize>,
    drop_vars: bool,
    discarded: bool,
) -> Option<N> {
    if drop_vars {
        if let Some(sym) = assign_as_unused_tt(n, u) {
            // Only this scope's bindings (the port runs a pass per block scope).
            if let Some(id) = owned(table, u, sym, scope_id) {
                let in_use = u.in_use.contains(&id);
                if let Data::Assign { right, .. } = &n.data {
                    if !in_use || overwritten(u, id, n) {
                        let rhs = rewrite_expr(right, table, u, scope_id, drop_vars, false)
                            .unwrap_or_else(|| num0(right));
                        if !in_use && !side_effects(&rhs, u) && discarded {
                            return None;
                        }
                        return Some(rhs);
                    }
                } else if !in_use {
                    return None;
                }
            }
        }
    }
    let nested = u.nested.get() > 0;
    let go = |c: &N, discarded: bool| {
        rewrite_expr(c, table, u, scope_id, drop_vars, discarded).unwrap_or_else(|| num0(c))
    };
    // A statement in a single slot (`in_list` false): several results become a block,
    // none an empty statement. Nested, statements are only descended.
    let slot = |c: &N| {
        if nested {
            go(c, true)
        } else {
            one(c, table, u, scope_id, drop_vars)
        }
    };
    // `None`: every statement came back as it was.
    let list = |body: &[N]| -> Option<Vec<N>> {
        if nested {
            return map_same(body, |c| go(c, true));
        }
        let mut stmts = Vec::new();
        for stmt in body {
            rewrite_stmt(
                stmt,
                table,
                u,
                scope_id,
                drop_vars,
                u.drop_funcs,
                &mut stmts,
            );
        }
        (!same_list(&stmts, body)).then_some(stmts)
    };
    let same = |a: &N, b: &N| Rc::ptr_eq(a, b);
    // Each arm gives the node itself when its children came back as they were.
    let data = match &n.data {
        // `is_used_in_expression`: a statement's expression is discarded. A single
        // slot that loses its expression holds `0` (`make_node(AST_Number, ...)`).
        Data::Simple { body } => {
            let b = go(body, true);
            if same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::Simple { body: b }
        }
        Data::Return { value } => {
            let v = value.as_ref().map(|v| go(v, false));
            if same_opt(&v, value) {
                return Some(Rc::clone(n));
            }
            Data::Return { value: v }
        }
        Data::Throw { value } => {
            let v = go(value, false);
            if same(&v, value) {
                return Some(Rc::clone(n));
            }
            Data::Throw { value: v }
        }
        Data::Unary { op, expr, prefix } => {
            // `void` discards its operand; `typeof + - ! ~` pass the context on.
            let inner = match op.as_str() {
                "void" => true,
                "typeof" | "+" | "-" | "!" | "~" => discarded,
                _ => false,
            };
            let operand = go(expr, inner);
            let operand = if op == "delete" {
                keep_this(expr, operand, true)
            } else {
                operand
            };
            if same(&operand, expr) {
                return Some(Rc::clone(n));
            }
            Data::Unary {
                op: op.clone(),
                expr: operand,
                prefix: *prefix,
            }
        }
        Data::Binary { op, left, right } => {
            let (l, r) = (go(left, false), go(right, false));
            if same(&l, left) && same(&r, right) {
                return Some(Rc::clone(n));
            }
            Data::Binary {
                op: op.clone(),
                left: l,
                right: r,
            }
        }
        // `(d = x)[0] = 1`: the target's object is an expression too.
        Data::Assign {
            op,
            left,
            right,
            logical,
        } => {
            let l = if matches!(left.data, Data::Dot { .. } | Data::Sub { .. }) {
                go(left, false)
            } else {
                Rc::clone(left)
            };
            let r = go(right, false);
            if same(&l, left) && same(&r, right) {
                return Some(Rc::clone(n));
            }
            Data::Assign {
                op: op.clone(),
                left: l,
                right: r,
                logical: *logical,
            }
        }
        Data::Seq { exprs } => {
            return rewrite_seq(n, exprs, table, u, scope_id, drop_vars, discarded, false)
        }
        Data::Call {
            expr,
            args,
            optional,
            is_new,
        } => {
            let callee = match &expr.data {
                Data::Seq { exprs } => {
                    rewrite_seq(expr, exprs, table, u, scope_id, drop_vars, false, true)
                        .unwrap_or_else(|| num0(expr))
                }
                _ => go(expr, false),
            };
            let callee = keep_this(expr, callee, false);
            let a = map_same(args, |a| go(a, false));
            if same(&callee, expr) && a.is_none() {
                return Some(Rc::clone(n));
            }
            Data::Call {
                expr: callee,
                args: a.unwrap_or_else(|| args.clone()),
                optional: *optional,
                is_new: *is_new,
            }
        }
        Data::Dot {
            expr,
            prop,
            optional,
            quote,
            private,
        } => {
            let e = go(expr, false);
            if same(&e, expr) {
                return Some(Rc::clone(n));
            }
            Data::Dot {
                expr: e,
                prop: prop.clone(),
                optional: *optional,
                quote: *quote,
                private: *private,
            }
        }
        Data::Sub {
            expr,
            prop,
            optional,
        } => {
            let (e, p) = (go(expr, false), go(prop, false));
            if same(&e, expr) && same(&p, prop) {
                return Some(Rc::clone(n));
            }
            Data::Sub {
                expr: e,
                prop: p,
                optional: *optional,
            }
        }
        Data::Object { props } => match map_same(props, |p| go(p, false)) {
            Some(props) => Data::Object { props },
            None => return Some(Rc::clone(n)),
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
            let k = match key {
                Key::Computed(e) => Some(go(e, false)),
                _ => None,
            };
            let v = go(value, false);
            let key_same = match (&k, key) {
                (Some(m), Key::Computed(e)) => same(m, e),
                _ => true,
            };
            if key_same && same(&v, value) {
                return Some(Rc::clone(n));
            }
            Data::Prop {
                method: *method,
                key: match k {
                    Some(m) => Key::Computed(m),
                    None => key.clone(),
                },
                value: v,
                static_: *static_,
                private: *private,
                generator: *generator,
                async_: *async_,
            }
        }
        Data::Array { elements } => match map_same(elements, |e| go(e, false)) {
            Some(elements) => Data::Array { elements },
            None => return Some(Rc::clone(n)),
        },
        Data::Cond { cond, cons, alt } => {
            let (c, t, a) = (go(cond, false), go(cons, false), go(alt, false));
            if same(&c, cond) && same(&t, cons) && same(&a, alt) {
                return Some(Rc::clone(n));
            }
            Data::Cond {
                cond: c,
                cons: t,
                alt: a,
            }
        }
        Data::If { cond, body, alt } => {
            let (c, b, a) = (go(cond, false), slot(body), alt.as_ref().map(|a| slot(a)));
            if same(&c, cond) && same(&b, body) && same_opt(&a, alt) {
                return Some(Rc::clone(n));
            }
            Data::If {
                cond: c,
                body: b,
                alt: a,
            }
        }
        Data::Block { body } => match list(body) {
            Some(body) => Data::Block { body },
            None => return Some(Rc::clone(n)),
        },
        Data::Try {
            body,
            catch,
            finally,
        } => {
            let (b, c, f) = (
                slot(body),
                catch.as_ref().map(|c| slot(c)),
                finally.as_ref().map(|f| slot(f)),
            );
            if same(&b, body) && same_opt(&c, catch) && same_opt(&f, finally) {
                return Some(Rc::clone(n));
            }
            Data::Try {
                body: b,
                catch: c,
                finally: f,
            }
        }
        Data::Catch { arg, body } => {
            let b = slot(body);
            if same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::Catch {
                arg: arg.clone(),
                body: b,
            }
        }
        Data::Finally { body } => {
            let b = slot(body);
            if same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::Finally { body: b }
        }
        Data::While { cond, body } => {
            let (c, b) = (go(cond, false), slot(body));
            if same(&c, cond) && same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::While { cond: c, body: b }
        }
        Data::Do { body, cond } => {
            let (b, c) = (slot(body), go(cond, false));
            if same(&c, cond) && same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::Do { body: b, cond: c }
        }
        Data::For {
            init,
            cond,
            step,
            body,
        } => {
            let i = init.as_ref().map(|i| {
                if matches!(i.data, Data::Defs { .. }) && !nested {
                    Rc::clone(i)
                } else {
                    go(i, false)
                }
            });
            let c = cond.as_ref().map(|c| go(c, false));
            let st = step.as_ref().map(|c| go(c, false));
            let b = slot(body);
            if same_opt(&i, init) && same_opt(&c, cond) && same_opt(&st, step) && same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::For {
                init: i,
                cond: c,
                step: st,
                body: b,
            }
        }
        Data::ForIn { init, object, body } => {
            let (o, b) = (go(object, false), slot(body));
            if same(&o, object) && same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::ForIn {
                init: Rc::clone(init),
                object: o,
                body: b,
            }
        }
        Data::ForOf {
            init,
            object,
            body,
            await_,
        } => {
            let (o, b) = (go(object, false), slot(body));
            if same(&o, object) && same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::ForOf {
                init: Rc::clone(init),
                object: o,
                body: b,
                await_: *await_,
            }
        }
        Data::Labeled { label, body } => {
            let b = slot(body);
            if same(&b, body) {
                return Some(Rc::clone(n));
            }
            Data::Labeled {
                label: Rc::clone(label),
                body: b,
            }
        }
        Data::Switch { expr, body } => {
            let e = go(expr, false);
            let arms = map_same(body, |c| go(c, false));
            if same(&e, expr) && arms.is_none() {
                return Some(Rc::clone(n));
            }
            Data::Switch {
                expr: e,
                body: arms.unwrap_or_else(|| body.clone()),
            }
        }
        Data::Case { expr, body } => {
            let e = go(expr, false);
            let stmts = list(body);
            if same(&e, expr) && stmts.is_none() {
                return Some(Rc::clone(n));
            }
            Data::Case {
                expr: e,
                body: stmts.unwrap_or_else(|| body.clone()),
            }
        }
        Data::Default { body } => match list(body) {
            Some(body) => Data::Default { body },
            None => return Some(Rc::clone(n)),
        },
        Data::Template { segments } => {
            let mut changed = false;
            let mut mapped: Vec<N> = Vec::new();
            for seg in segments {
                if let Seg::Expr(e) = seg {
                    let m = go(e, false);
                    changed |= !same(&m, e);
                    mapped.push(m);
                }
            }
            if !changed {
                return Some(Rc::clone(n));
            }
            let mut mapped = mapped.into_iter();
            Data::Template {
                segments: segments
                    .iter()
                    .map(|seg| match seg {
                        Seg::Expr(e) => Seg::Expr(mapped.next().unwrap_or_else(|| Rc::clone(e))),
                        other => other.clone(),
                    })
                    .collect(),
            }
        }
        // `scope = node; descend(node, this)`: a nested scope's statements are only
        // descended. A parameter default or a class part is an expression in it.
        Data::Func { .. } | Data::Class { .. } => {
            // In a nested scope only a write of one of this scope's names is rewritten, and
            // a sequence cut short: a function stays when its bind noted no such sequence
            // and none of the names it writes is this scope's.
            let quiet = matches!(n.data, Data::Func { .. })
                && syms::kept_writes(n, |writes| {
                    !writes.iter().any(|w| {
                        table
                            .def_of_id(*w)
                            .is_some_and(|id| owned_def(table, u, id, scope_id).is_some())
                    })
                })
                .unwrap_or(false);
            if quiet && !cfg!(debug_assertions) {
                return Some(Rc::clone(n));
            }
            u.nested.set(u.nested.get() + 1);
            let out = ast::map_children_same(n, &mut |c| go(c, false));
            u.nested.set(u.nested.get() - 1);
            debug_assert!(
                !quiet || Rc::ptr_eq(&out, n),
                "drop_unused: pass 3 changed a function that writes nothing outside"
            );
            return Some(out);
        }
        _ => return Some(ast::map_children_same(n, &mut |c| go(c, false))),
    };
    Some(renode(n, data))
}

/// A sequence in pass 3, then `after`: none left is `MAP.skip` (`None`), one is that
/// expression. `callee`: the sequence is a call's callee, where `(0, x.y)()` keeps its
/// first element (`is_used_in_expression`, `requires_sequence_to_maintain_binding`).
#[allow(clippy::too_many_arguments)]
fn rewrite_seq(
    n: &N,
    exprs: &[N],
    table: &SymTable,
    u: &Use,
    scope_id: Option<usize>,
    drop_vars: bool,
    discarded: bool,
    callee: bool,
) -> Option<N> {
    let last = exprs.len().saturating_sub(1);
    let keep_first = callee && exprs.len() == 2 && binding_sensitive(&exprs[1]);
    let out: Vec<N> = exprs
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            rewrite_expr(
                e,
                table,
                u,
                scope_id,
                drop_vars,
                if i == last {
                    discarded
                } else {
                    !(keep_first && i == 0)
                },
            )
        })
        .collect();
    match out.len() {
        0 => None,
        1 => out.into_iter().next(),
        _ if same_list(&out, exprs) => Some(Rc::clone(n)),
        _ => Some(renode(n, Data::Seq { exprs: out })),
    }
}

/// `requires_sequence_to_maintain_binding` on the value: a property access, an
/// optional chain or `eval`.
fn binding_sensitive(v: &N) -> bool {
    matches!(
        v.data,
        Data::Dot { .. } | Data::Sub { .. } | Data::Chain { .. }
    ) || matches!(&v.data, Data::Symbol { kind: SymKind::Ref, name, .. } if name == "eval")
}

/// terser `assign_as_unused` in pass 3: `=` of a symbol, or a `WRITE_ONLY`
/// compound assignment or update (`drop_side_effect_free` flagged its value as unused).
fn assign_as_unused_tt<'a>(n: &'a N, u: &Use) -> Option<&'a N> {
    let write_only = || u.cx.is_some_and(|cx| cx.is_write_only(n));
    let sym = match &n.data {
        Data::Assign {
            op,
            left,
            logical: false,
            ..
        } if is_ref(left) && (op == "=" || write_only()) => left,
        Data::Unary { op, expr, .. }
            if matches!(op.as_str(), "++" | "--") && is_ref(expr) && write_only() =>
        {
            expr
        }
        _ => return None,
    };
    // `r_keep_assign.test(compressor.option("unused")) ? return_false : ..`
    if keep_assign() {
        return None;
    }
    Some(sym)
}

/// `node.has_side_effects(compressor)`, or the port's estimate outside a compress pass.
fn side_effects(n: &N, u: &Use) -> bool {
    match u.cx {
        Some(cx) => crate::unary::may_side_effect(n, cx),
        None => has_side_effects(n),
    }
}

fn name_read(body: &[N], args: &[N], table: &SymTable, id: usize) -> bool {
    fn rec(n: &N, table: &SymTable, id: usize) -> bool {
        if matches!(
            n.data,
            Data::Symbol {
                kind: SymKind::Ref,
                ..
            }
        ) && def_id(table, n) == Some(id)
        {
            return true;
        }
        let mut hit = false;
        ast::walk_children(n, &mut |c| hit = hit || rec(c, table, id));
        hit
    }
    body.iter().chain(args.iter()).any(|s| rec(s, table, id))
}

/// A statement slot: several results become a block, none an empty statement.
fn one(n: &N, table: &SymTable, u: &Use, scope_id: Option<usize>, drop_vars: bool) -> N {
    // Not a list: a block stays a block (`in_list` is false in terser).
    if matches!(n.data, Data::Block { .. }) {
        return rewrite_expr(n, table, u, scope_id, drop_vars, true)
            .unwrap_or_else(|| node(n, Data::Empty));
    }
    let mut out = Vec::new();
    rewrite_stmt(n, table, u, scope_id, drop_vars, u.drop_funcs, &mut out);
    match out.len() {
        0 => node(n, Data::Empty),
        1 => out.pop().unwrap(),
        _ => {
            let span = match &n.data {
                Data::For {
                    init: Some(init), ..
                } => init,
                _ => n,
            };
            node(span, Data::Block { body: out })
        }
    }
}

/// `!AST_Class.has_side_effects`: no `extends` with effects, no static block,
/// computed key, or static initializer with effects. A read of an undeclared
/// name may throw (`AST_SymbolRef.has_side_effects`).
fn class_pure(n: &N, table: &SymTable, cx: Option<&crate::Cx>) -> bool {
    let Data::Class { extends, props, .. } = &n.data else {
        return true;
    };
    // Inside a compress pass, the compressor's `has_side_effects` (`pure_getters`).
    let effects = |e: &N| match cx {
        Some(cx) => crate::unary::may_side_effect(e, cx),
        None => has_side_effects(e) || reads_undeclared(e, table),
    };
    if extends.as_ref().is_some_and(effects) {
        return false;
    }
    props.iter().all(|p| match &p.data {
        Data::StaticBlock { body } => body.is_empty(),
        Data::Field {
            key,
            value,
            static_,
            ..
        } => {
            !matches!(key, Key::Computed(k) if effects(k))
                && !(*static_ && value.as_ref().is_some_and(effects))
        }
        Data::Prop {
            key: Key::Computed(k),
            ..
        } => !effects(k),
        _ => true,
    })
}

/// A read, outside nested functions, of an undeclared global other than the ones
/// terser's `pure_prop_access_globals` lets through.
fn reads_undeclared(n: &N, table: &SymTable) -> bool {
    match &n.data {
        Data::Symbol {
            kind: SymKind::Ref,
            name,
            ..
        } => {
            def_id(table, n).is_some_and(|id| table.defs[id].undeclared)
                && !matches!(
                    name.as_str(),
                    "Number" | "String" | "Array" | "Object" | "Function" | "Promise"
                )
        }
        Data::Func { .. } | Data::Class { .. } => false,
        _ => {
            let mut hit = false;
            ast::walk_children(n, &mut |c| hit = hit || reads_undeclared(c, table));
            hit
        }
    }
}

/// terser `AST_Class.visit_nondeferred_class_parts`: `extends`, static blocks,
/// computed keys and static initializers.
fn class_nondeferred_parts(n: &N, f: &mut dyn FnMut(&N)) {
    let Data::Class { extends, props, .. } = &n.data else {
        return;
    };
    if let Some(e) = extends {
        f(e);
    }
    for p in props {
        match &p.data {
            Data::StaticBlock { .. } => f(p),
            Data::Field {
                key,
                value,
                static_,
                ..
            } => {
                if let Key::Computed(k) = key {
                    f(k);
                }
                if let (true, Some(v)) = (*static_, value) {
                    f(v);
                }
            }
            Data::Prop {
                key: Key::Computed(k),
                ..
            } => f(k),
            _ => {}
        }
    }
}

/// terser `AST_Class.is_self_referential`: a part that runs at definition time reads
/// the class name or the class's `this` (not inside a non-arrow function).
fn class_self_referential(n: &N, table: &SymTable) -> bool {
    fn rec(n: &N, table: &SymTable, this_id: Option<usize>, class_this: bool) -> bool {
        match &n.data {
            Data::This => class_this,
            Data::Symbol {
                kind: SymKind::Ref, ..
            } => this_id.is_some() && def_id(table, n) == this_id,
            Data::Func { kind, .. } if *kind != ast::FuncKind::Arrow => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c, table, this_id, false));
                hit
            }
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit = hit || rec(c, table, this_id, class_this));
                hit
            }
        }
    }
    let Data::Class { name, .. } = &n.data else {
        return false;
    };
    let this_id = name.as_ref().and_then(|nm| def_id(table, nm));
    let mut hit = false;
    class_nondeferred_parts(n, &mut |c| hit = hit || rec(c, table, this_id, true));
    hit
}

/// terser `maintain_this_binding(parent, node, assignee)` for an unused
/// assignment that became its value: as a callee (or `delete` operand) the
/// value keeps a `(0, ...)` so it is not called as a method.
fn keep_this(orig: &N, val: N, delete: bool) -> N {
    let dropped =
        matches!(orig.data, Data::Assign { .. }) && !matches!(val.data, Data::Assign { .. });
    let needs = delete
        || matches!(
            val.data,
            Data::Dot { .. } | Data::Sub { .. } | Data::Chain { .. }
        )
        || matches!(&val.data, Data::Symbol { kind: SymKind::Ref, name, .. } if name == "eval");
    if dropped && needs {
        seq(orig, vec![num0(orig), val])
    } else {
        val
    }
}

fn seq(span: &N, mut exprs: Vec<N>) -> N {
    if exprs.len() == 1 {
        return exprs.pop().unwrap();
    }
    node(span, Data::Seq { exprs })
}

/// `var` definitions of this scope, outside nested functions and classes. A `var`
/// naming an enclosing `catch` parameter is that parameter's (`syms.rs`).
///
/// terser binds once per pass: a `var` that named a catch parameter keeps that
/// definition after the `try` is gone (dead code after a `return`), and is not one of
/// the parameter's `var_defs`.
fn collect_var_defs(
    n: &N,
    table: &SymTable,
    cx: Option<&crate::Cx>,
    out: &mut HashMap<usize, Vec<usize>>,
) {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } => {}
        Data::Defs {
            kind: DefKind::Var,
            defs,
            ..
        } => {
            for d in defs {
                if let Data::VarDef { name, value } = &d.data {
                    let stale_catch = cx
                        .and_then(|cx| cx.syms.as_ref())
                        .and_then(|t| t.def_of(name).map(|id| is_catch_def(t, id)))
                        .unwrap_or(false);
                    if let Some(id) =
                        def_id(table, name).filter(|id| !stale_catch || is_catch_def(table, *id))
                    {
                        out.entry(id).or_default().push(ptr(d));
                    }
                    if let Some(v) = value {
                        collect_var_defs(v, table, cx, out);
                    }
                }
            }
        }
        _ => ast::walk_children(n, &mut |c| collect_var_defs(c, table, cx, out)),
    }
}

/// `node_def.scope.get_defun_scope().variables.get(node_def.name)`.
fn function_def_named(table: &SymTable, id: usize) -> Option<usize> {
    let d = &table.defs[id];
    let fs = *table.fn_of.get(d.scope)?;
    table
        .scope_defs
        .get(&fs)?
        .iter()
        .copied()
        .find(|&o| o != id && table.defs[o].name == d.name)
}

/// A catch parameter's definition (`orig[0] instanceof AST_SymbolCatch`).
fn is_catch_def(table: &SymTable, id: usize) -> bool {
    table.defs[id].block_scoped && !table.defs[id].lexical
}

/// The parameter names under a parameter (`AST_SymbolFunarg`, also inside patterns),
/// by symbol node pointer.
fn collect_funargs(n: &N, table: &SymTable, out: &mut HashMap<usize, Vec<usize>>) {
    match &n.data {
        Data::Symbol {
            kind: SymKind::Funarg,
            ..
        } => {
            if let Some(id) = def_id(table, n) {
                out.entry(id).or_default().push(ptr(n));
            }
        }
        Data::Func { .. } | Data::Class { .. } => {}
        _ => ast::walk_children(n, &mut |c| collect_funargs(c, table, out)),
    }
}

fn mark_names(n: &N, table: &SymTable, u: &mut Use) {
    if let Some(id) = def_id(table, n) {
        u.in_use.insert(id);
    }
    ast::walk_children(n, &mut |c| mark_names(c, table, u));
}

/// `node.uses_arguments` as the pass's scope analysis set it: dead code that read
/// `arguments` and is gone by the time `drop_unused` runs still counts.
fn sticky_uses_arguments(func: &N, cx: Option<&crate::Cx>) -> bool {
    cx.and_then(|cx| cx.lambda_uses_arguments(func))
        .unwrap_or(false)
}

/// `node.uses_arguments`: the plain parameters (`AST_SymbolDeclaration`) are in use.
fn uses_arguments_params(args: &[N], scope: usize, table: &SymTable, sticky: bool, u: &mut Use) {
    if !sticky
        && !table
            .scope_uses_arguments
            .get(scope)
            .copied()
            .unwrap_or(false)
    {
        return;
    }
    for a in args {
        if matches!(a.data, Data::Symbol { .. }) {
            if let Some(id) = def_id(table, a) {
                u.in_use.insert(id);
            }
        }
    }
}

fn contains_with(stmts: &[N]) -> bool {
    fn rec(n: &N) -> bool {
        match &n.data {
            Data::With { .. } => true,
            // A nested `with` sets `uses_with` on the enclosing scope, so `pinned()` is true.
            Data::Func { body, .. } => body.iter().any(rec),
            _ => {
                let mut hit = false;
                ast::walk_children(n, &mut |c| hit |= rec(c));
                hit
            }
        }
    }
    stmts.iter().any(rec)
}

fn has_side_effects(n: &N) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::BigInt { .. }
        | Data::RegExp { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::This
        | Data::Infinity => false,
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => false,
        Data::Unary { op, expr, .. }
            if matches!(op.as_str(), "!" | "~" | "+" | "-" | "void" | "typeof") =>
        {
            has_side_effects(expr)
        }
        Data::Binary { left, right, .. } => has_side_effects(left) || has_side_effects(right),
        Data::Func { .. } => false,
        // terser `may_throw_on_access`: `arguments` in a function does not throw on a
        // property read (a declaration this pass drops is in a function or the toplevel).
        Data::Dot {
            expr,
            optional: false,
            ..
        } if is_arguments(expr) => false,
        Data::Sub {
            expr,
            prop,
            optional: false,
        } if is_arguments(expr) => has_side_effects(prop),
        // An array or object literal runs its elements and property values.
        Data::Array { elements } => elements
            .iter()
            .any(|e| !matches!(e.data, Data::Hole) && has_side_effects(e)),
        Data::Object { props } => props.iter().any(|p| match &p.data {
            Data::Prop {
                key, value, method, ..
            } => {
                matches!(key, Key::Computed(k) if has_side_effects(k))
                    || (method.is_none() && has_side_effects(value))
            }
            _ => true,
        }),
        _ => true,
    }
}

fn is_arguments(n: &N) -> bool {
    matches!(&n.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "arguments")
}

/// terser `drop_unused` run on a class expression itself (`AST_Class` is an
/// `AST_Scope`, so `before` calls it after the class is optimized): its name
/// goes when nothing in the class reads it. `None` when it stays.
pub(crate) fn drop_class_name(n: &N, table: &SymTable) -> Option<N> {
    let Data::Class {
        stmt: false,
        name: Some(nm),
        extends,
        props,
    } = &n.data
    else {
        return None;
    };
    if let Data::Symbol { name, .. } = &nm.data {
        if keep_classname(name) {
            return None;
        }
    }
    let read = match def_id(table, nm) {
        Some(id) => props
            .iter()
            .chain(extends.iter())
            .any(|p| name_read(std::slice::from_ref(p), &[], table, id)),
        // An inlined declaration's copy has a new name node (`reduce_vars`
        // `lambda_copy`); its references inside are still by that name.
        None => {
            let Data::Symbol { name, .. } = &nm.data else {
                return None;
            };
            let mut hit = false;
            for p in props.iter().chain(extends.iter()) {
                ast::walk(p, &mut |c| {
                    hit |= matches!(&c.data, Data::Symbol { kind: SymKind::Ref, name: r, .. } if r == name);
                    hit
                });
            }
            hit
        }
    };
    if read {
        return None;
    }
    Some(n.rebuild(Data::Class {
        stmt: false,
        name: None,
        extends: extends.clone(),
        props: props.clone(),
    }))
}

fn def_id(table: &SymTable, n: &N) -> Option<usize> {
    table.def_of(n)
}

fn is_ref(n: &N) -> bool {
    matches!(
        n.data,
        Data::Symbol {
            kind: SymKind::Ref,
            ..
        }
    )
}

fn num0(orig: &N) -> N {
    node(
        orig,
        Data::Number {
            value: 0.0,
            raw: "0".into(),
        },
    )
}

fn simple(orig: &N, body: N) -> N {
    node(orig, Data::Simple { body })
}

fn ptr(n: &N) -> usize {
    Rc::as_ptr(n) as usize
}

/// new: terser `make_node(X, orig, ..)`.
fn node(orig: &N, data: Data) -> N {
    Node::make(orig, data)
}

/// keep: drop-unused.js's `TreeTransformer` edits in place: the scope walk and `descend`,
/// `node.definitions = ..` (du 391), a kept definition's `def.value = ..` and the `for`
/// init (du 419-425).
fn renode(orig: &N, data: Data) -> N {
    orig.rebuild(data)
}

/// `xs` with `f` applied to each; `None` when every result is the element it came from.
fn map_same(xs: &[N], mut f: impl FnMut(&N) -> N) -> Option<Vec<N>> {
    let mut out: Option<Vec<N>> = None;
    for (i, x) in xs.iter().enumerate() {
        let m = f(x);
        match &mut out {
            Some(v) => v.push(m),
            None => {
                if !Rc::ptr_eq(&m, x) {
                    let mut v = Vec::with_capacity(xs.len());
                    v.extend(xs[..i].iter().cloned());
                    v.push(m);
                    out = Some(v);
                }
            }
        }
    }
    out
}

fn same_opt(a: &Option<N>, b: &Option<N>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

/// The scope walk below a node that is no scope of its own. A node whose children all come
/// back as they were is returned itself (the pass leaves most of the tree alone).
fn map_scope(
    n: &N,
    data: &Data,
    table: &SymTable,
    drop_vars: bool,
    drop_funcs: bool,
    cx: Option<&crate::Cx>,
) -> N {
    let go = |c: &N| scope(c, table, drop_vars, drop_funcs, cx);
    let same = |a: &N, b: &N| Rc::ptr_eq(a, b);
    let rebuilt = match data {
        Data::Simple { body } => {
            let b = go(body);
            if same(&b, body) {
                return Rc::clone(n);
            }
            Data::Simple { body: b }
        }
        Data::Return { value } => {
            let v = value.as_ref().map(go);
            if same_opt(&v, value) {
                return Rc::clone(n);
            }
            Data::Return { value: v }
        }
        Data::Throw { value } => {
            let v = go(value);
            if same(&v, value) {
                return Rc::clone(n);
            }
            Data::Throw { value: v }
        }
        Data::If { cond, body, alt } => {
            let (c, b, a) = (go(cond), go(body), alt.as_ref().map(go));
            if same(&c, cond) && same(&b, body) && same_opt(&a, alt) {
                return Rc::clone(n);
            }
            Data::If {
                cond: c,
                body: b,
                alt: a,
            }
        }
        Data::Binary { op, left, right } => {
            let (l, r) = (go(left), go(right));
            if same(&l, left) && same(&r, right) {
                return Rc::clone(n);
            }
            Data::Binary {
                op: op.clone(),
                left: l,
                right: r,
            }
        }
        Data::Cond { cond, cons, alt } => {
            let (c, t, a) = (go(cond), go(cons), go(alt));
            if same(&c, cond) && same(&t, cons) && same(&a, alt) {
                return Rc::clone(n);
            }
            Data::Cond {
                cond: c,
                cons: t,
                alt: a,
            }
        }
        Data::Call {
            expr,
            args,
            optional,
            is_new,
        } => {
            let e = go(expr);
            let a = map_same(args, go);
            if same(&e, expr) && a.is_none() {
                return Rc::clone(n);
            }
            Data::Call {
                expr: e,
                args: a.unwrap_or_else(|| args.clone()),
                optional: *optional,
                is_new: *is_new,
            }
        }
        Data::Unary { op, expr, prefix } => {
            let e = go(expr);
            if same(&e, expr) {
                return Rc::clone(n);
            }
            Data::Unary {
                op: op.clone(),
                expr: e,
                prefix: *prefix,
            }
        }
        Data::Seq { exprs } => match map_same(exprs, go) {
            Some(exprs) => Data::Seq { exprs },
            None => return Rc::clone(n),
        },
        Data::Class {
            stmt,
            name,
            extends,
            props,
        } => {
            // drop-unused.js: an `AST_ClassExpression` name nothing reads is
            // removed (`keep_classnames` off).
            let name2 = match (stmt, name) {
                (false, Some(nm))
                    if def_id(table, nm).is_some_and(|id| {
                        !keep_classname(&table.defs[id].name)
                            && !props
                                .iter()
                                .chain(extends.iter())
                                .any(|p| name_read(std::slice::from_ref(p), &[], table, id))
                    }) =>
                {
                    None
                }
                _ => name.clone(),
            };
            let ext = extends.as_ref().map(go);
            let ps = map_same(props, go);
            if same_opt(&name2, name) && same_opt(&ext, extends) && ps.is_none() {
                return Rc::clone(n);
            }
            Data::Class {
                stmt: *stmt,
                name: name2,
                extends: ext,
                props: ps.unwrap_or_else(|| props.clone()),
            }
        }
        Data::Object { props } => match map_same(props, go) {
            Some(props) => Data::Object { props },
            None => return Rc::clone(n),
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
            let v = go(value);
            if same(&v, value) {
                return Rc::clone(n);
            }
            Data::Prop {
                method: *method,
                key: key.clone(),
                value: v,
                static_: *static_,
                private: *private,
                generator: *generator,
                async_: *async_,
            }
        }
        // Every other node: descend so nested scopes and blocks are reached.
        _ => return ast::map_children_same(n, &mut |c| go(c)),
    };
    renode(n, rebuilt)
}
