//! terser `lib/compress/index.js` `AST_Scope.hoist_properties` and `hoist_declarations`.
//!
//! Both run at the start of `Compressor.before`, before the scope is descended.

use ast::fx::{FxHashMap as HashMap, FxHashSet as HashSet};
use ast::{Data, DefKind, FuncKind, Key, Node, SymKind, N};
use std::rc::Rc;

use crate::syms::{self, SingleUse, SymTable};
use crate::TopRetain;

thread_local! {
    /// Symbols `hoist_properties` made: (new name, original def, node).
    /// terser `self.def_variable(new_var)` gives each name a definition.
    static CREATED: std::cell::RefCell<Vec<(String, usize, N)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The symbols the last `hoist` made, for the caller to define.
pub fn take_created() -> Vec<(String, usize, N)> {
    CREATED.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

thread_local! {
    /// The names of the `var` definitions `hoist_declarations` turned into assignments
    /// (`to_assignments`), and whether the definition had a value.
    static ASSIGNED: std::cell::RefCell<Vec<(N, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The definitions the last `hoist` passed through `to_assignments`, for the caller to
/// update: `eliminated++` and `replaced--` on each, and with a value
/// `name.definition().fixed = false` under `reduce_vars`.
pub fn take_assigned() -> Vec<(N, bool)> {
    ASSIGNED.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

pub fn hoist(
    n: &N,
    hoist_props: bool,
    hoist_funs: bool,
    hoist_vars: bool,
    toplevel_vars: bool,
    top_retain: Option<&TopRetain>,
    table: Option<&SymTable>,
) -> N {
    let n = if hoist_props {
        hoist_properties(n, toplevel_vars, top_retain, table)
    } else {
        Rc::clone(n)
    };
    if hoist_funs || hoist_vars {
        hoist_declarations(&n, hoist_funs, hoist_vars)
    } else {
        n
    }
}

/// terser `index.js` `AST_Scope.hoist_declarations`.
fn hoist_declarations(n: &N, hoist_funs: bool, hoist_vars: bool) -> N {
    let Some(orig_body) = scope_body(n) else {
        return Rc::clone(n);
    };
    // `walk(self, ..)` counts the `var` statements outside nested scopes.
    let mut h = Hoister {
        hoist_funs,
        hoist_vars: hoist_vars && count_vars(orig_body) > 1,
        dirs: Vec::new(),
        hoisted: Vec::new(),
        vars: Vec::new(),
        vars_found: 0,
    };
    // `self.transform(tt)`: the parameters hold nothing it rewrites; only body
    // statements are a direct child (`tt.parent() === self`).
    let mut body: Vec<N> = orig_body
        .iter()
        .map(|c| h.rewrite(c, Parent::Scope))
        .collect();
    if h.vars_found > 0 {
        // Collect only vars which don't show up in self's arguments list.
        let mut params: HashSet<String> = HashSet::default();
        if let Data::Func { args, .. } = &n.data {
            for arg in args {
                match &arg.data {
                    Data::Symbol { name, .. } => {
                        params.insert(name.clone());
                    }
                    Data::Destructuring { .. } => collect_decl_names(arg, &mut params),
                    // `args_as_names` lists a default or a rest parameter as the node
                    // itself, which has no `name`: `var a` for `(a = 1)` is kept.
                    _ => {}
                }
            }
        }
        // `vars.forEach`: `def.clone()` with no value.
        let mut defs: Vec<(String, N, bool)> = Vec::new();
        for (name, def) in std::mem::take(&mut h.vars) {
            if params.contains(&name) {
                continue;
            }
            let Data::VarDef { name: sym, .. } = &def.data else {
                continue;
            };
            let copy = vardef(&def, sym, None);
            defs.push((name, copy, false));
        }
        if !defs.is_empty() {
            // Try to merge in assignments.
            let i = 0;
            while i < body.len() {
                if let Data::Simple { body: expr } = &body[i].data {
                    let expr = Rc::clone(expr);
                    if let Some(idx) = assign_target(&expr, &defs) {
                        if defs[idx].2 {
                            break;
                        }
                        let Data::Assign { right, .. } = &expr.data else {
                            unreachable!()
                        };
                        merge_value(&mut defs, idx, right);
                        body.remove(i);
                        continue;
                    }
                    if let Data::Seq { exprs } = &expr.data {
                        if let Some(idx) =
                            exprs.first().and_then(|first| assign_target(first, &defs))
                        {
                            if defs[idx].2 {
                                break;
                            }
                            let Data::Assign { right, .. } = &exprs[0].data else {
                                unreachable!()
                            };
                            merge_value(&mut defs, idx, right);
                            let mut rest: Vec<N> = exprs[1..].to_vec();
                            // keep: `self.body[i].body = make_sequence(expr, ..)` (index.js 855).
                            let rest = if rest.len() == 1 {
                                rest.pop().unwrap()
                            } else {
                                seq_node(&expr, rest)
                            };
                            body[i] = edit(&body[i], Data::Simple { body: rest });
                            continue;
                        }
                    }
                }
                if matches!(body[i].data, Data::Empty) {
                    body.remove(i);
                    continue;
                }
                if let Data::Block { body: inner } = &body[i].data {
                    let inner = inner.clone();
                    body.splice(i..=i, inner);
                    continue;
                }
                break;
            }
            let defs: Vec<N> = defs.into_iter().map(|(_, def, _)| def).collect();
            let var = defs_node(n, defs);
            h.hoisted.push(var);
        }
    }
    let unchanged = h.dirs.is_empty()
        && h.hoisted.is_empty()
        && body.len() == orig_body.len()
        && body.iter().zip(orig_body).all(|(a, b)| Rc::ptr_eq(a, b));
    if unchanged {
        return Rc::clone(n);
    }
    // `self.body = dirs.concat(hoisted, self.body)`.
    let mut out = std::mem::take(&mut h.dirs);
    out.append(&mut h.hoisted);
    out.extend(body);
    with_body(n, out)
}

/// `expr` is `name = value` for a hoisted name: its index in `defs`.
fn assign_target(expr: &N, defs: &[(String, N, bool)]) -> Option<usize> {
    let Data::Assign {
        op,
        left,
        logical: false,
        ..
    } = &expr.data
    else {
        return None;
    };
    if op != "=" {
        return None;
    }
    let name = sym_name(left)?;
    defs.iter().position(|(n, _, _)| n == name)
}

/// `def.value = ..; remove(defs, def); defs.push(def)`.
fn merge_value(defs: &mut Vec<(String, N, bool)>, idx: usize, value: &N) {
    let (name, def, _) = defs.remove(idx);
    let Data::VarDef { name: sym, .. } = &def.data else {
        unreachable!()
    };
    // keep: `def.value = expr.right` on the cloned definition (index.js 838, 852).
    let def = edit(
        &def,
        Data::VarDef {
            name: Rc::clone(sym),
            value: Some(Rc::clone(value)),
        },
    );
    defs.push((name, def, true));
}

/// terser `AST_Destructuring.all_symbols`: every declared name in a pattern.
fn collect_decl_names(n: &N, out: &mut HashSet<String>) {
    match &n.data {
        Data::Func { .. } => {}
        Data::Symbol { name, kind, .. } if *kind != SymKind::Ref => {
            out.insert(name.clone());
        }
        _ => ast::walk_children(n, &mut |c| collect_decl_names(c, out)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parent {
    /// A statement of the scope's own body.
    Scope,
    /// `AST_For.init`.
    ForInit,
    /// `AST_ForIn.init` (and `for of`).
    ForInInit,
    Other,
}

struct Hoister {
    hoist_funs: bool,
    hoist_vars: bool,
    dirs: Vec<N>,
    hoisted: Vec<N>,
    /// terser `vars`, a `Map`: a name keeps its first position and takes the last definition.
    vars: Vec<(String, N)>,
    vars_found: usize,
}

impl Hoister {
    /// The `before` of terser's `TreeTransformer`, then its default descend.
    fn rewrite(&mut self, n: &N, parent: Parent) -> N {
        match &n.data {
            Data::Directive { .. } => {
                self.dirs.push(Rc::clone(n));
                return empty(n);
            }
            Data::Func {
                kind: FuncKind::Decl,
                ..
            } if self.hoist_funs && parent == Parent::Scope => {
                self.hoisted.push(Rc::clone(n));
                return empty(n);
            }
            Data::Defs {
                kind: DefKind::Var,
                defs,
                ..
            } if self.hoist_vars && !defs.iter().any(is_destructuring_def) => {
                for def in defs {
                    let Data::VarDef { name, .. } = &def.data else {
                        continue;
                    };
                    if let Some(sym) = sym_name(name) {
                        match self.vars.iter_mut().find(|(k, _)| k == sym) {
                            Some(slot) => slot.1 = Rc::clone(def),
                            None => self.vars.push((sym.to_string(), Rc::clone(def))),
                        }
                    }
                    self.vars_found += 1;
                }
                let seq = to_assignments(n, defs);
                return match (parent, seq) {
                    (Parent::ForInInit, Some(seq)) => seq,
                    (Parent::ForInInit, None) => {
                        let Data::VarDef { name, .. } = &defs[0].data else {
                            unreachable!()
                        };
                        // `make_node(AST_SymbolRef, def, def)`.
                        sym_ref(name)
                    }
                    (Parent::ForInit, Some(seq)) => seq,
                    // `return seq` (null): the caller drops the init.
                    (Parent::ForInit, None) => empty(n),
                    (_, None) => empty(n),
                    (_, Some(seq)) => simple(n, seq),
                };
            }
            // To avoid descending in nested scopes.
            Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. } => {
                return Rc::clone(n)
            }
            _ => {}
        }
        match &n.data {
            Data::For {
                init,
                cond,
                step,
                body,
            } => {
                let init_m = match init {
                    Some(i) => {
                        let m = self.rewrite(i, Parent::ForInit);
                        if matches!(m.data, Data::Empty) && !Rc::ptr_eq(&m, i) {
                            None
                        } else {
                            Some(m)
                        }
                    }
                    None => None,
                };
                let cond_m = cond.as_ref().map(|c| self.rewrite(c, Parent::Other));
                let step_m = step.as_ref().map(|c| self.rewrite(c, Parent::Other));
                let body_m = self.rewrite(body, Parent::Other);
                if same_opt(init, &init_m)
                    && same_opt(cond, &cond_m)
                    && same_opt(step, &step_m)
                    && Rc::ptr_eq(body, &body_m)
                {
                    return Rc::clone(n);
                }
                // keep: the transformer's `descend` (index.js 767-807).
                edit(
                    n,
                    Data::For {
                        init: init_m,
                        cond: cond_m,
                        step: step_m,
                        body: body_m,
                    },
                )
            }
            Data::ForIn { init, object, body }
            | Data::ForOf {
                init, object, body, ..
            } => {
                let init_m = self.rewrite(init, Parent::ForInInit);
                let object_m = self.rewrite(object, Parent::Other);
                let body_m = self.rewrite(body, Parent::Other);
                if Rc::ptr_eq(init, &init_m)
                    && Rc::ptr_eq(object, &object_m)
                    && Rc::ptr_eq(body, &body_m)
                {
                    return Rc::clone(n);
                }
                match &n.data {
                    Data::ForOf { await_, .. } => edit(
                        n,
                        Data::ForOf {
                            init: init_m,
                            object: object_m,
                            body: body_m,
                            await_: *await_,
                        },
                    ),
                    _ => edit(
                        n,
                        Data::ForIn {
                            init: init_m,
                            object: object_m,
                            body: body_m,
                        },
                    ),
                }
            }
            _ => finish_map(n, |c| self.rewrite(c, Parent::Other)),
        }
    }
}

fn same_opt(a: &Option<N>, b: &Option<N>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

fn is_destructuring_def(def: &N) -> bool {
    matches!(&def.data, Data::VarDef { name, .. } if matches!(name.data, Data::Destructuring { .. }))
}

/// terser `AST_Definitions.to_assignments`.
fn to_assignments(span: &N, defs: &[N]) -> Option<N> {
    let mut assigns = Vec::new();
    for def in defs {
        let Data::VarDef { name, value } = &def.data else {
            continue;
        };
        if let Some(value) = value {
            let refer = sym_ref(name);
            assigns.push(finish(
                def,
                Data::Assign {
                    op: "=".into(),
                    left: refer,
                    right: Rc::clone(value),
                    logical: false,
                },
            ));
        }
        // `fixed = false`, `eliminated++`, `replaced--`: the caller applies them.
        ASSIGNED.with(|c| c.borrow_mut().push((Rc::clone(name), value.is_some())));
    }
    match assigns.len() {
        0 => None,
        1 => assigns.pop(),
        _ => Some(seq_node(span, assigns)),
    }
}

fn count_vars(list: &[N]) -> i32 {
    let mut n = 0;
    for stmt in list {
        count_node(stmt, &mut n);
    }
    n
}

fn count_node(n: &N, count: &mut i32) {
    match &n.data {
        Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. } => {}
        Data::Defs {
            kind: DefKind::Var, ..
        } => *count += 1,
        _ => ast::walk_children(n, &mut |c| count_node(c, count)),
    }
}

/// terser `index.js` `hoist_properties`.
fn hoist_properties(
    n: &N,
    toplevel_vars: bool,
    top_retain: Option<&TopRetain>,
    table: Option<&SymTable>,
) -> N {
    let Some(table) = table else {
        return Rc::clone(n);
    };
    let Some(&scope) = table.scope_of(n).as_ref() else {
        return Rc::clone(n);
    };
    // The definitions of this scope that could be hoisted, by what the definition alone says
    // (`collect_props` checks the declaration too). Most scopes have none.
    let cands: HashSet<usize> = table
        .scope_defs
        .get(&scope)
        .map(|ids| {
            ids.iter()
                .copied()
                .filter(|&id| may_hoist(&table.defs[id], scope, toplevel_vars, top_retain))
                .collect()
        })
        .unwrap_or_default();
    if cands.is_empty() {
        return Rc::clone(n);
    }
    let mut plan: HashMap<usize, Hoisted> = HashMap::default();
    // The names in scope, built on the first new variable (most scopes hoist nothing).
    let mut used = None;
    let mut uses = None;
    collect_props(
        n,
        n,
        table,
        scope,
        toplevel_vars,
        top_retain,
        &cands,
        &mut used,
        &mut uses,
        &mut plan,
    );
    if plan.is_empty() {
        return Rc::clone(n);
    }
    // The nested functions that hold a property read to rewrite: `prop_uses` saw every one.
    let mut inside: HashSet<ast::NodeId> = HashSet::default();
    if let Some(uses) = &uses {
        for id in plan.keys() {
            if let Some(u) = uses.get(id) {
                inside.extend(u.funcs.iter().copied());
            }
        }
    }
    rewrite_props(n, n, table, &plan, &inside)
}

/// The conditions of `collect_props` that are about the definition only.
fn may_hoist(
    d: &syms::SymbolDef,
    scope: usize,
    toplevel_vars: bool,
    top_retain: Option<&TopRetain>,
) -> bool {
    let exposed = d.exported
        || d.export_listed
        || (d.global && if d.is_defun { false } else { !toplevel_vars });
    if d.scope != scope
        || d.assignments != 0
        || d.direct_access
        || d.escaped == 1
        || d.single_use != SingleUse::No
        || exposed
        || (d.global && top_retain.is_some_and(|t| t.retains(&d.name)))
    {
        return false;
    }
    let Some(fixed) = &d.fixed else { return false };
    let Data::Object { props } = &fixed.data else {
        return false;
    };
    !props.is_empty()
        && props.iter().all(|p| {
            matches!(
                &p.data,
                Data::Prop {
                    key: Key::Static { .. },
                    method: None,
                    ..
                }
            )
        })
}

fn collect_props(
    root: &N,
    n: &N,
    table: &SymTable,
    scope: usize,
    toplevel_vars: bool,
    top_retain: Option<&TopRetain>,
    cands: &HashSet<usize>,
    used: &mut Option<HashSet<String>>,
    uses: &mut Option<HashMap<usize, PropUses>>,
    plan: &mut HashMap<usize, Hoisted>,
) {
    if syms::ptr(n) != syms::ptr(root)
        && matches!(n.data, Data::Func { .. } | Data::StaticBlock { .. })
    {
        return;
    }
    if let Data::Defs {
        kind: DefKind::Var | DefKind::Let | DefKind::Const,
        defs,
        ..
    } = &n.data
    {
        for def in defs {
            let Data::VarDef {
                name,
                value: Some(value),
            } = &def.data
            else {
                continue;
            };
            let Some(id) = table.def_of(name) else {
                continue;
            };
            if !cands.contains(&id) {
                continue;
            }
            // terser `sym.scope === self`: a `var` declared in a nested block keeps
            // that block as its scope.
            if table.block_vars.contains(&name.id()) {
                continue;
            }
            let d = &table.defs[id];
            let exposed = d.exported
                || d.export_listed
                || (d.global && if d.is_defun { false } else { !toplevel_vars });
            if d.scope != scope
                || d.assignments != 0
                || d.direct_access
                || d.escaped == 1
                || d.single_use != SingleUse::No
                || exposed
                || (d.global && top_retain.is_some_and(|t| t.retains(&d.name)))
            {
                continue;
            }
            let Some(fixed) = &d.fixed else { continue };
            // `sym.fixed_value() === node.value` (index.js 902): the same node, by id (a rebuild
            // that keeps the id is terser's in-place edit of that object).
            if fixed.id() != value.id() {
                continue;
            }
            let Data::Object { props } = &value.data else {
                continue;
            };
            // terser refuses a spread or a computed key only. Any other value is hoisted:
            // `reduce_vars` already gave a method call that may read `this` no fixed value
            // (`is_modified`), and a read of a getter or a method makes `direct_access`
            // (`read_property` gives nothing). An object with a getter or a method that is
            // never read is dropped either way, so those stay refused here.
            if props.is_empty()
                || !props.iter().all(|p| {
                    matches!(
                        &p.data,
                        Data::Prop {
                            key: Key::Static { .. },
                            method: None,
                            ..
                        }
                    )
                })
            {
                continue;
            }
            let keys: HashSet<String> = props
                .iter()
                .filter_map(|p| match &p.data {
                    Data::Prop {
                        key: Key::Static { name, .. },
                        ..
                    } => Some(name.clone()),
                    _ => None,
                })
                .collect();
            if !uses_are_props(
                uses.get_or_insert_with(|| prop_uses(root, table, cands)),
                id,
                &keys,
            ) {
                continue;
            }
            let mut mapped = HashMap::default();
            let base = &d.name;
            // terser names the new variables in property order.
            let ordered: Vec<String> = props
                .iter()
                .filter_map(|p| match &p.data {
                    Data::Prop {
                        key: Key::Static { name, .. },
                        ..
                    } => Some(name.clone()),
                    _ => None,
                })
                .collect();
            // One new variable per property; a repeated key reads the last one
            // (`defs.set(String(key), ...)`).
            let mut names = Vec::new();
            let used = used.get_or_insert_with(|| visible_names(table, scope));
            for key in &ordered {
                let fresh = fresh_name(&sanitize(&format!("{base}_{key}")), used);
                used.insert(fresh.clone());
                names.push(fresh.clone());
                mapped.insert(key.clone(), fresh);
            }
            plan.insert(
                id,
                Hoisted {
                    names,
                    by_key: mapped,
                },
            );
        }
    }
    // terser's hoister is a TreeTransformer.
    ast::transform_children(n, &mut |c| {
        collect_props(
            root,
            c,
            table,
            scope,
            toplevel_vars,
            top_retain,
            cands,
            &mut *used,
            &mut *uses,
            plan,
        )
    });
}

/// How a scope uses each definition (`prop_uses`): only as `x.key` / `x[key]` (the keys
/// read, `None` for a key that names no property), or otherwise (`bad`).
#[derive(Default)]
struct PropUses {
    bad: bool,
    keys: Vec<Option<String>>,
    /// The functions nested in the scope that enclose one of the uses.
    funcs: HashSet<ast::NodeId>,
}

/// Every reference in `scope` read as a property object of a candidate is a read of one
/// of its keys: no other use, no write to a property.
fn uses_are_props(uses: &HashMap<usize, PropUses>, id: usize, keys: &HashSet<String>) -> bool {
    match uses.get(&id) {
        None => true,
        Some(u) => {
            !u.bad
                && u.keys
                    .iter()
                    .all(|k| k.as_ref().is_some_and(|k| keys.contains(k)))
        }
    }
}

/// One walk of `scope` for `uses_are_props` of every definition: the walk the per-definition
/// check made (descending everywhere, nested functions too), where a match for one
/// definition hides its subtree from that definition only (`skip`): `x[k]`'s key `k`,
/// an assignment or `++` / `--` of `x.p`.
///
/// Only the definitions in `cands` are recorded (the others are never asked about), each with
/// the nested functions around its uses.
fn prop_uses(scope: &N, table: &SymTable, cands: &HashSet<usize>) -> HashMap<usize, PropUses> {
    struct W<'a> {
        table: &'a SymTable,
        cands: &'a HashSet<usize>,
        root: ast::NodeId,
        skip: Vec<usize>,
        funcs: Vec<ast::NodeId>,
        out: HashMap<usize, PropUses>,
    }
    impl W<'_> {
        fn cand(&self, n: &N) -> Option<usize> {
            self.table.def_of(n).filter(|d| self.cands.contains(d))
        }
        fn note(&mut self, d: usize, key: Option<Option<String>>) {
            if self.skip.contains(&d) {
                return;
            }
            let u = self.out.entry(d).or_default();
            match key {
                Some(key) => u.keys.push(key),
                None => u.bad = true,
            }
            u.funcs.extend(self.funcs.iter().copied());
        }
        fn hide(&mut self, n: &N, d: usize) {
            self.skip.push(d);
            self.children(n);
            self.skip.pop();
        }
        fn children(&mut self, n: &N) {
            let func = matches!(n.data, Data::Func { .. }) && n.id() != self.root;
            if func {
                self.funcs.push(n.id());
            }
            ast::walk_children(n, &mut |c| self.walk(c));
            if func {
                self.funcs.pop();
            }
        }
        fn walk(&mut self, n: &N) {
            match &n.data {
                Data::Dot { expr, prop, .. } => {
                    if let Some(d) = self.cand(expr) {
                        self.note(d, Some(Some(prop.clone())));
                        return self.hide(n, d);
                    }
                }
                Data::Sub { expr, prop, .. } => {
                    if let Some(d) = self.cand(expr) {
                        self.note(d, Some(sub_key(prop)));
                        return self.hide(n, d);
                    }
                }
                Data::Assign { left: target, .. } | Data::Unary { expr: target, .. }
                    if matches!(&n.data, Data::Assign { .. })
                        || matches!(&n.data, Data::Unary { op, .. } if matches!(op.as_str(), "++" | "--")) =>
                {
                    if let Data::Dot { expr, .. } | Data::Sub { expr, .. } = &target.data {
                        if let Some(d) = self.cand(expr) {
                            self.note(d, None);
                            return self.hide(n, d);
                        }
                    }
                }
                Data::Symbol {
                    kind: SymKind::Ref, ..
                } => {
                    if let Some(d) = self.cand(n) {
                        self.note(d, None);
                        return self.hide(n, d);
                    }
                }
                _ => {}
            }
            self.children(n);
        }
    }
    let mut w = W {
        table,
        cands,
        root: scope.id(),
        skip: Vec::new(),
        funcs: Vec::new(),
        out: HashMap::default(),
    };
    w.walk(scope);
    w.out
}

/// terser `get_simple_key` of a `[]` property, as `String(key)`: an `AST_Constant`'s
/// value (`NaN`, `Infinity`, `true`, `null`, ...), `undefined` for `void` of a constant.
/// Any other key (`String` of a node) names no property.
pub(crate) fn sub_key(prop: &N) -> Option<String> {
    let constant = |n: &N| {
        matches!(
            n.data,
            Data::String { .. }
                | Data::Number { .. }
                | Data::BigInt { .. }
                | Data::RegExp { .. }
                | Data::True
                | Data::False
                | Data::Null
                | Data::Infinity
        )
    };
    match &prop.data {
        Data::String { value, .. } => Some(value.clone()),
        Data::Number { value, .. } => Some(crate::eval::js_num_tostring(*value)),
        Data::BigInt { value } => Some(value.clone()),
        Data::True => Some("true".into()),
        Data::False => Some("false".into()),
        Data::Null => Some("null".into()),
        Data::Infinity => Some("Infinity".into()),
        Data::Unary { op, expr, .. } if op == "void" && constant(expr) => Some("undefined".into()),
        _ => None,
    }
}

fn rewrite_props(
    root: &N,
    n: &N,
    table: &SymTable,
    plan: &HashMap<usize, Hoisted>,
    inside: &HashSet<ast::NodeId>,
) -> N {
    // A nested function without a property read of a hoisted object stays as it is.
    if matches!(n.data, Data::Func { .. }) && n.id() != root.id() && !inside.contains(&n.id()) {
        return Rc::clone(n);
    }
    match &n.data {
        Data::Defs { kind, defs, await_ } => {
            let mut out = Vec::new();
            let mut changed = false;
            for def in defs {
                if let Data::VarDef {
                    name,
                    value: Some(value),
                } = &def.data
                {
                    if let Some(id) = table.def_of(name) {
                        if let Some(keys) = plan.get(&id) {
                            if let Data::Object { props } = &value.data {
                                let mut names = keys.names.iter();
                                for prop in props {
                                    let Data::Prop {
                                        key: Key::Static { .. },
                                        value,
                                        ..
                                    } = &prop.data
                                    else {
                                        continue;
                                    };
                                    let Some(fresh) = names.next() else { continue };
                                    let sym = sym_node(prop, fresh, sym_kind(*kind));
                                    CREATED.with(|c| {
                                        c.borrow_mut().push((fresh.clone(), id, Rc::clone(&sym)))
                                    });
                                    out.push(vardef(
                                        prop,
                                        &sym,
                                        Some(rewrite_props(root, value, table, plan, inside)),
                                    ));
                                }
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
                let m = rewrite_props(root, def, table, plan, inside);
                changed |= !Rc::ptr_eq(&m, def);
                out.push(m);
            }
            if !changed {
                return Rc::clone(n);
            }
            // keep: `MAP.splice` into the definitions list, in place.
            edit(
                n,
                Data::Defs {
                    kind: *kind,
                    defs: out,
                    await_: *await_,
                },
            )
        }
        Data::Dot { expr, prop, .. }
            if expr_plan(table, expr, plan).is_some_and(|keys| keys.contains_key(prop)) =>
        {
            let id = table.def_of(expr).unwrap();
            let fresh = expr_plan(table, expr, plan).unwrap().get(prop).unwrap();
            let r = sym_ref_named(n, fresh);
            CREATED.with(|c| c.borrow_mut().push((fresh.clone(), id, Rc::clone(&r))));
            r
        }
        Data::Sub { expr, prop, .. } => {
            if let Some(value) = sub_key(prop) {
                if expr_plan(table, expr, plan).is_some_and(|keys| keys.contains_key(&value)) {
                    let id = table.def_of(expr).unwrap();
                    let fresh = expr_plan(table, expr, plan).unwrap().get(&value).unwrap();
                    let r = sym_ref_named(n, fresh);
                    CREATED.with(|c| c.borrow_mut().push((fresh.clone(), id, Rc::clone(&r))));
                    return r;
                }
            }
            finish_map(n, |c| rewrite_props(root, c, table, plan, inside))
        }
        _ => finish_map(n, |c| rewrite_props(root, c, table, plan, inside)),
    }
}

fn expr_plan<'a>(
    table: &SymTable,
    expr: &N,
    plan: &'a HashMap<usize, Hoisted>,
) -> Option<&'a HashMap<String, String>> {
    let id = table.def_of(expr)?;
    plan.get(&id).map(|h| &h.by_key)
}

/// The variables made for one object: one per property in order, and the one a
/// read of each key becomes (the last property with that key).
struct Hoisted {
    names: Vec<String>,
    by_key: HashMap<String, String>,
}

fn visible_names(table: &SymTable, scope: usize) -> HashSet<String> {
    let mut names = HashSet::default();
    let mut cursor = Some(scope);
    let mut guard = 0;
    while let Some(id) = cursor {
        if let Some(defs) = table.scope_defs.get(&id) {
            for def in defs {
                names.insert(table.defs[*def].name.clone());
            }
        }
        cursor = table.scope_parent.get(id).copied().flatten();
        guard += 1;
        if guard > 10_000 {
            break;
        }
    }
    let fn_scope = table.fn_of.get(scope).copied().unwrap_or(scope);
    for def in &table.defs {
        if def.fn_scope == fn_scope {
            names.insert(def.name.clone());
        }
    }
    names
}

fn fresh_name(tentative: &str, used: &HashSet<String>) -> String {
    if !used.contains(tentative) {
        return tentative.to_string();
    }
    let mut i = 0;
    loop {
        let name = format!("{tentative}${i}");
        if !used.contains(&name) {
            return name;
        }
        i += 1;
    }
}

fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for (i, ch) in name.chars().enumerate() {
        let ok = if i == 0 {
            ch.is_ascii_alphabetic() || ch == '_' || ch == '$'
        } else {
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
        };
        out.push(if ok { ch } else { '_' });
    }
    if out.is_empty() {
        "_".into()
    } else {
        out
    }
}

fn sym_kind(kind: DefKind) -> SymKind {
    match kind {
        DefKind::Let => SymKind::Let,
        DefKind::Const => SymKind::Const,
        DefKind::Using => SymKind::Using,
        DefKind::Var => SymKind::Var,
    }
}

fn sym_name(n: &N) -> Option<&str> {
    match &n.data {
        Data::Symbol { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

fn sym_ref(name: &N) -> N {
    match &name.data {
        Data::Symbol { name: text, .. } => sym_node(name, text, SymKind::Ref),
        _ => Rc::clone(name),
    }
}

fn sym_ref_named(span: &N, name: &str) -> N {
    sym_node(span, name, SymKind::Ref)
}

fn sym_node(span: &N, name: &str, kind: SymKind) -> N {
    finish(
        span,
        Data::Symbol {
            name: name.into(),
            kind,
            quote: None,
        },
    )
}

fn vardef(span: &N, name: &N, value: Option<N>) -> N {
    finish(
        span,
        Data::VarDef {
            name: Rc::clone(name),
            value,
        },
    )
}

fn defs_node(span: &N, defs: Vec<N>) -> N {
    finish(
        span,
        Data::Defs {
            kind: DefKind::Var,
            defs,
            await_: false,
        },
    )
}

fn simple(span: &N, body: N) -> N {
    finish(span, Data::Simple { body })
}

fn empty(span: &N) -> N {
    finish(span, Data::Empty)
}

fn seq_node(span: &N, exprs: Vec<N>) -> N {
    finish(span, Data::Seq { exprs })
}

fn scope_body(n: &N) -> Option<&[N]> {
    match &n.data {
        Data::Toplevel { body } | Data::Func { body, .. } | Data::StaticBlock { body } => {
            Some(body)
        }
        _ => None,
    }
}

/// keep: `self.body = dirs.concat(hoisted, self.body)` (index.js 875).
fn with_body(n: &N, body: Vec<N>) -> N {
    match &n.data {
        Data::Toplevel { .. } => edit(n, Data::Toplevel { body }),
        Data::StaticBlock { .. } => edit(n, Data::StaticBlock { body }),
        Data::Func {
            kind,
            name,
            args,
            async_,
            generator,
            ..
        } => edit(
            n,
            Data::Func {
                kind: *kind,
                name: name.clone(),
                args: args.clone(),
                body,
                async_: *async_,
                generator: *generator,
            },
        ),
        _ => Rc::clone(n),
    }
}

/// new: terser `make_node(X, span, ..)`.
fn finish(span: &N, data: Data) -> N {
    Node::make(span, data)
}

/// keep: an in-place edit of `n`.
fn edit(n: &N, data: Data) -> N {
    n.rebuild(data)
}

fn finish_map(n: &N, mut map: impl FnMut(&N) -> N) -> N {
    // Every child, so `export` definitions and other statements are reached.
    ast::map_children_same(n, &mut |c| map(c))
}
