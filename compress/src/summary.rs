//! What collapse counts by name in a statement list, kept per statement.
//!
//! `collapse` needs, for the list it works on, how often each candidate name is read,
//! written and referenced from a nested function, how often it is declared (`Counts`), and
//! which names nested functions reference (`escaped_names`). These used to be taken by
//! walking every statement of the list, for every block and every collapse round, so a
//! statement nested in three blocks was walked for each of them and again whenever one of
//! them was tightened again.
//!
//! All of it is a sum over statements of something that depends on the statement alone
//! (`Sum`), so it is kept per statement node: a block's statements are summed from their
//! summaries, a function's summary from its body's. A name bound further out only filters
//! the entries, which can be done on the summary. Names are interned (`atom`) so that the
//! sums and filters hash an integer, not the name.
//!
//! The summaries are by node address; the node is held weakly so the address stays its own.

use ast::fx::{FxHashMap as HashMap, FxHashSet as HashSet};
use ast::{Data, Node, N};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::tighten::{
    block_lexicals, collect_locals, is_write, ref_name, scope_bindings, sym_name,
};

#[derive(Default)]
struct Interner {
    ids: HashMap<Rc<str>, u32>,
    names: Vec<Rc<str>>,
}

thread_local! {
    static ATOMS: RefCell<Interner> = Default::default();
    static SUMS: RefCell<HashMap<usize, (Weak<Node>, Rc<Sum>)>> = Default::default();
    static FUNC_COUNTS: RefCell<HashMap<usize, (Weak<Node>, Rc<Vec<(u32, u32)>>)>> = Default::default();
    static FUNC_FREE: RefCell<HashMap<usize, (Weak<Node>, Rc<Vec<u32>>)>> = Default::default();
    static FUNC_LOCALS: RefCell<HashMap<usize, (Weak<Node>, Rc<HashSet<u32>>)>> = Default::default();
}

/// Drop the summaries and the names (`compress` calls it when a pass ends).
pub(crate) fn clear() {
    ATOMS.with(|a| {
        let mut a = a.borrow_mut();
        a.ids.clear();
        a.names.clear();
    });
    SUMS.with(|c| c.borrow_mut().clear());
    FUNC_COUNTS.with(|c| c.borrow_mut().clear());
    FUNC_FREE.with(|c| c.borrow_mut().clear());
    FUNC_LOCALS.with(|c| c.borrow_mut().clear());
}

/// The number that stands for `name`.
pub(crate) fn atom(name: &str) -> u32 {
    ATOMS.with(|a| {
        let mut a = a.borrow_mut();
        if let Some(&id) = a.ids.get(name) {
            return id;
        }
        let id = a.ids.len() as u32;
        let name: Rc<str> = Rc::from(name);
        a.names.push(Rc::clone(&name));
        a.ids.insert(name, id);
        id
    })
}

/// The number that stands for `name`, when some summary has met it.
pub(crate) fn atom_lookup(name: &str) -> Option<u32> {
    ATOMS.with(|a| a.borrow().ids.get(name).copied())
}

/// `set` has `name`.
pub(crate) fn has_name(set: &HashSet<u32>, name: &str) -> bool {
    !set.is_empty() && atom_lookup(name).is_some_and(|a| set.contains(&a))
}

fn ptr(n: &N) -> usize {
    Rc::as_ptr(n) as usize
}

/// One statement's part of the counts, with no name bound outside it.
#[derive(Default)]
struct Sum {
    /// Per name: reads, writes, references from a nested function. A reference to a name a
    /// block or function inside the statement binds is not here.
    refs: Vec<(u32, [u32; 3])>,
    /// Per name: `var` / `let` / `const` definitions outside nested functions and classes.
    decls: Vec<(u32, u32)>,
    /// The names nested functions reference and do not bind (`escaped_names`).
    esc: Vec<u32>,
    /// The names referenced outside nested functions, whatever binds them.
    direct: Vec<u32>,
    /// `collect_locals`: the names declared outside nested functions and classes, and the
    /// names of those functions and classes.
    locals: Vec<u32>,
    /// The root names of assignment, `++` / `--` and definition targets outside nested
    /// functions: every name a collapse candidate here can have (`target_names`).
    targets: Vec<u32>,
    /// The symbols read as the object of a property access (`x.p`, `x[k]`, not optional)
    /// outside nested functions, in walk order (`receivers`).
    receivers: Vec<N>,
}

/// A summary being built: every entry as it is met, a name as often as it comes up.
/// `finish` sorts each list by name and joins a name's entries; a statement has few names,
/// so that is cheaper than a hash table per list.
#[derive(Default)]
struct Acc {
    refs: Vec<(u32, [u32; 3])>,
    decls: Vec<(u32, u32)>,
    esc: Vec<u32>,
    direct: Vec<u32>,
    locals: Vec<u32>,
    targets: Vec<u32>,
    receivers: Vec<N>,
}

fn set_of(mut v: Vec<u32>) -> Vec<u32> {
    if v.len() > 1 {
        v.sort_unstable();
        v.dedup();
    }
    v
}

impl Acc {
    fn finish(mut self) -> Sum {
        if self.refs.len() > 1 {
            self.refs.sort_unstable_by_key(|e| e.0);
            self.refs.dedup_by(|next, kept| {
                let same = next.0 == kept.0;
                if same {
                    for k in 0..3 {
                        kept.1[k] += next.1[k];
                    }
                }
                same
            });
        }
        if self.decls.len() > 1 {
            self.decls.sort_unstable_by_key(|e| e.0);
            self.decls.dedup_by(|next, kept| {
                let same = next.0 == kept.0;
                if same {
                    kept.1 += next.1;
                }
                same
            });
        }
        Sum {
            refs: self.refs,
            decls: self.decls,
            esc: set_of(self.esc),
            direct: set_of(self.direct),
            locals: set_of(self.locals),
            targets: set_of(self.targets),
            receivers: self.receivers,
        }
    }
}

/// One scope's names on a binding stack.
enum Layer {
    Small(Vec<u32>),
    Shared(Rc<HashSet<u32>>),
}

impl Layer {
    fn contains(&self, a: u32) -> bool {
        match self {
            Layer::Small(v) => v.contains(&a),
            Layer::Shared(s) => s.contains(&a),
        }
    }
}

fn bound(own: &[Layer], a: u32) -> bool {
    own.iter().any(|l| l.contains(a))
}

fn atoms_of(names: &HashSet<String>) -> Vec<u32> {
    names.iter().map(|n| atom(n)).collect()
}

fn memo<T: ?Sized>(
    table: &'static std::thread::LocalKey<RefCell<HashMap<usize, (Weak<Node>, Rc<T>)>>>,
    n: &N,
    make: impl FnOnce() -> Rc<T>,
) -> Rc<T> {
    let key = ptr(n);
    if let Some(hit) = table.with(|c| {
        c.borrow()
            .get(&key)
            .filter(|(w, _)| w.strong_count() > 0)
            .map(|(_, s)| Rc::clone(s))
    }) {
        return hit;
    }
    let made = make();
    table.with(|c| {
        c.borrow_mut()
            .insert(key, (Rc::downgrade(n), Rc::clone(&made)))
    });
    made
}

/// `collect_locals` of a function's body.
fn func_locals(n: &N) -> Rc<HashSet<u32>> {
    memo(&FUNC_LOCALS, n, || {
        let Data::Func { body, .. } = &n.data else {
            unreachable!()
        };
        let mut names = HashSet::default();
        for s in body {
            names.extend(sum_of(s).locals.iter().copied());
        }
        Rc::new(names)
    })
}

/// The references in a function's body to names it does not bind, by name: what the
/// function adds to the hidden counts of any statement list it is nested in.
fn func_counts(n: &N) -> Rc<Vec<(u32, u32)>> {
    memo(&FUNC_COUNTS, n, || {
        let Data::Func {
            body, args, name, ..
        } = &n.data
        else {
            unreachable!()
        };
        // A name the nested function binds itself is not this scope's
        // (`scope_bindings(args, body)` and its own name).
        let mut b = atoms_of(&scope_bindings(args, &[]));
        if let Some(nm) = name.as_ref().and_then(sym_name) {
            b.push(atom(nm));
        }
        let own = [Layer::Small(b), Layer::Shared(func_locals(n))];
        let mut out: HashMap<u32, u32> = HashMap::default();
        for s in body {
            for &(a, [r, w, h]) in &sum_of(s).refs {
                if !bound(&own, a) {
                    *out.entry(a).or_insert(0) += r + w + h;
                }
            }
        }
        Rc::new(out.into_iter().collect())
    })
}

/// The names a function references and does not bind.
fn func_free(n: &N) -> Rc<Vec<u32>> {
    memo(&FUNC_FREE, n, || {
        let Data::Func {
            kind,
            name,
            args,
            body,
            ..
        } = &n.data
        else {
            unreachable!()
        };
        let mut own = HashSet::default();
        if !matches!(kind, ast::FuncKind::Decl) {
            if let Some(nm) = name.as_ref().and_then(sym_name) {
                own.insert(nm.to_string());
            }
        }
        collect_locals(args, &mut own);
        let own = [Layer::Small(atoms_of(&own)), Layer::Shared(func_locals(n))];
        let mut out: HashSet<u32> = HashSet::default();
        // The parameters (their defaults) are not statements: walked as they are.
        fn free(n: &N, out: &mut HashSet<u32>) {
            if let Data::Func { .. } = &n.data {
                out.extend(func_free(n).iter().copied());
                return;
            }
            if let Some(name) = ref_name(n) {
                out.insert(atom(name));
            }
            ast::walk_children(n, &mut |c| free(c, out));
        }
        for a in args {
            free(a, &mut out);
        }
        for s in body {
            let sum = sum_of(s);
            out.extend(sum.direct.iter().copied());
            out.extend(sum.esc.iter().copied());
        }
        Rc::new(out.into_iter().filter(|&a| !bound(&own, a)).collect())
    })
}

/// The summary of statement `s`.
fn sum_of(s: &N) -> Rc<Sum> {
    memo(&SUMS, s, || {
        let mut acc = Acc::default();
        build(s, None, &mut Vec::new(), true, &mut acc);
        Rc::new(acc.finish())
    })
}

/// Add a nested statement's summary under the bindings `own`. `decls`: not inside a class.
fn merge(sum: &Sum, own: &[Layer], decls: bool, acc: &mut Acc) {
    if own.is_empty() {
        acc.refs.extend_from_slice(&sum.refs);
    } else {
        acc.refs
            .extend(sum.refs.iter().filter(|e| !bound(own, e.0)));
    }
    if decls {
        acc.decls.extend_from_slice(&sum.decls);
        acc.locals.extend_from_slice(&sum.locals);
    }
    acc.esc.extend_from_slice(&sum.esc);
    acc.direct.extend_from_slice(&sum.direct);
    acc.targets.extend_from_slice(&sum.targets);
    acc.receivers.extend(sum.receivers.iter().cloned());
}

fn build(n: &N, parent: Option<&N>, own: &mut Vec<Layer>, decls: bool, acc: &mut Acc) {
    // A reference, the most common node: none of the cases below but the last, and no children.
    if let Data::Symbol {
        name,
        kind: ast::SymKind::Ref,
        ..
    } = &n.data
    {
        let a = atom(name);
        acc.direct.push(a);
        if !bound(own, a) {
            acc.refs.push((
                a,
                if is_write(n, parent) {
                    [0, 1, 0]
                } else {
                    [1, 0, 0]
                },
            ));
        }
        return;
    }
    match &n.data {
        Data::Func { .. } => {
            // Every reference in a nested function is hidden; a definition in one is the
            // function's.
            for &(a, k) in func_counts(n).iter() {
                if !bound(own, a) {
                    acc.refs.push((a, [0, 0, k]));
                }
            }
            acc.esc.extend_from_slice(&func_free(n));
            if decls {
                if let Data::Func {
                    name: Some(name), ..
                } = &n.data
                {
                    if let Some(sym) = sym_name(name) {
                        acc.locals.push(atom(sym));
                    }
                }
            }
            return;
        }
        Data::VarDef { name: sym, .. } if decls => {
            if let Some(name) = sym_name(sym) {
                acc.decls.push((atom(name), 1));
            }
        }
        // `collect_locals`: a class gives its name and is not entered.
        Data::Class {
            name: Some(name), ..
        } if decls => {
            if let Some(sym) = sym_name(name) {
                acc.locals.push(atom(sym));
            }
        }
        // `collect_locals`: every declaring symbol.
        Data::Symbol { name, kind, .. }
            if decls
                && !matches!(
                    kind,
                    ast::SymKind::Ref
                        | ast::SymKind::Label
                        | ast::SymKind::LabelRef
                        | ast::SymKind::Export
                        | ast::SymKind::ExportForeign
                        | ast::SymKind::ImportForeign
                        | ast::SymKind::ClassProperty
                        | ast::SymKind::Method
                        | ast::SymKind::Private
                ) =>
        {
            acc.locals.push(atom(name));
        }
        _ => {}
    }
    let target = match &n.data {
        Data::Assign { left, .. } => Some(left),
        Data::Unary { op, expr, .. } if op == "++" || op == "--" => Some(expr),
        Data::VarDef { name, .. } => Some(name),
        _ => None,
    };
    if let Some(a) = target.and_then(target_root) {
        acc.targets.push(a);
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
        ) {
            acc.receivers.push(Rc::clone(expr));
        }
    }
    let decls = decls && !matches!(n.data, Data::Class { .. });
    // A nested block scope's own `let` / `const` (and a catch parameter) is another
    // definition: its references are not this name's.
    let lexical: HashSet<String> = match &n.data {
        Data::Block { body } => block_lexicals(body),
        Data::Switch { body, .. } => body
            .iter()
            .flat_map(|c| match &c.data {
                Data::Case { body, .. } | Data::Default { body } => block_lexicals(body),
                _ => HashSet::default(),
            })
            .collect(),
        Data::For {
            init: Some(init), ..
        } => block_lexicals(std::slice::from_ref(init)),
        Data::ForIn { init, .. } | Data::ForOf { init, .. } => {
            block_lexicals(std::slice::from_ref(init))
        }
        Data::Catch { arg: Some(arg), .. } => scope_bindings(std::slice::from_ref(arg), &[]),
        _ => HashSet::default(),
    };
    let pushed = !lexical.is_empty();
    if pushed {
        own.push(Layer::Small(atoms_of(&lexical)));
    } else if let Some(name) = ref_name(n) {
        let a = atom(name);
        acc.direct.push(a);
        if !bound(own, a) {
            acc.refs.push((
                a,
                if is_write(n, parent) {
                    [0, 1, 0]
                } else {
                    [1, 0, 0]
                },
            ));
        }
    }
    match &n.data {
        // A statement list: each statement by its own summary.
        Data::Block { body } | Data::Default { body } => {
            for c in body {
                merge(&sum_of(c), own, decls, acc);
            }
        }
        Data::Case { expr, body } => {
            build(expr, Some(n), own, decls, acc);
            for c in body {
                merge(&sum_of(c), own, decls, acc);
            }
        }
        _ => ast::walk_children(n, &mut |c| build(c, Some(n), own, decls, acc)),
    }
    if pushed {
        own.pop();
    }
}

/// `collect_locals(stmts, out)` from the statements' summaries.
pub(crate) fn locals_into<'a>(stmts: impl Iterator<Item = &'a N>, out: &mut HashSet<String>) {
    for s in stmts {
        let sum = sum_of(s);
        if sum.locals.is_empty() {
            continue;
        }
        ATOMS.with(|a| {
            let a = a.borrow();
            for &id in &sum.locals {
                let name: &str = &a.names[id as usize];
                if !out.contains(name) {
                    out.insert(name.to_string());
                }
            }
        });
    }
}

/// `f` on each symbol of statement `s` that is the object of a property access outside
/// nested functions.
pub(crate) fn receivers(s: &N, mut f: impl FnMut(&N)) {
    for r in &sum_of(s).receivers {
        f(r);
    }
}

/// The names in `names` that `collect_locals(stmts, ..)` has, added to `out`.
pub(crate) fn locals_among<'a>(
    stmts: impl Iterator<Item = &'a N>,
    names: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    let wanted: HashSet<u32> = names.iter().map(|n| atom(n)).collect();
    for s in stmts {
        let sum = sum_of(s);
        for &id in &sum.locals {
            if wanted.contains(&id) {
                ATOMS.with(|a| {
                    let name: &str = &a.borrow().names[id as usize];
                    if !out.contains(name) {
                        out.insert(name.to_string());
                    }
                });
            }
        }
    }
}

/// The root symbol of a target (`o.p.q = v`: `o`).
pub(crate) fn target_root(mut n: &N) -> Option<u32> {
    while let Data::Dot { expr, .. } | Data::Sub { expr, .. } = &n.data {
        n = expr;
    }
    match &n.data {
        Data::Symbol { name, .. } => Some(atom(name)),
        _ => None,
    }
}

/// The names of the targets in `stmts` outside nested functions.
pub(crate) fn target_names(stmts: &[N]) -> HashSet<u32> {
    let mut out = HashSet::default();
    for s in stmts {
        out.extend(sum_of(s).targets.iter().copied());
    }
    out
}

/// The counts of a statement list.
#[derive(Default)]
pub(crate) struct Counts {
    refs: HashMap<u32, [u32; 3]>,
    decls: HashMap<u32, u32>,
}

impl Counts {
    /// Reads, writes and references from nested functions of `name`.
    pub(crate) fn refs_of(&self, name: &str) -> (usize, usize, usize) {
        match atom_lookup(name).and_then(|a| self.refs.get(&a)) {
            Some(&[r, w, h]) => (r as usize, w as usize, h as usize),
            None => (0, 0, 0),
        }
    }

    /// Definitions of `name`.
    pub(crate) fn decls_of(&self, name: &str) -> usize {
        atom_lookup(name)
            .and_then(|a| self.decls.get(&a))
            .copied()
            .unwrap_or(0) as usize
    }

    /// The references in a parameter's default value or pattern (`def.references` holds
    /// them): not a statement, so no declarations.
    fn add_param(&mut self, p: &N, wanted: Option<&HashSet<u32>>) {
        let sum = sum_of(p);
        for &(a, [r, w, h]) in &sum.refs {
            if wanted.is_none_or(|x| x.contains(&a)) {
                let e = self.refs.entry(a).or_insert([0; 3]);
                e[0] += r;
                e[1] += w;
                e[2] += h;
            }
        }
    }

    fn add_stmt(&mut self, s: &N, wanted: Option<&HashSet<u32>>) {
        let sum = sum_of(s);
        for &(a, [r, w, h]) in &sum.refs {
            if wanted.is_none_or(|x| x.contains(&a)) {
                let e = self.refs.entry(a).or_insert([0; 3]);
                e[0] += r;
                e[1] += w;
                e[2] += h;
            }
        }
        for &(a, k) in &sum.decls {
            if wanted.is_none_or(|x| x.contains(&a)) {
                *self.decls.entry(a).or_insert(0) += k;
            }
        }
    }
}

/// `Counts` of a statement list (the sum over the statements, plus the phantom writes),
/// kept up to date as `collapse` replaces statements. Only the names a candidate can have
/// are counted (`wanted`): `apply_candidate` reads the counts of `cand.name` and nothing else.
pub(crate) struct CountsCache {
    pub(crate) total: Counts,
    /// `None`: every name is counted (a candidate had a name `candidate_names` missed).
    wanted: Option<HashSet<u32>>,
    phantom: Vec<(u32, u32)>,
    /// The function's parameters that read names (defaults, patterns): counted once.
    params: Vec<N>,
}

impl CountsCache {
    /// `wanted`: the names a candidate can have. `phantom`: writes to add per name.
    pub(crate) fn new(
        stmts: &[N],
        wanted: HashSet<u32>,
        phantom: &HashMap<String, usize>,
        params: &[N],
    ) -> Self {
        let phantom = phantom
            .iter()
            .map(|(name, k)| (atom(name), *k as u32))
            .collect();
        Self::with(stmts, Some(wanted), phantom, params.to_vec())
    }

    fn with(
        stmts: &[N],
        wanted: Option<HashSet<u32>>,
        phantom: Vec<(u32, u32)>,
        params: Vec<N>,
    ) -> Self {
        let mut total = Counts::default();
        for s in stmts {
            total.add_stmt(s, wanted.as_ref());
        }
        for p in &params {
            total.add_param(p, wanted.as_ref());
        }
        for &(a, k) in &phantom {
            total.refs.entry(a).or_insert([0; 3])[1] += k;
        }
        CountsCache {
            total,
            wanted,
            phantom,
            params,
        }
    }

    /// The counts of `name` are kept. When they are not, every name is counted from now on.
    pub(crate) fn ensure(&mut self, name: &str, stmts: &[N]) {
        let a = atom(name);
        if self.wanted.as_ref().is_some_and(|w| !w.contains(&a)) {
            *self = Self::with(
                stmts,
                None,
                std::mem::take(&mut self.phantom),
                std::mem::take(&mut self.params),
            );
        }
    }

    /// Move from `old` to `new`. Returns the length of the suffix the lists share and the
    /// names whose counts changed.
    pub(crate) fn update(&mut self, old: &[N], new: &[N]) -> (usize, HashSet<u32>) {
        // A collapse touches a few statements: the lists share a prefix and a suffix, whose
        // statements cancel out, so only the window between them is counted again.
        let pre = old
            .iter()
            .zip(new)
            .take_while(|(a, b)| Rc::ptr_eq(a, b))
            .count();
        let suf = old[pre..]
            .iter()
            .rev()
            .zip(new[pre..].iter().rev())
            .take_while(|(a, b)| Rc::ptr_eq(a, b))
            .count();
        let (old, new) = (&old[pre..old.len() - suf], &new[pre..new.len() - suf]);
        let mut before = Counts::default();
        let mut after = Counts::default();
        for s in old {
            before.add_stmt(s, self.wanted.as_ref());
        }
        for s in new {
            after.add_stmt(s, self.wanted.as_ref());
        }
        let mut renamed = HashSet::default();
        for (a, v) in &before.refs {
            if after.refs.get(a).copied().unwrap_or([0; 3]) != *v {
                renamed.insert(*a);
            }
        }
        for (a, v) in &after.refs {
            if before.refs.get(a).copied().unwrap_or([0; 3]) != *v {
                renamed.insert(*a);
            }
        }
        for (a, v) in &before.decls {
            if after.decls.get(a).copied().unwrap_or(0) != *v {
                renamed.insert(*a);
            }
        }
        for (a, v) in &after.decls {
            if before.decls.get(a).copied().unwrap_or(0) != *v {
                renamed.insert(*a);
            }
        }
        // Additions first, so no count dips below zero on the way.
        for (a, v) in &after.refs {
            let e = self.total.refs.entry(*a).or_insert([0; 3]);
            for k in 0..3 {
                e[k] += v[k];
            }
        }
        for (a, v) in &after.decls {
            *self.total.decls.entry(*a).or_insert(0) += v;
        }
        for (a, v) in &before.refs {
            if let Some(e) = self.total.refs.get_mut(a) {
                for k in 0..3 {
                    e[k] -= v[k];
                }
            }
        }
        for (a, v) in &before.decls {
            if let Some(e) = self.total.decls.get_mut(a) {
                *e -= v;
            }
        }
        (suf, renamed)
    }
}

/// terser `may_modify`: names with a reference from a nested function
/// (`ref.scope.get_defun_scope() !== scope`). A name the nested function
/// binds itself is another definition.
pub(crate) fn escaped_names(stmts: &[N]) -> HashSet<u32> {
    let mut out = HashSet::default();
    for s in stmts {
        out.extend(sum_of(s).esc.iter().copied());
    }
    out
}
