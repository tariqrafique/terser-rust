//! Symbol definitions for the compressor.
//!
//! Mirrors terser `lib/scope.js` `SymbolDef`: one record shared by every
//! binding and reference of a name. `reduce-vars.js` fills `fixed`,
//! `references`, `assignments`, `single_use`, and `escaped` on these records.

use ast::fx::FxMap;
use ast::{Data, DefKind, Node, NodeId, SymKind, N};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SingleUse {
    No,
    Yes,
    /// terser `single_use == "m"`: the single use modifies the value.
    Modified,
}

pub struct SymbolDef {
    pub name: String,
    pub global: bool,
    pub undeclared: bool,
    pub funarg: bool,
    pub is_const: bool,
    pub is_defun: bool,
    /// `def.orig[0] instanceof AST_SymbolLambda`: a function expression's own name defined
    /// the name first, whatever redeclared it since (`function f(f) {}`, `var f`).
    pub lambda_name: bool,
    /// Scope is pinned by direct `eval` or `with`.
    pub pinned: bool,
    pub fn_scope: usize,
    /// Scope that defined this name. Function scopes hold `var` and params.
    pub scope: usize,
    pub block_scoped: bool,
    /// An `AST_SymbolLet` / `AST_SymbolConst` / `AST_SymbolUsing` declaration (not a catch
    /// parameter): terser `get_lhs` never takes an assignment to it (`is_ref_of`).
    pub lexical: bool,
    /// Some declaration of the name is no `AST_SymbolLambda` (a function declaration or a
    /// function expression's name): with `lexical`, what terser's redeclaration test reads.
    pub non_lambda: bool,
    pub init: Option<N>,
    /// `None` means `fixed === false`. A node means that node is the fixed value.
    pub fixed: Option<N>,
    /// terser `fixed === null`: a `var` with no initializer, reset and not yet read or written.
    pub fixed_null: bool,
    /// terser `scope.js` defines `var`, `let`, `const`, `using`, and catch
    /// bindings with `init` null, so they reset to `fixed === null`.
    pub var_decl: bool,
    /// terser `def.export`: an `export` declaration (`export const x`).
    /// During compress terser leaves it 0 for a name in `export { ... }`.
    pub exported: bool,
    /// terser `MASK_EXPORT_WANT_MANGLE`: `export default function f` / `class C`,
    /// exported but still mangled.
    pub export_mangle: bool,
    /// Named in `export { ... }`: the export list still reads it.
    pub export_listed: bool,
    /// terser `def_optimize(AST_Assign)` sets `fixed = false` while the walk continues.
    pub suppress_fixed: Cell<bool>,
    pub assignments: u32,
    pub escaped: u32,
    /// terser `reduce-vars.js` `mark_escaped`: the name is used as a value, not only as `obj.prop`.
    pub direct_access: bool,
    pub recursive_refs: u32,
    /// terser `def.chained`: a compound assignment or update made `fixed` a
    /// computed value (`reduce-vars.js`).
    pub chained: bool,
    /// The `SymbolRef` nodes read or written, by id.
    pub references: Vec<NodeId>,
    /// References a `clone(true, toplevel)` copy added during compress: terser
    /// `figure_out_scope` on the copy pushes each of its outside references
    /// onto the definition.
    pub clone_refs: Cell<u32>,
    pub single_use: SingleUse,
    pub replaced: Cell<u32>,
    /// terser `SymbolDef.orig.length`. A parameter redeclared in the body is more than one.
    pub orig_count: u32,
    pub origin: Option<N>,
    /// terser `def.eliminated` and the negative part of `def.replaced`, from
    /// `to_assignments` (`hoist_vars`): each hoisted definition is `eliminated++` and
    /// `replaced--`. A `value_def` collapse does `value_def.replaced--` for each read
    /// it rewrote (`unreplaced` only).
    pub eliminated: Cell<u32>,
    pub unreplaced: Cell<u32>,
    /// `bind_defs` only: the nodes that write the name where drop_unused may rewrite one
    /// (a definition with a value, an assignment or `++` / `--` whose target is the name).
    pub write_sites: u32,
    /// `bind_defs` only: the name has a node drop_unused removes when it is not in use: a
    /// write site, a definition without a value, a function or class declaration.
    pub droppable: bool,
}

impl SymbolDef {
    /// terser `def.references.length`.
    pub fn ref_count(&self) -> usize {
        self.references.len() + self.clone_refs.get() as usize
    }
}

/// A map from node id to a definition or scope index: one slot per id, in a buffer that is
/// reused from table to table (a compress pass binds once per scope, and a bind touches
/// only the ids under its root). A slot belongs to the table whose stamp it carries, so a
/// buffer is never cleared. The interface is the part of `HashMap` the compressor uses.
#[derive(Default)]
pub struct IdTable {
    slots: Vec<IdSlot>,
    stamp: u32,
    /// The round of stamps this table's is from (they start over after 2^32 tables).
    epoch: u32,
    /// The ids inserted, in insertion order.
    keys: Vec<NodeId>,
}

#[derive(Clone, Copy, Default)]
struct IdSlot {
    stamp: u32,
    val: usize,
}

thread_local! {
    /// Slot buffers of dropped tables, and the last stamp handed out (0 is "no table").
    static ID_SLOTS: RefCell<(Vec<Vec<IdSlot>>, u32, u32)> = const { RefCell::new((Vec::new(), 0, 0)) };
}

impl IdTable {
    #[inline]
    pub fn get(&self, id: &NodeId) -> Option<&usize> {
        match self.slots.get(id.index()) {
            Some(slot) if slot.stamp == self.stamp => Some(&slot.val),
            _ => None,
        }
    }

    pub fn contains_key(&self, id: &NodeId) -> bool {
        self.get(id).is_some()
    }

    #[inline]
    pub fn insert(&mut self, id: NodeId, val: usize) -> Option<usize> {
        // A table without a buffer has stamp 0 and no slots.
        match self.slots.get_mut(id.index()) {
            Some(slot) if slot.stamp == self.stamp => Some(std::mem::replace(&mut slot.val, val)),
            Some(slot) => {
                *slot = IdSlot {
                    stamp: self.stamp,
                    val,
                };
                self.keys.push(id);
                None
            }
            None => self.insert_grown(id, val),
        }
    }

    #[cold]
    #[inline(never)]
    fn insert_grown(&mut self, id: NodeId, val: usize) -> Option<usize> {
        if self.stamp == 0 {
            self.acquire();
        }
        let i = id.index();
        if i >= self.slots.len() {
            // Ids are minted in order: leave room for the nodes the pass has yet to make.
            let want = (i + 1).max(ast::ids_minted()) + 1024;
            self.slots.resize(want, IdSlot::default());
        }
        let slot = &mut self.slots[i];
        if slot.stamp == self.stamp {
            return Some(std::mem::replace(&mut slot.val, val));
        }
        *slot = IdSlot {
            stamp: self.stamp,
            val,
        };
        self.keys.push(id);
        None
    }

    /// The entries, in insertion order.
    fn pairs(&self) -> Vec<(NodeId, u32)> {
        let mut out = Vec::with_capacity(self.keys.len());
        out.extend(
            self.keys
                .iter()
                .map(|k| (*k, self.slots[k.index()].val as u32)),
        );
        out
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &NodeId> + '_ {
        self.keys.iter()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&NodeId, &usize)> + '_ {
        self.keys
            .iter()
            .map(move |k| (k, &self.slots[k.index()].val))
    }

    /// Take a buffer and a stamp no slot carries.
    fn acquire(&mut self) {
        ID_SLOTS.with(|p| {
            let mut p = p.borrow_mut();
            if p.1 == u32::MAX {
                // Stamps ran out: forget the buffers, whose slots carry old ones, and those
                // of the tables still alive when they are dropped.
                p.0.clear();
                p.1 = 0;
                p.2 = p.2.wrapping_add(1);
            }
            p.1 += 1;
            self.stamp = p.1;
            self.epoch = p.2;
            self.slots = p.0.pop().unwrap_or_default();
        });
    }
}

impl Drop for IdTable {
    fn drop(&mut self) {
        if self.slots.capacity() == 0 {
            return;
        }
        let slots = std::mem::take(&mut self.slots);
        // `try_with`: the thread may be ending.
        let _ = ID_SLOTS.try_with(|p| {
            if let Ok(mut p) = p.try_borrow_mut() {
                if p.0.len() < 16 && p.2 == self.epoch {
                    p.0.push(slots);
                }
            }
        });
    }
}

pub struct SymTable {
    pub defs: Vec<SymbolDef>,
    /// terser `thedef`: symbol node id to definition. A rebuild (`Node::rebuild`, terser's
    /// in-place edit) keeps the id and so the definition; terser's copies (`clone(true)`,
    /// `make_node(X, orig, orig)`) add their new ids with `copy_binding`.
    pub node_def: RefCell<IdTable>,
    /// Scope node id to scope index, the same way.
    pub node_scope: RefCell<IdTable>,
    /// terser `AST_SymbolRef.scope`: the scope a reference was bound in. It stays with the
    /// node (and its copies) when an optimizer moves it, until the next pass binds again.
    pub ref_scope: RefCell<IdTable>,
    pub scope_defs: FxMap<usize, Vec<usize>>,
    /// A number no other table has: the identity of this table for caches kept outside it.
    pub serial: u64,
    /// Parent scope id for each scope, indexed by scope id.
    pub scope_parent: Vec<Option<usize>>,
    /// Function scope that owns each scope id.
    pub fn_of: Vec<usize>,
    /// `scope.pinned()` for each scope id. Direct `eval` or `with` sets it.
    pub scope_pinned: Vec<bool>,
    /// For each scope id: the scope of a loop, a `switch` or a `catch` (terser block scopes
    /// that are not `AST_Scope`s).
    pub scope_loopish: Vec<bool>,
    /// terser `AST_Lambda.uses_arguments` for each scope id: a reference named
    /// `arguments` resolves to a definition of that function (its own `arguments`,
    /// from it or an arrow inside, or a parameter or `var` of that name).
    pub scope_uses_arguments: Vec<bool>,
    /// Function and class nodes currently stored in `fixed`, by id, so a compressed
    /// replacement can follow them. Built at the end of `reduce_vars::analyze`.
    pub fixed_of_node: ast::IdMap<Vec<usize>>,
    /// terser `INLINED` on a scope after a cross-scope `"f"` inline.
    pub inlined_scopes: RefCell<HashSet<usize>>,
    /// The function nodes (by id) that carry terser's `INLINED` flag, per flagged scope:
    /// a copy (`make_node`, `clone(true)`) shares the scope index but not the flag.
    pub inlined_nodes: RefCell<HashMap<usize, Vec<NodeId>>>,
    /// Names `flatten_fn` added to a scope's `variables` (`append_var`), by
    /// scope id. Their definitions stay the callee's.
    pub injected_vars: RefCell<HashMap<usize, HashSet<String>>>,
    /// Name nodes of `var`s declared inside a block scope (a block, loop, `switch`,
    /// `try` or `catch`): terser leaves their `sym.scope` on that block scope
    /// (`figure_out_scope` only moves references to the defun scope).
    pub block_vars: ast::IdSet,
    /// A `var` statement was bound.
    pub has_var: bool,
    /// `bind_defs` only: something drop_unused's rewrite changes whatever is in use: a
    /// sequence of fewer than two expressions, a block statement that can be spliced into
    /// the list it is in, a definition without a value after one with, an empty object pattern.
    pub rewrite_triggers: bool,
    /// `bind_defs` only: the targets of assignments and updates, until they are counted.
    write_nodes: Vec<NodeId>,
    /// `bind_defs` only: the other declaration names (`droppable`), until they are marked.
    decl_nodes: Vec<NodeId>,
    /// `bind_defs` of a function only (`record_free`): the definitions of scope 0 (names
    /// no scope under the root declares), each with the reference that made it, in order.
    free: Vec<(u32, NodeId)>,
    record_free: bool,
    /// A class declaration was defined where the walk met it, unless its name was bound
    /// already: the one place where a walk reads what an earlier walk of the same nodes
    /// (a subtree that is in the tree twice) left, so not a table to keep.
    late_class: bool,
    /// The bind noted what `bind_defs` notes for drop_unused (not under `ie8`): the fields
    /// below, `rewrite_triggers`, and `write_sites` / `droppable` of the definitions.
    pub noted: bool,
    /// `bind_defs` only: a class expression with a name, anywhere under the root; under a
    /// root function, a function expression with a name in its own scope (not in a function
    /// below it). drop_unused drops such a name when nothing reads it.
    pub named_class: bool,
    pub own_named_fn: bool,
    /// The walk may copy a function's kept bind ([`Kept`]) instead of walking it.
    use_kept: bool,
    /// A kept bind was copied in.
    copied: Cell<bool>,
    /// `record_free` only, per scope: 1 for a non-arrow function, 2 for strict code.
    scope_bits: Vec<u8>,
    /// For each scope id: a function that is not an arrow (it defines `arguments`).
    scope_lambda: Vec<bool>,
    /// A call whose callee is not a name, a property access or another call: the only calls
    /// that are, or can become by dropping an assignment, a call of a function expression.
    pub odd_callee: bool,
    /// Scope indexes of classes (block scopes in this table, scopes of their own in terser).
    pub class_scopes: HashSet<usize>,
    /// Declaration names copied by a plain `clone(true)` (flatten's
    /// `expressions.map(exp => exp.clone(true))`, a returned constant): the copy keeps
    /// `thedef`, but `def.orig` lists the original only, so `get_lhs` gives no lhs
    /// (`member(expr.name, def.orig)`) until the next pass binds again.
    pub copied_decls: RefCell<ast::IdSet>,
    /// terser `clone(true, toplevel)` of a lambda inlined into another scope:
    /// `figure_out_scope` on the copy gives each of its own names a new definition
    /// whose `references` are the copy's. By declaration name node of the copy:
    /// those references, and the original definition's `replaced` at the time
    /// (later replacements of the shared record count against the copy).
    pub fresh_refs: RefCell<ast::IdMap<(usize, u32)>>,
    /// References in such a copy to one of its own names: the new definition has
    /// no `fixed` value (`fixed = false`) for the rest of the pass.
    pub fresh_ref_nodes: RefCell<ast::IdSet>,
}

struct Scope {
    parent: Option<usize>,
    fn_scope: usize,
    func: bool,
    /// A function other than an arrow: terser `AST_Lambda.init_scope_vars`
    /// defines `arguments` on it.
    lambda: bool,
    pinned: bool,
    /// A loop's, a `switch`'s or a `catch`'s scope.
    loopish: bool,
    uses_arguments: bool,
    /// terser `tw.directives["use strict"]` inside this scope: a `"use strict"` directive,
    /// a class, or `module`. A function declaration in a block is then bound in the block
    /// (scope.js `AST_SymbolDefun`), not in the function scope.
    strict: bool,
    /// The name keys ([`name_key`]) this scope defines, to unbind them when the walk
    /// leaves it.
    keys: Vec<u32>,
    /// Debug builds: the definitions of this scope by name key, to check the binding
    /// stacks against a search of the scope chain.
    #[cfg(debug_assertions)]
    names: FxMap<u32, usize>,
}

/// Identifier names as small integers (kept across binds: a compress pass binds once per
/// scope), and for each name the definitions the scopes now open give it, innermost last.
///
/// The walk opens and closes scopes like a stack and numbers them as it opens them, so the
/// open scopes are a chain, an open scope with a lower number is an ancestor, and the
/// definition a reference in scope `s` sees is the last one on its name's stack whose scope
/// is not above `s`: one lookup, whatever the depth.
#[derive(Default)]
struct NameTable {
    keys: FxMap<Box<str>, u32>,
    /// Per key: the bind that last used the stack, and (scope, definition) by scope.
    stacks: Vec<(u32, Vec<(u32, u32)>)>,
    /// The bind running now: a stack another bind left is empty.
    bind: u32,
}

impl NameTable {
    fn stack(&self, key: u32) -> &[(u32, u32)] {
        match self.stacks.get(key as usize) {
            Some((bind, stack)) if *bind == self.bind => stack,
            _ => &[],
        }
    }

    fn stack_mut(&mut self, key: u32) -> &mut Vec<(u32, u32)> {
        let bind = self.bind;
        let entry = &mut self.stacks[key as usize];
        if entry.0 != bind {
            entry.0 = bind;
            entry.1.clear();
        }
        &mut entry.1
    }
}

thread_local! {
    static NAMES: RefCell<NameTable> = RefCell::new(NameTable::default());
}

/// The key of `name`, new if it has none.
fn name_key(name: &str) -> u32 {
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(&k) = m.keys.get(name) {
            return k;
        }
        let k = m.keys.len() as u32;
        m.keys.insert(name.into(), k);
        m.stacks.push((0, Vec::new()));
        k
    })
}

/// The definition `scope` itself gives the name `key`.
fn bound_in(scope: usize, key: u32) -> Option<usize> {
    NAMES.with(|m| {
        let m = m.borrow();
        m.stack(key)
            .iter()
            .rev()
            .take_while(|e| e.0 as usize >= scope)
            .find(|e| e.0 as usize == scope)
            .map(|e| e.1 as usize)
    })
}

/// `scope` defines the name `key` as `def`.
fn bind_name(scope: usize, key: u32, def: usize) {
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        let stack = m.stack_mut(key);
        let at = stack
            .iter()
            .rposition(|e| e.0 as usize <= scope)
            .map_or(0, |i| i + 1);
        stack.insert(at, (scope as u32, def as u32));
    })
}

/// The walk leaves `scope`: its names are no longer bound by it.
fn close_scope(scopes: &mut [Scope], scope: usize) {
    let keys = std::mem::take(&mut scopes[scope].keys);
    if keys.is_empty() {
        return;
    }
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        for &key in &keys {
            let stack = m.stack_mut(key);
            match stack.last() {
                Some(e) if e.0 as usize == scope => {
                    stack.pop();
                }
                _ => stack.retain(|e| e.0 as usize != scope),
            }
        }
    });
    scopes[scope].keys = keys;
}

/// terser `lib/scope.js` `AST_Scope.figure_out_scope` / `def_variable`,
/// reduced to the fields the compressor reads.
pub fn bind(root: &N) -> SymTable {
    bind_strict(root, false)
}

/// [`bind_strict`] for `drop_unused`, which reads the definitions and scopes but neither
/// `references` nor `ref_scope`: they are left empty (except under `ie8`, whose catch
/// rebinding moves references).
pub fn bind_defs(root: &N, strict: bool) -> SymTable {
    let lite = !IE8.with(|f| f.get());
    let saved = LITE.with(|l| l.replace(lite));
    let saved_kept = USE_KEPT.with(|k| k.replace(lite));
    let table = bind_strict(root, strict);
    if cfg!(debug_assertions) && table.copied.get() {
        USE_KEPT.with(|k| k.set(false));
        let walked = bind_strict(root, strict);
        if let Err(what) = same_tables(&table, &walked) {
            panic!("bind: a kept bind gave another table than the walk: {what}");
        }
    }
    USE_KEPT.with(|k| k.set(saved_kept));
    LITE.with(|l| l.set(saved));
    table
}

/// What `bind_defs` of a function made, kept for the binds of the scopes around it (a
/// compress pass runs `drop_unused`, and so a bind, on each scope from the inside out):
/// their walk copies it in instead of walking the function again. Only the names the
/// function does not declare depend on what is around it; their references are bound
/// again (`free`).
struct Kept {
    /// The function, which keeps its address while this is kept.
    root: N,
    /// The strictness of the code around it.
    strict: bool,
    /// The table, without its id maps.
    table: SymTable,
    /// `node_def` and `node_scope`.
    syms: Vec<(NodeId, u32)>,
    scopes: Vec<(NodeId, u32)>,
}

thread_local! {
    /// `bind_defs` may use and make kept binds (not under `ie8`, nor for the walk a kept
    /// bind is checked against).
    static USE_KEPT: Cell<bool> = const { Cell::new(false) };
    /// By the address of the function.
    static KEPT: RefCell<FxMap<usize, Rc<Kept>>> = RefCell::new(FxMap::default());
}

/// Forget the kept binds (they hold their trees, and the ids of one `minify`).
pub(crate) fn clear_kept() {
    KEPT.with(|k| k.borrow_mut().clear());
}

/// Keep `table`, the `bind_defs` of `root` in code of strictness `strict`, when it can
/// stand for a walk of `root`.
pub(crate) fn keep(root: &N, strict: bool, mut table: SymTable) {
    if !table.record_free || table.late_class || table.scope_pinned.iter().any(|p| *p) {
        return;
    }
    debug_assert_eq!(
        table.free.len(),
        table.defs.iter().filter(|d| d.scope == 0).count()
    );
    let syms = table.node_def.borrow().pairs();
    let scopes = table.node_scope.borrow().pairs();
    // Their buffers go back to the pool.
    table.node_def = RefCell::new(IdTable::default());
    table.node_scope = RefCell::new(IdTable::default());
    table.ref_scope = RefCell::new(IdTable::default());
    let kept = Kept {
        root: Rc::clone(root),
        strict,
        table,
        syms,
        scopes,
    };
    KEPT.with(|k| k.borrow_mut().insert(ptr(root), Rc::new(kept)));
}

/// Whether function `n` has a kept bind, and no class expression with a name under it.
pub(crate) fn kept_without_named_class(n: &N) -> bool {
    KEPT.with(|k| {
        k.borrow()
            .get(&ptr(n))
            .is_some_and(|b| Rc::ptr_eq(&b.root, n) && !b.table.named_class)
    })
}

/// For function `n` with a kept bind and none of drop_unused's rewrite triggers under it:
/// `f` of the names its assignments, updates and valued definitions write (the nodes).
pub(crate) fn kept_writes<R>(n: &N, f: impl FnOnce(&[NodeId]) -> R) -> Option<R> {
    let kept = KEPT.with(|k| {
        k.borrow()
            .get(&ptr(n))
            .filter(|b| Rc::ptr_eq(&b.root, n) && !b.table.rewrite_triggers)
            .cloned()
    })?;
    Some(f(&kept.table.write_nodes))
}

/// The kept bind of function `n` for code of strictness `strict`.
fn kept_of(n: &N, strict: bool) -> Option<Rc<Kept>> {
    KEPT.with(|k| {
        k.borrow()
            .get(&ptr(n))
            .filter(|b| b.strict == strict && Rc::ptr_eq(&b.root, n))
            .cloned()
    })
}

/// Copy the kept bind of function `n`, which the walk met in `scope`, into the table: the
/// same scopes, definitions and bindings, in the same order, as walking `n` there.
fn copy_kept(b: &Kept, n: &N, scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    let t = &b.table;
    table.copied.set(true);
    // The root's scope 0 is the scope around the function; its scope 1 the function's.
    let base = scopes.len();
    let at = |s: usize| base + s - 1;
    scopes.reserve(t.scope_parent.len());
    table.defs.reserve(t.defs.len());
    for s in 1..t.scope_parent.len() {
        let parent = match t.scope_parent[s] {
            Some(p) if p != 0 => at(p),
            _ => scope,
        };
        debug_assert!(t.fn_of[s] != 0);
        scopes.push(Scope {
            parent: Some(parent),
            fn_scope: at(t.fn_of[s]),
            func: t.fn_of[s] == s,
            lambda: b.table.scope_bits[s] & 1 != 0,
            pinned: false,
            loopish: t.scope_loopish[s],
            uses_arguments: t.scope_uses_arguments[s],
            strict: b.table.scope_bits[s] & 2 != 0,
            // Closed: its names are bound by no scope now.
            keys: Vec::new(),
            #[cfg(debug_assertions)]
            names: FxMap::default(),
        });
    }
    table.node_scope.borrow_mut().insert(n.id(), base);
    // The definitions in the order they were made: one of the function's own is copied,
    // one of scope 0 is whatever its name means here, found (or made) at its first
    // reference as the walk would.
    let mut map: Vec<u32> = Vec::with_capacity(t.defs.len());
    let mut free = t.free.iter();
    for (i, d) in t.defs.iter().enumerate() {
        if d.scope != 0 {
            let id = table.defs.len();
            let to = at(d.scope);
            table.defs.push(moved_def(d, to, at(d.fn_scope)));
            table.scope_defs.entry(to).or_default().push(id);
            map.push(id as u32);
            continue;
        }
        let &(made, nid) = free
            .next()
            .expect("bind: a definition of scope 0 without a reference");
        debug_assert_eq!(made as usize, i);
        let def = bind_ref(nid, &d.name, scope, scopes, table)
            .expect("bind: a reference without a definition");
        map.push(def as u32);
    }
    // The bindings as the walk of the function left them: every other reference to a
    // name of scope 0 sees what the first one saw (nothing between them changes what the
    // scopes around the function declare), and a node that was bound before (a subtree
    // that is in the tree twice) takes the later binding.
    {
        let mut defs = table.node_def.borrow_mut();
        for &(nid, d) in &b.syms {
            defs.insert(nid, map[d as usize] as usize);
        }
        let mut node_scope = table.node_scope.borrow_mut();
        let root = n.id();
        for &(nid, s) in &b.scopes {
            if nid != root {
                node_scope.insert(nid, at(s as usize));
            }
        }
    }
    table
        .class_scopes
        .extend(t.class_scopes.iter().map(|s| at(*s)));
    table.block_vars.extend(t.block_vars.iter().copied());
    table.has_var |= t.has_var;
    table.named_class |= t.named_class;
    // The root itself, kept by an earlier bind of it.
    table.own_named_fn |= table.record_free && scope == 0 && t.own_named_fn;
    table.rewrite_triggers |= t.rewrite_triggers;
    table.odd_callee |= t.odd_callee;
    // Counted at the end of this bind, by the definitions the nodes then have.
    table.write_nodes.extend(t.write_nodes.iter().copied());
    // The walk noted a declaration's own name before it came here, as the kept bind's did
    // first of all.
    let noted = usize::from(matches!(
        &n.data,
        Data::Func {
            kind: ast::FuncKind::Decl,
            name: Some(_),
            ..
        }
    ));
    table
        .decl_nodes
        .extend(t.decl_nodes[noted..].iter().copied());
}

/// `d` in another table, where its scopes have these numbers.
fn moved_def(d: &SymbolDef, scope: usize, fn_scope: usize) -> SymbolDef {
    SymbolDef {
        name: d.name.clone(),
        global: d.global,
        undeclared: d.undeclared,
        funarg: d.funarg,
        is_const: d.is_const,
        is_defun: d.is_defun,
        lambda_name: d.lambda_name,
        pinned: d.pinned,
        fn_scope,
        scope,
        block_scoped: d.block_scoped,
        lexical: d.lexical,
        non_lambda: d.non_lambda,
        init: d.init.clone(),
        fixed: d.fixed.clone(),
        fixed_null: d.fixed_null,
        var_decl: d.var_decl,
        exported: d.exported,
        export_mangle: d.export_mangle,
        export_listed: d.export_listed,
        suppress_fixed: d.suppress_fixed.clone(),
        assignments: d.assignments,
        escaped: d.escaped,
        direct_access: d.direct_access,
        recursive_refs: d.recursive_refs,
        chained: d.chained,
        references: d.references.clone(),
        clone_refs: d.clone_refs.clone(),
        single_use: d.single_use,
        replaced: d.replaced.clone(),
        orig_count: d.orig_count,
        origin: d.origin.clone(),
        eliminated: d.eliminated.clone(),
        unreplaced: d.unreplaced.clone(),
        // Counted again from the nodes (`write_nodes`, `decl_nodes`).
        write_sites: 0,
        droppable: false,
    }
}

/// Debug builds: whether two `bind_defs` tables of one root say the same.
fn same_tables(a: &SymTable, b: &SymTable) -> Result<(), String> {
    let opt_ptr = |n: &Option<N>| n.as_ref().map(ptr);
    if a.defs.len() != b.defs.len() {
        return Err(format!("{} definitions, {}", a.defs.len(), b.defs.len()));
    }
    for (i, (x, y)) in a.defs.iter().zip(&b.defs).enumerate() {
        let key = |d: &SymbolDef| {
            (
                (
                    d.name.clone(),
                    d.global,
                    d.undeclared,
                    d.funarg,
                    d.is_const,
                    d.is_defun,
                    d.pinned,
                ),
                (
                    d.fn_scope,
                    d.scope,
                    d.block_scoped,
                    d.lexical,
                    opt_ptr(&d.init),
                    opt_ptr(&d.fixed),
                    d.var_decl,
                ),
                (
                    d.exported,
                    d.export_mangle,
                    d.export_listed,
                    d.orig_count,
                    d.write_sites,
                    d.droppable,
                    d.references.clone(),
                ),
            )
        };
        if key(x) != key(y) {
            return Err(format!("definition {i}: {:?}, {:?}", key(x), key(y)));
        }
    }
    let pairs = |t: &RefCell<IdTable>| {
        let mut v: Vec<(NodeId, usize)> = t.borrow().iter().map(|(k, v)| (*k, *v)).collect();
        v.sort_unstable();
        v
    };
    if pairs(&a.node_def) != pairs(&b.node_def) {
        return Err("node_def".into());
    }
    if pairs(&a.node_scope) != pairs(&b.node_scope) {
        return Err("node_scope".into());
    }
    let sorted = |v: &[NodeId]| {
        let mut v = v.to_vec();
        v.sort_unstable();
        v
    };
    let checks = [
        ("scope_defs", a.scope_defs == b.scope_defs),
        ("scope_parent", a.scope_parent == b.scope_parent),
        ("fn_of", a.fn_of == b.fn_of),
        ("scope_pinned", a.scope_pinned == b.scope_pinned),
        ("scope_loopish", a.scope_loopish == b.scope_loopish),
        (
            "scope_uses_arguments",
            a.scope_uses_arguments == b.scope_uses_arguments,
        ),
        ("block_vars", a.block_vars == b.block_vars),
        ("class_scopes", a.class_scopes == b.class_scopes),
        (
            "flags",
            (a.has_var, a.rewrite_triggers, a.odd_callee, a.late_class)
                == (b.has_var, b.rewrite_triggers, b.odd_callee, b.late_class),
        ),
        (
            "names",
            (a.named_class, a.own_named_fn) == (b.named_class, b.own_named_fn),
        ),
        ("free", a.free == b.free),
        (
            "write_nodes",
            sorted(&a.write_nodes) == sorted(&b.write_nodes),
        ),
        ("decl_nodes", sorted(&a.decl_nodes) == sorted(&b.decl_nodes)),
        ("scope_bits", a.scope_bits == b.scope_bits),
    ];
    if let Some((what, _)) = checks.iter().find(|c| !c.1) {
        return Err(what.to_string());
    }
    Ok(())
}

/// `bind` with the strictness of the root's context: `module`, or a `"use strict"`
/// around (or at the start of) the root. A class root is strict anyway.
pub fn bind_strict(root: &N, strict: bool) -> SymTable {
    let strict = strict || matches!(&root.data, Data::Toplevel { body } if has_use_strict(body));
    // No scope is alive between binds: the place to bound the name table, and to leave
    // behind whatever the last bind had on the stacks.
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        if m.keys.len() > 1 << 20 || m.bind == u32::MAX {
            *m = NameTable::default();
        }
        m.bind += 1;
    });
    let mut scopes = vec![Scope {
        parent: None,
        fn_scope: 0,
        func: true,
        lambda: false,
        pinned: false,
        loopish: false,
        uses_arguments: false,
        strict,
        keys: Vec::new(),
        #[cfg(debug_assertions)]
        names: FxMap::default(),
    }];
    let mut table = SymTable {
        defs: Vec::new(),
        node_def: RefCell::new(IdTable::default()),
        node_scope: RefCell::new(IdTable::default()),
        ref_scope: RefCell::new(IdTable::default()),
        scope_defs: FxMap::default(),
        serial: {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        },
        scope_parent: Vec::new(),
        fn_of: Vec::new(),
        scope_pinned: Vec::new(),
        scope_loopish: Vec::new(),
        scope_uses_arguments: Vec::new(),
        fixed_of_node: ast::IdMap::default(),
        inlined_scopes: RefCell::new(HashSet::new()),
        inlined_nodes: RefCell::new(HashMap::new()),
        injected_vars: RefCell::new(HashMap::new()),
        block_vars: ast::IdSet::default(),
        odd_callee: false,
        has_var: false,
        rewrite_triggers: false,
        write_nodes: Vec::new(),
        decl_nodes: Vec::new(),
        free: Vec::new(),
        record_free: false,
        late_class: false,
        noted: false,
        named_class: false,
        own_named_fn: false,
        use_kept: false,
        copied: Cell::new(false),
        scope_bits: Vec::new(),
        scope_lambda: Vec::new(),
        class_scopes: HashSet::new(),
        copied_decls: RefCell::new(ast::IdSet::default()),
        fresh_refs: RefCell::new(ast::IdMap::default()),
        fresh_ref_nodes: RefCell::new(ast::IdSet::default()),
    };
    table.use_kept = USE_KEPT.with(|k| k.get()) && LITE.with(|l| l.get());
    table.noted = LITE.with(|l| l.get());
    table.record_free = table.noted && matches!(root.data, Data::Func { .. });
    table.bind_scope(root, 0);
    if let Data::Toplevel { body } = &root.data {
        hoist(body, 0, &mut scopes, &mut table);
        hoist_lexical(body, 0, &mut scopes, &mut table);
    }
    walk(root, 0, &mut scopes, &mut table);
    if IE8.with(|f| f.get()) {
        rebind_catches(&mut scopes, &mut table);
    }
    let (writes, decls) = (
        std::mem::take(&mut table.write_nodes),
        std::mem::take(&mut table.decl_nodes),
    );
    for id in &writes {
        if let Some(d) = table.node_def.borrow().get(id).copied() {
            table.defs[d].write_sites += 1;
            table.defs[d].droppable = true;
        }
    }
    for id in &decls {
        if let Some(d) = table.node_def.borrow().get(id).copied() {
            table.defs[d].droppable = true;
        }
    }
    if table.record_free {
        // A kept bind hands them to the bind that copies it.
        table.write_nodes = writes;
        table.decl_nodes = decls;
        table.scope_bits = scopes
            .iter()
            .map(|s| u8::from(s.lambda) | (u8::from(s.strict) << 1))
            .collect();
    }
    CATCH_SYMS.with(|c| c.borrow_mut().clear());
    table.scope_parent = scopes.iter().map(|s| s.parent).collect();
    table.fn_of = scopes.iter().map(|s| s.fn_scope).collect();
    table.scope_pinned = scopes.iter().map(|s| s.pinned).collect();
    table.scope_loopish = scopes.iter().map(|s| s.loopish).collect();
    table.scope_uses_arguments = scopes.iter().map(|s| s.uses_arguments).collect();
    table.scope_lambda = scopes.iter().map(|s| s.lambda).collect();
    table
}

thread_local! {
    /// The compressor's `ie8` option: `Compressor.compress` binds every pass with
    /// `figure_out_scope({ ie8 })` (and `resolve_defines` with the same).
    static IE8: Cell<bool> = const { Cell::new(false) };
    /// `bind_defs` is running: skip `references` and `ref_scope`.
    static LITE: Cell<bool> = const { Cell::new(false) };
    /// The catch parameters of the bind running now, with their catch scope, in tree
    /// order (`ie8` only).
    static CATCH_SYMS: RefCell<Vec<(N, usize)>> = const { RefCell::new(Vec::new()) };
}

/// Set by `compress` from its options (read by every bind during that compress);
/// returns the previous value, which a nested compress (`unsafe_Function`) restores.
pub(crate) fn set_ie8(on: bool) -> bool {
    IE8.with(|f| f.replace(on))
}

/// terser `figure_out_scope` pass 3 (`options.ie8`): each `AST_SymbolCatch` and the
/// references bound to it go to `scope.get_defun_scope().find_variable(name)`, a global
/// of that name, or a new definition in the defun scope (`def_variable(node)`); each of
/// them is `reference()`d there. The catch scope's own definition stays, with its old
/// references.
fn rebind_catches(scopes: &mut [Scope], table: &mut SymTable) {
    let catches = CATCH_SYMS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    for (node, cscope) in catches {
        let Some(old) = table.def_of(&node) else {
            continue;
        };
        let name = table.defs[old].name.clone();
        let defun = scopes[cscope].fn_scope;
        let def = match resolve_closed(table, scopes, defun, &name) {
            Some(def) => def,
            None => {
                define(
                    table,
                    scopes,
                    defun,
                    &name,
                    &node,
                    SymKind::Catch,
                    None,
                    false,
                );
                let Some(def) = resolve_closed(table, scopes, defun, &name) else {
                    continue;
                };
                // A definition of the function scope, not of a block.
                table.defs[def].block_scoped = false;
                // `define` counted `node` in `orig`; it is already bound to it.
                def
            }
        };
        let refs = table.defs[old].references.clone();
        for r in refs {
            table.node_def.borrow_mut().insert(r, def);
            table.defs[def].references.push(r);
        }
        table.node_def.borrow_mut().insert(node.id(), def);
        table.defs[def].references.push(node.id());
    }
}

/// What `bind_defs` notes for drop_unused on the way (`write_nodes`, `rewrite_triggers`).
fn note_for_drop_unused(n: &N, table: &mut SymTable) {
    let is_ref = |x: &N| {
        matches!(
            x.data,
            Data::Symbol {
                kind: SymKind::Ref,
                ..
            }
        )
    };
    let spliceable = |body: &[N]| {
        body.iter().any(|s| match &s.data {
            // terser `can_be_evicted_from_block`, for every statement of the block.
            Data::Block { body } => body.iter().all(|x| {
                !matches!(
                    x.data,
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
            }),
            _ => false,
        })
    };
    match &n.data {
        Data::Assign { left, .. } if is_ref(left) => table.write_nodes.push(left.id()),
        Data::Unary { op, expr, .. } if (op == "++" || op == "--") && is_ref(expr) => {
            table.write_nodes.push(expr.id())
        }
        Data::Seq { exprs } if exprs.len() < 2 => table.rewrite_triggers = true,
        Data::Block { body }
        | Data::Case { body, .. }
        | Data::Default { body }
        | Data::Toplevel { body }
        | Data::StaticBlock { body }
        | Data::Func { body, .. } => {
            if spliceable(body) {
                table.rewrite_triggers = true;
            }
            if let Data::Func {
                kind: ast::FuncKind::Decl,
                name: Some(name),
                ..
            } = &n.data
            {
                table.decl_nodes.push(name.id());
            }
        }
        Data::Class {
            stmt: true,
            name: Some(name),
            ..
        } => table.decl_nodes.push(name.id()),
        Data::Defs { defs, .. } => {
            let mut valued = false;
            for d in defs {
                if let Data::VarDef { name, value } = &d.data {
                    if (value.is_none() && valued)
                        || matches!(&name.data, Data::Destructuring { array: false, names } if names.is_empty())
                    {
                        table.rewrite_triggers = true;
                    }
                    valued |= value.is_some();
                    if matches!(name.data, Data::Symbol { .. }) {
                        if value.is_some() {
                            table.write_nodes.push(name.id());
                        } else {
                            table.decl_nodes.push(name.id());
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// The walk of `n`: a reference is bound and a node without children is passed here, at
/// the call (half the nodes of a tree).
#[inline(always)]
fn walk(n: &N, scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    match &n.data {
        Data::Symbol { name, kind, .. } => {
            if *kind == SymKind::Ref {
                bind_ref(n.id(), name, scope, scopes, table);
            }
        }
        Data::This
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
        | Data::ImportMeta => {}
        _ => walk_node(n, scope, scopes, table),
    }
}

fn walk_node(n: &N, scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    if LITE.with(|l| l.get()) {
        note_for_drop_unused(n, table);
        match &n.data {
            // Scope 1 is the root function's.
            Data::Func {
                kind: ast::FuncKind::Expr,
                name: Some(_),
                ..
            } => table.own_named_fn |= table.record_free && scopes[scope].fn_scope == 1,
            Data::Class {
                stmt: false,
                name: Some(_),
                ..
            } => table.named_class = true,
            _ => {}
        }
    }
    match &n.data {
        Data::Func { .. }
            if table.use_kept
                && kept_of(n, scopes[scope].strict).is_some_and(|b| {
                    copy_kept(&b, n, scope, scopes, table);
                    true
                }) => {}
        Data::Func {
            kind,
            name,
            args,
            body,
            ..
        } => {
            let id = push_func(scope, scopes);
            scopes[id].lambda = !matches!(kind, ast::FuncKind::Arrow);
            scopes[id].strict |= has_use_strict(body);
            table.bind_scope(n, id);
            if let Some(name_node) = name {
                if let Some(sym_name) = sym(name_node) {
                    // terser `scope.js`: a declaration name is only on the enclosing
                    // scope (`AST_SymbolDefun`). A function expression's name is bound
                    // inside the function (`AST_SymbolLambda`) and its `init` is the function.
                    if !matches!(kind, ast::FuncKind::Decl) {
                        define(
                            table,
                            scopes,
                            id,
                            sym_name,
                            name_node,
                            SymKind::Defun,
                            Some(Rc::clone(n)),
                            false,
                        );
                    }
                }
            }
            for arg in args {
                if let Some(sym_name) = sym(arg) {
                    define(
                        table,
                        scopes,
                        id,
                        sym_name,
                        arg,
                        SymKind::Funarg,
                        None,
                        false,
                    );
                } else {
                    define_pattern(table, scopes, id, arg, SymKind::Funarg);
                }
            }
            // `var` and `function` declarations are hoisted to the function scope
            // before any reference is resolved. terser `figure_out_scope`.
            hoist(body, id, scopes, table);
            // `let`/`const` in the body are in scope before any reference is resolved.
            hoist_lexical(body, id, scopes, table);
            // Default values and computed keys in the parameters are uses. terser resolves
            // them in the function's own scope, so a name the body declares (`var`, `let`,
            // `const`, a function) is what `(a = x) => { const x = 1 }` reads.
            for arg in args {
                if sym(arg).is_none() {
                    walk(arg, id, scopes, table);
                }
            }
            for stmt in body {
                walk(stmt, id, scopes, table);
            }
            close_scope(scopes, id);
        }
        // `class Name` puts `Name` on the enclosing scope. `class Name` in an
        // expression puts `Name` on the class body only, so it does not count
        // as a use of an outer `var Name`.
        Data::Class {
            name,
            extends,
            props,
            stmt,
        } => {
            let id = push_block(scope, scopes);
            scopes[id].strict = true;
            table.bind_scope(n, id);
            table.class_scopes.insert(id);
            if let Some(name) = name {
                if let Some(sym_name) = sym(name) {
                    let (dest, kind) = if *stmt {
                        (scope, SymKind::DefClass)
                    } else {
                        (id, SymKind::Class)
                    };
                    // terser `def_function(node, defun)`: a class declaration's `init` is the class.
                    // A declaration was defined ahead by `hoist_lexical`.
                    let init = if *stmt { Some(Rc::clone(n)) } else { None };
                    if !(*stmt && table.def_of(name).is_some()) {
                        table.late_class |= *stmt;
                        define(table, scopes, dest, sym_name, name, kind, init, false);
                    }
                }
            }
            // terser `figure_out_scope`: a class is an `AST_Scope`, so `extends` is
            // resolved from inside it (`sym.scope` is the class).
            if let Some(extends) = extends {
                walk(extends, id, scopes, table);
            }
            for prop in props {
                walk(prop, id, scopes, table);
            }
            close_scope(scopes, id);
        }
        // terser `AST_ClassStaticBlock` is an `AST_Scope` (not a block scope): its `var`s
        // and functions are its own (`get_defun_scope()` is the static block).
        Data::StaticBlock { body } => {
            let id = push_func(scope, scopes);
            scopes[id].strict = true;
            table.bind_scope(n, id);
            hoist(body, id, scopes, table);
            hoist_lexical(body, id, scopes, table);
            for stmt in body {
                walk(stmt, id, scopes, table);
            }
            close_scope(scopes, id);
        }
        Data::Block { body } => {
            let id = push_block(scope, scopes);
            table.bind_scope(n, id);
            hoist_lexical(body, id, scopes, table);
            hoist_block_defuns(body, id, scopes, table);
            for stmt in body {
                walk(stmt, id, scopes, table);
            }
            close_scope(scopes, id);
        }
        // terser `AST_IterationStatement.is_block_scope`: a `let` / `const`
        // in the head belongs to the loop, not to the enclosing scope.
        Data::For { .. }
        | Data::ForIn { .. }
        | Data::ForOf { .. }
        | Data::While { .. }
        | Data::Do { .. } => {
            let id = push_block(scope, scopes);
            scopes[id].loopish = true;
            table.bind_scope(n, id);
            ast::walk_children(n, &mut |c| walk(c, id, scopes, table));
            close_scope(scopes, id);
        }
        // `AST_Switch` is a block scope for its cases; the discriminant is
        // in the enclosing scope.
        Data::Switch { expr, body } => {
            walk(expr, scope, scopes, table);
            let id = push_block(scope, scopes);
            scopes[id].loopish = true;
            table.bind_scope(n, id);
            for arm in body {
                if let Data::Case { body, .. } | Data::Default { body } = &arm.data {
                    hoist_lexical(body, id, scopes, table);
                    hoist_block_defuns(body, id, scopes, table);
                }
            }
            for arm in body {
                walk(arm, id, scopes, table);
            }
            close_scope(scopes, id);
        }
        Data::Catch { arg, body } => {
            let id = push_block(scope, scopes);
            scopes[id].loopish = true;
            table.bind_scope(n, id);
            if let Some(arg) = arg {
                if IE8.with(|f| f.get()) {
                    let mut names = Vec::new();
                    pattern_symbols(arg, &mut names);
                    CATCH_SYMS.with(|c| c.borrow_mut().extend(names.into_iter().map(|n| (n, id))));
                }
                if let Some(sym_name) = sym(arg) {
                    define(
                        table,
                        scopes,
                        id,
                        sym_name,
                        arg,
                        SymKind::Catch,
                        None,
                        false,
                    );
                } else {
                    // A destructuring parameter: its defaults and computed keys are uses.
                    define_pattern(table, scopes, id, arg, SymKind::Catch);
                    walk(arg, id, scopes, table);
                }
            }
            if let (Some(arg), Data::Block { body: stmts }) = (arg, &body.data) {
                note_catch_redeclaration(arg, stmts);
            }
            walk(body, id, scopes, table);
            close_scope(scopes, id);
        }
        Data::Defs { kind, defs, .. } => {
            let fn_scope = scopes[scope].fn_scope;
            table.has_var |= matches!(kind, DefKind::Var);
            let dest = if matches!(kind, DefKind::Var) {
                fn_scope
            } else {
                scope
            };
            for def in defs {
                let Data::VarDef { name, value } = &def.data else {
                    continue;
                };
                let sk = match kind {
                    DefKind::Const => SymKind::Const,
                    DefKind::Let => SymKind::Let,
                    _ => SymKind::Var,
                };
                let Some(sym_name) = sym(name) else {
                    // Destructuring pattern: its names are declared (terser
                    // `AST_SymbolDeclaration` inside `AST_Destructuring`), and
                    // its defaults, computed keys and the initializer are uses.
                    define_pattern(table, scopes, dest, name, sk);
                    walk(name, scope, scopes, table);
                    if let Some(value) = value {
                        walk(value, scope, scopes, table);
                    }
                    continue;
                };
                define(
                    table,
                    scopes,
                    dest,
                    sym_name,
                    name,
                    sk,
                    value.clone(),
                    false,
                );
                if dest != scope {
                    table.block_vars.insert(name.id());
                    // terser `scope.js`: a `var` declared in a block scope takes
                    // `scope.find_variable(node)` as its `thedef`. That differs from the
                    // function's definition only for a `catch` parameter of the same
                    // name: `catch (a) { var a }` declares `a` on the function, but the
                    // `var`'s name is the catch parameter's.
                    if let Some(found) = resolve(scopes, scope, sym_name) {
                        let d = &table.defs[found];
                        if d.block_scoped
                            && !d.lexical
                            && found != table.def_of(name).unwrap_or(found)
                        {
                            table.bind_def(name, found);
                        }
                    }
                }
                if let Some(value) = value {
                    walk(value, scope, scopes, table);
                }
            }
        }
        Data::With { expr, body } => {
            pin_fn(table, scopes, scope);
            walk(expr, scope, scopes, table);
            walk(body, scope, scopes, table);
        }
        Data::Call { expr, args, .. } => {
            // terser `scope.js`: an `eval` reference whose parent is a call (the callee
            // or an argument) sets `uses_eval`, whatever `eval` resolves to.
            let is_eval = |n: &N| matches!(&n.data, Data::Symbol { kind: SymKind::Ref, name, .. } if name == "eval");
            if is_eval(expr) || args.iter().any(is_eval) {
                pin_fn(table, scopes, scope);
            }
            if !matches!(
                expr.data,
                Data::Symbol { .. }
                    | Data::Dot { .. }
                    | Data::Sub { .. }
                    | Data::Call { .. }
                    | Data::Super
                    | Data::This
            ) {
                table.odd_callee = true;
            }
            // `AST_Call._walk`: the arguments, then the callee.
            for arg in args {
                walk(arg, scope, scopes, table);
            }
            walk(expr, scope, scopes, table);
        }
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => {
            bind_ref(n.id(), name, scope, scopes, table);
        }
        Data::Export {
            is_default,
            names,
            value,
            definition,
            module_name,
            ..
        } => {
            if let Some(def) = definition {
                walk(def, scope, scopes, table);
                let default_decl = *is_default
                    && matches!(
                        def.data,
                        Data::Func {
                            kind: ast::FuncKind::Decl,
                            ..
                        } | Data::Class { stmt: true, .. }
                    );
                // terser `mark_export`: a default function or class declaration is
                // `MASK_EXPORT_WANT_MANGLE`, still exposed but mangleable.
                let mut bound = Vec::new();
                exported_names(def, &mut bound);
                for name in bound {
                    if let Some(id) = resolve(scopes, scope, &name) {
                        table.defs[id].exported = true;
                        table.defs[id].export_mangle = default_decl;
                    }
                }
            }
            if let Some(value) = value {
                walk(value, scope, scopes, table);
            }
            if let (Some(names), None) = (names, module_name) {
                for m in names {
                    let Data::NameMap { name, .. } = &m.data else {
                        continue;
                    };
                    let Some(local) = sym(name) else { continue };
                    if let Some(id) = resolve(scopes, scope, local) {
                        table.bind_def(name, id);
                        table.defs[id].export_listed = true;
                    }
                }
            }
        }
        // Every other node: terser's `_walk` order.
        _ => ast::walk_children(n, &mut |c| walk(c, scope, scopes, table)),
    }
}

/// A reference `nid` to `name` in `scope`: the walk's `AST_SymbolRef`. Gives its definition.
fn bind_ref(
    nid: NodeId,
    name: &str,
    scope: usize,
    scopes: &mut [Scope],
    table: &mut SymTable,
) -> Option<usize> {
    let lite = LITE.with(|l| l.get());
    if !lite {
        table.ref_scope.borrow_mut().insert(nid, scope);
    }
    // The nearest non-arrow function has its own `arguments`, so an outer
    // binding of that name is not reached from inside it.
    let own_arguments = (name == "arguments")
        .then(|| arguments_scope(scopes, scope))
        .flatten()
        .filter(|&lambda| resolve_upto(scopes, scope, name, lambda).is_none());
    let def = if let Some(lambda) = own_arguments {
        // terser `AST_Lambda.init_scope_vars`: every non-arrow function
        // defines `arguments` (an `AST_SymbolFunarg`), so a reference in
        // it, or in an arrow inside it, is declared. Defined here on the
        // first reference only.
        define_id(
            table,
            scopes,
            lambda,
            name,
            nid,
            SymKind::Funarg,
            None,
            false,
        );
        table.def_of_id(nid)
    } else if let Some(id) = resolve(scopes, scope, name) {
        table.bind_def_id(nid, id);
        Some(id)
    } else {
        define_id(table, scopes, 0, name, nid, SymKind::Ref, None, true);
        table.def_of_id(nid)
    };
    if let Some(id) = def {
        // terser `node.reference()`: `def.references.push(this)`. `reduce_vars`
        // (`reset_def`) clears and recounts them.
        if !lite {
            table.defs[id].references.push(nid);
        }
        // scope.js: `sym.scope instanceof AST_Lambda && name == "arguments"` sets
        // `uses_arguments` on that function.
        if name == "arguments" {
            let s = table.defs[id].scope;
            if s != 0 && scopes[s].func {
                scopes[s].uses_arguments = true;
            }
        }
    }
    def
}

fn exported_names(n: &N, out: &mut Vec<String>) {
    match &n.data {
        Data::Func {
            name: Some(name), ..
        }
        | Data::Class {
            name: Some(name), ..
        } => {
            if let Some(s) = sym(name) {
                out.push(s.to_string());
            }
        }
        Data::Defs { defs, .. } => {
            for d in defs {
                if let Data::VarDef { name, .. } = &d.data {
                    binding_names(name, out);
                }
            }
        }
        _ => {}
    }
}

fn binding_names(n: &N, out: &mut Vec<String>) {
    match &n.data {
        Data::Symbol { name, .. } => out.push(name.clone()),
        Data::Destructuring { names, .. } => names.iter().for_each(|x| binding_names(x, out)),
        Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => binding_names(left, out),
        Data::Prop { value, .. } => binding_names(value, out),
        _ => {}
    }
}

fn hoist(stmts: &[N], fn_scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    hoist_in(stmts, fn_scope, scopes, table, false);
}

/// `nested`: `stmts` is in a block of the function scope. In strict mode a function
/// declaration there belongs to the block (`hoist_block_defuns`).
fn hoist_in(
    stmts: &[N],
    fn_scope: usize,
    scopes: &mut Vec<Scope>,
    table: &mut SymTable,
    nested: bool,
) {
    for stmt in stmts {
        match &stmt.data {
            Data::Func { .. } if nested && scopes[fn_scope].strict => {}
            Data::Func { .. } => {
                if let Data::Func {
                    kind: ast::FuncKind::Decl,
                    name: Some(name),
                    ..
                } = &stmt.data
                {
                    if let Some(sym_name) = sym(name) {
                        // terser `scope.js` `def_function`: a declaration's `init` is the function.
                        define(
                            table,
                            scopes,
                            fn_scope,
                            sym_name,
                            name,
                            SymKind::Defun,
                            Some(Rc::clone(stmt)),
                            false,
                        );
                    }
                }
            }
            Data::Defs {
                kind: DefKind::Var,
                defs,
                ..
            } => {
                for def in defs {
                    let Data::VarDef { name, value } = &def.data else {
                        continue;
                    };
                    let Some(sym_name) = sym(name) else {
                        define_pattern(table, scopes, fn_scope, name, SymKind::Var);
                        continue;
                    };
                    define(
                        table,
                        scopes,
                        fn_scope,
                        sym_name,
                        name,
                        SymKind::Var,
                        value.clone(),
                        false,
                    );
                }
            }
            Data::Block { body } | Data::StaticBlock { body } => {
                hoist_in(body, fn_scope, scopes, table, true)
            }
            Data::If { body, alt, .. } => {
                hoist_node(body, fn_scope, scopes, table);
                if let Some(alt) = alt {
                    hoist_node(alt, fn_scope, scopes, table);
                }
            }
            Data::For { init, body, .. } => {
                if let Some(init) = init {
                    hoist_node(init, fn_scope, scopes, table);
                }
                hoist_node(body, fn_scope, scopes, table);
            }
            Data::ForIn { init, body, .. } | Data::ForOf { init, body, .. } => {
                hoist_node(init, fn_scope, scopes, table);
                hoist_node(body, fn_scope, scopes, table);
            }
            Data::While { body, .. }
            | Data::Do { body, .. }
            | Data::Labeled { body, .. }
            | Data::With { body, .. } => {
                hoist_node(body, fn_scope, scopes, table);
            }
            Data::Switch { body, .. } => {
                for arm in body {
                    hoist_node(arm, fn_scope, scopes, table);
                }
            }
            Data::Case { body, .. } | Data::Default { body } => {
                hoist_in(body, fn_scope, scopes, table, true)
            }
            Data::Try {
                body,
                catch,
                finally,
            } => {
                hoist_node(body, fn_scope, scopes, table);
                if let Some(catch) = catch {
                    hoist_node(catch, fn_scope, scopes, table);
                }
                if let Some(finally) = finally {
                    hoist_node(finally, fn_scope, scopes, table);
                }
            }
            Data::Catch { body, .. } | Data::Finally { body } => {
                hoist_node(body, fn_scope, scopes, table)
            }
            Data::Export {
                definition: Some(def),
                ..
            } => hoist_in(std::slice::from_ref(def), fn_scope, scopes, table, nested),
            // terser `scope.def_variable(node)` for an `AST_SymbolImport`: the
            // local name of every import is a module binding.
            Data::Import {
                imported_name,
                imported_names,
                ..
            } => {
                let mut locals: Vec<N> = imported_name.iter().cloned().collect();
                for m in imported_names.iter().flatten() {
                    if let Data::NameMap { name, .. } = &m.data {
                        locals.push(Rc::clone(name));
                    }
                }
                for local in locals {
                    if let Data::Symbol {
                        name,
                        kind: SymKind::Import,
                        ..
                    } = &local.data
                    {
                        define(
                            table,
                            scopes,
                            fn_scope,
                            name,
                            &local,
                            SymKind::Import,
                            None,
                            false,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

/// Direct `let`/`const` in this statement list, before nested references.
fn hoist_lexical(stmts: &[N], scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    for stmt in stmts {
        let stmt = match &stmt.data {
            Data::Export {
                definition: Some(def),
                ..
            } => def,
            _ => stmt,
        };
        // A class declaration is bound before any reference is resolved too (terser
        // resolves references after every definition, scope.js pass 2).
        if let Data::Class {
            stmt: true,
            name: Some(name),
            ..
        } = &stmt.data
        {
            if let Some(sym_name) = sym(name) {
                define(
                    table,
                    scopes,
                    scope,
                    sym_name,
                    name,
                    SymKind::DefClass,
                    Some(Rc::clone(stmt)),
                    false,
                );
            }
            continue;
        }
        let Data::Defs { kind, defs, .. } = &stmt.data else {
            continue;
        };
        if matches!(kind, DefKind::Var) {
            continue;
        }
        for def in defs {
            let Data::VarDef { name, value } = &def.data else {
                continue;
            };
            let sk = match kind {
                DefKind::Const => SymKind::Const,
                DefKind::Let => SymKind::Let,
                _ => SymKind::Var,
            };
            let Some(sym_name) = sym(name) else {
                define_pattern(table, scopes, scope, name, sk);
                continue;
            };
            define(
                table,
                scopes,
                scope,
                sym_name,
                name,
                sk,
                value.clone(),
                false,
            );
        }
    }
}

/// terser's `AST_Catch` holds its statements itself, so a `let`, `const` or `using` of the
/// clause's top level that has the name of the parameter redeclares it; the compressor's scopes
/// keep the two apart, and this notes the sign (`ast::note_early_check`).
fn note_catch_redeclaration(arg: &N, stmts: &[N]) {
    let mut names: Option<Vec<N>> = None;
    for stmt in stmts {
        let Data::Defs {
            kind: DefKind::Let | DefKind::Const | DefKind::Using,
            defs,
            ..
        } = &stmt.data
        else {
            continue;
        };
        let names = names.get_or_insert_with(|| {
            let mut v = Vec::new();
            pattern_symbols(arg, &mut v);
            if let Some(_) = sym(arg) {
                v.push(arg.clone());
            }
            v
        });
        for def in defs {
            let Data::VarDef { name, .. } = &def.data else {
                continue;
            };
            let mut declared = Vec::new();
            pattern_symbols(name, &mut declared);
            if sym(name).is_some() {
                declared.push(name.clone());
            }
            if declared
                .iter()
                .any(|d| names.iter().any(|a| sym(a) == sym(d)))
            {
                ast::note_early_check();
                return;
            }
        }
    }
}

/// The names a binding pattern declares: terser `AST_SymbolDeclaration`s
/// inside an `AST_Destructuring` or a parameter default. Their `init` is
/// null, as `def_variable(node, null)` gives a pattern name.
fn define_pattern(
    table: &mut SymTable,
    scopes: &mut [Scope],
    scope: usize,
    pat: &N,
    kind: SymKind,
) {
    let mut names = Vec::new();
    pattern_symbols(pat, &mut names);
    for name_node in names {
        if let Some(sym_name) = sym(&name_node) {
            define(
                table, scopes, scope, sym_name, &name_node, kind, None, false,
            );
        }
    }
}

/// Declaration symbols of a pattern, left to right, without defaults or computed keys.
pub fn pattern_symbols(n: &N, out: &mut Vec<N>) {
    match &n.data {
        Data::Symbol { kind, .. } if *kind != SymKind::Ref => out.push(Rc::clone(n)),
        Data::Destructuring { names, .. } => names.iter().for_each(|x| pattern_symbols(x, out)),
        Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => {
            pattern_symbols(left, out)
        }
        Data::Prop { value, .. } => pattern_symbols(value, out),
        _ => {}
    }
}

fn hoist_node(n: &N, fn_scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    match &n.data {
        Data::Block { body } | Data::StaticBlock { body } => {
            hoist_in(body, fn_scope, scopes, table, true)
        }
        _ => hoist_in(std::slice::from_ref(n), fn_scope, scopes, table, true),
    }
}

/// terser `scope.js` `AST_SymbolDefun` under `"use strict"`: a function declaration
/// directly in a block (or a `switch` case) is defined on that block scope.
fn hoist_block_defuns(stmts: &[N], scope: usize, scopes: &mut Vec<Scope>, table: &mut SymTable) {
    if !scopes[scope].strict {
        return;
    }
    for stmt in stmts {
        if let Data::Func {
            kind: ast::FuncKind::Decl,
            name: Some(name),
            ..
        } = &stmt.data
        {
            if let Some(sym_name) = sym(name) {
                define(
                    table,
                    scopes,
                    scope,
                    sym_name,
                    name,
                    SymKind::Defun,
                    Some(Rc::clone(stmt)),
                    false,
                );
            }
        }
    }
}

/// A `"use strict"` directive in a directive prologue.
fn has_use_strict(body: &[N]) -> bool {
    body.iter()
        .take_while(|s| matches!(s.data, Data::Directive { .. }))
        .any(|s| matches!(&s.data, Data::Directive { value, .. } if value == "use strict"))
}

/// The function whose `arguments` a reference from `scope` reads: the
/// nearest enclosing non-arrow function.
fn arguments_scope(scopes: &[Scope], mut scope: usize) -> Option<usize> {
    loop {
        if scopes[scope].lambda {
            return Some(scope);
        }
        scope = scopes[scope].parent?;
    }
}

fn push_func(parent: usize, scopes: &mut Vec<Scope>) -> usize {
    let id = scopes.len();
    scopes.push(Scope {
        parent: Some(parent),
        fn_scope: id,
        func: true,
        lambda: false,
        pinned: false,
        loopish: false,
        uses_arguments: false,
        strict: scopes[parent].strict,
        keys: Vec::new(),
        #[cfg(debug_assertions)]
        names: FxMap::default(),
    });
    id
}

fn push_block(parent: usize, scopes: &mut Vec<Scope>) -> usize {
    let fn_scope = scopes[parent].fn_scope;
    let id = scopes.len();
    scopes.push(Scope {
        parent: Some(parent),
        fn_scope,
        func: false,
        lambda: false,
        pinned: false,
        loopish: false,
        uses_arguments: false,
        strict: scopes[parent].strict,
        keys: Vec::new(),
        #[cfg(debug_assertions)]
        names: FxMap::default(),
    });
    id
}

#[inline]
fn define(
    table: &mut SymTable,
    scopes: &mut [Scope],
    scope: usize,
    name: &str,
    node: &N,
    kind: SymKind,
    init: Option<N>,
    undeclared: bool,
) {
    let before = table.defs.len();
    define_id(
        table,
        scopes,
        scope,
        name,
        node.id(),
        kind,
        init,
        undeclared,
    );
    if table.defs.len() > before {
        table.defs[before].origin = Some(node.clone());
    }
}

fn define_id(
    table: &mut SymTable,
    scopes: &mut [Scope],
    scope: usize,
    name: &str,
    node: NodeId,
    kind: SymKind,
    init: Option<N>,
    undeclared: bool,
) {
    let key = name_key(name);
    let bound = bound_in(scope, key);
    #[cfg(debug_assertions)]
    assert_eq!(
        bound,
        scopes[scope].names.get(&key).copied(),
        "bind: the binding stack of {name} disagrees with scope {scope}"
    );
    if let Some(id) = bound {
        // `hoist` and the walk both define a `var` / `function` name: one `def.orig` entry.
        let again = table.def_of_id(node) == Some(id);
        table.bind_def_id(node, id);
        if again {
            // `hoist` defined this very name already: one `def.orig` entry, and the
            // walk does not give the `var` an `init` again (terser `def_variable`).
            return;
        }
        table.defs[id].orig_count = table.defs[id].orig_count.saturating_add(1);
        // `AST_SymbolLambda` is a function expression's name (a declaration's is `AST_SymbolDefun`).
        let is_lambda = kind == SymKind::Defun
            && init.as_ref().is_some_and(|i| {
                matches!(
                    i.data,
                    Data::Func {
                        kind: ast::FuncKind::Expr,
                        ..
                    }
                )
            });
        // A name declared again with a `let`, `const`, `using` or catch parameter on a name that
        // is not just a function's, or with a `var` or parameter on a lexical one, is a
        // redeclaration terser's scope pass throws on: `minify` examines the tree for it.
        if (matches!(kind, SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Catch) && table.defs[id].non_lambda)
            || (matches!(kind, SymKind::Var | SymKind::Funarg) && table.defs[id].lexical)
            // A function declaration after a lexical name: the other order is the error.
            || (kind == SymKind::Defun && !is_lambda && table.defs[id].lexical)
        {
            ast::note_early_check();
        }
        table.defs[id].non_lambda |= !is_lambda;
        table.defs[id].lexical |= matches!(kind, SymKind::Let | SymKind::Const | SymKind::Using);
        // terser `def_variable`: a function expression's own name (`init` an
        // `AST_Function`) gives way to the parameter, `var` or inner function that
        // redeclares it, and only a function brings an `init`.
        let lambda_init = table.defs[id].init.as_ref().is_some_and(|i| {
            matches!(
                i.data,
                Data::Func {
                    kind: ast::FuncKind::Expr,
                    ..
                }
            )
        });
        // terser `def_function`: a later declaration replaces an `AST_Defun`
        // init (`if (!def.init || def.init instanceof AST_Defun)`), so the last
        // `function g` in source order is the fixed value.
        let defun_init = matches!(
            table.defs[id].init.as_ref().map(|i| &i.data),
            Some(Data::Func {
                kind: ast::FuncKind::Decl,
                ..
            })
        );
        if lambda_init {
            table.defs[id].init = if kind == SymKind::Defun { init } else { None };
            // A `var`, `let` or `const` has `init` `null` (`fixed === null` at reset), a parameter
            // `undefined`.
            table.defs[id].var_decl |= matches!(kind, SymKind::Var | SymKind::Let | SymKind::Const);
        } else if table.defs[id].init.is_none() || (kind == SymKind::Defun && defun_init) {
            table.defs[id].init = init;
        }
        return;
    }
    let id = table.defs.len();
    if scope == 0 && table.record_free {
        table.free.push((id as u32, node));
    }
    let fn_scope = scopes[scope].fn_scope;
    let pinned = scopes[fn_scope].pinned;
    table.defs.push(SymbolDef {
        name: name.to_string(),
        global: scopes[scope].parent.is_none(),
        undeclared,
        funarg: kind == SymKind::Funarg,
        is_const: kind == SymKind::Const,
        is_defun: kind == SymKind::Defun,
        lambda_name: kind == SymKind::Defun
            && init.as_ref().is_some_and(|i| {
                matches!(
                    i.data,
                    Data::Func {
                        kind: ast::FuncKind::Expr,
                        ..
                    }
                )
            }),
        pinned,
        fn_scope,
        scope,
        block_scoped: matches!(kind, SymKind::Let | SymKind::Const | SymKind::Catch),
        lexical: matches!(kind, SymKind::Let | SymKind::Const | SymKind::Using),
        non_lambda: !(kind == SymKind::Defun
            && init.as_ref().is_some_and(|i| {
                matches!(
                    i.data,
                    Data::Func {
                        kind: ast::FuncKind::Expr,
                        ..
                    }
                )
            })),
        init,
        fixed: None,
        fixed_null: false,
        var_decl: matches!(
            kind,
            SymKind::Var | SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Catch
        ),
        exported: false,
        export_mangle: false,
        export_listed: false,
        suppress_fixed: Cell::new(false),
        assignments: 0,
        escaped: 0,
        direct_access: false,
        recursive_refs: 0,
        chained: false,
        references: Vec::new(),
        clone_refs: Cell::new(0),
        single_use: SingleUse::No,
        replaced: Cell::new(0),
        orig_count: 1,
        origin: None,
        eliminated: Cell::new(0),
        unreplaced: Cell::new(0),
        write_sites: 0,
        droppable: false,
    });
    bind_name(scope, key, id);
    scopes[scope].keys.push(key);
    #[cfg(debug_assertions)]
    scopes[scope].names.insert(key, id);
    table.bind_def_id(node, id);
    table.scope_defs.entry(scope).or_default().push(id);
}

/// terser `scope.js`: `with` sets `uses_with` and a direct `eval` sets
/// `uses_eval` on every enclosing scope, so all of them are `pinned()`.
fn pin_fn(table: &mut SymTable, scopes: &mut [Scope], scope: usize) {
    let mut chain = Vec::new();
    let mut cur = Some(scopes[scope].fn_scope);
    while let Some(s) = cur {
        chain.push(s);
        scopes[s].pinned = true;
        cur = scopes[s].parent.map(|p| scopes[p].fn_scope);
    }
    for def in &mut table.defs {
        if chain.contains(&def.fn_scope) {
            def.pinned = true;
        }
    }
}

/// `resolve` from `scope` up to and including `stop`.
fn resolve_upto(scopes: &[Scope], scope: usize, name: &str, stop: usize) -> Option<usize> {
    let found = NAMES.with(|m| {
        let m = m.borrow();
        let key = *m.keys.get(name)?;
        m.stack(key)
            .iter()
            .rev()
            .find(|e| e.0 as usize <= scope)
            .filter(|e| e.0 as usize >= stop)
            .map(|e| e.1 as usize)
    });
    #[cfg(debug_assertions)]
    assert_eq!(
        found,
        resolve_chain(scopes, scope, name, Some(stop)),
        "bind: the binding stack of {name} disagrees with the scope chain"
    );
    let _ = scopes;
    found
}

/// The definition a reference to `name` in `scope` sees, while the walk is in `scope`.
fn resolve(scopes: &[Scope], scope: usize, name: &str) -> Option<usize> {
    let found = NAMES.with(|m| {
        let m = m.borrow();
        let key = *m.keys.get(name)?;
        m.stack(key)
            .iter()
            .rev()
            .find(|e| e.0 as usize <= scope)
            .map(|e| e.1 as usize)
    });
    #[cfg(debug_assertions)]
    assert_eq!(
        found,
        resolve_chain(scopes, scope, name, None),
        "bind: the binding stack of {name} disagrees with the scope chain"
    );
    let _ = scopes;
    found
}

/// Debug builds: `resolve` / `resolve_upto` by a search of the scope chain.
#[cfg(debug_assertions)]
fn resolve_chain(
    scopes: &[Scope],
    mut scope: usize,
    name: &str,
    stop: Option<usize>,
) -> Option<usize> {
    let key = NAMES.with(|m| m.borrow().keys.get(name).copied())?;
    loop {
        if let Some(id) = scopes[scope].names.get(&key) {
            return Some(*id);
        }
        if Some(scope) == stop {
            return None;
        }
        scope = scopes[scope].parent?;
    }
}

/// `resolve` after the walk, when every scope is closed (`ie8`'s catch rebinding).
fn resolve_closed(
    table: &SymTable,
    scopes: &[Scope],
    mut scope: usize,
    name: &str,
) -> Option<usize> {
    loop {
        if let Some(id) = table
            .scope_defs
            .get(&scope)
            .and_then(|ids| ids.iter().copied().find(|id| table.defs[*id].name == name))
        {
            return Some(id);
        }
        scope = scopes[scope].parent?;
    }
}

fn sym(n: &N) -> Option<&str> {
    match &n.data {
        Data::Symbol { name, .. } => Some(name),
        _ => None,
    }
}

pub fn ptr(n: &N) -> usize {
    Rc::as_ptr(n) as usize
}

/// Index function and class `fixed` values so `retarget_fixed` can follow a compressed node.
/// terser mutates those nodes in place; `fixed()` then sees the optimized tree.
impl SymTable {
    /// Whether scope `s` is a function that is not an arrow: it defines `arguments`. An arrow
    /// made from a method keeps the method's scope (`make_node(AST_Arrow, fn, fn)`).
    pub(crate) fn scope_defines_arguments(&self, s: usize) -> bool {
        self.scope_lambda.get(s).copied().unwrap_or(false)
    }

    /// The definition a symbol node refers to, through copies.
    /// terser `hoist_properties` `def_variable(new_var)`: a new name in the
    /// scope of the object it came from. `fixed` stays unset until the next
    /// `reduce_vars`, so the value is not inlined in this pass.
    pub fn define_hoisted(&mut self, created: Vec<(String, usize, N)>) {
        let mut ids: HashMap<String, usize> = HashMap::new();
        for (name, orig, node) in created {
            let id = *ids.entry(name.clone()).or_insert_with(|| {
                let o = &self.defs[orig];
                let def = SymbolDef {
                    name: name.clone(),
                    global: o.global,
                    undeclared: false,
                    funarg: false,
                    is_const: o.is_const,
                    is_defun: false,
                    lambda_name: false,
                    pinned: o.pinned,
                    fn_scope: o.fn_scope,
                    scope: o.scope,
                    block_scoped: o.block_scoped,
                    lexical: o.lexical,
                    non_lambda: o.non_lambda,
                    init: None,
                    fixed: None,
                    fixed_null: false,
                    var_decl: o.var_decl,
                    exported: false,
                    export_mangle: false,
                    export_listed: false,
                    suppress_fixed: Cell::new(false),
                    assignments: 0,
                    escaped: 0,
                    direct_access: false,
                    recursive_refs: 0,
                    chained: false,
                    references: Vec::new(),
                    clone_refs: Cell::new(0),
                    single_use: SingleUse::No,
                    replaced: Cell::new(0),
                    orig_count: 0,
                    origin: None,
                    eliminated: Cell::new(0),
                    unreplaced: Cell::new(0),
                    write_sites: 0,
                    droppable: false,
                };
                let scope = def.scope;
                self.defs.push(def);
                let id = self.defs.len() - 1;
                self.scope_defs.entry(scope).or_default().push(id);
                id
            });
            if matches!(
                node.data,
                Data::Symbol {
                    kind: SymKind::Ref,
                    ..
                }
            ) {
                self.defs[id].references.push(node.id());
            } else {
                self.defs[id].orig_count += 1;
            }
            self.bind_def(&node, id);
        }
    }

    fn bind_def(&self, n: &N, id: usize) {
        self.bind_def_id(n.id(), id);
    }

    fn bind_def_id(&self, nid: NodeId, id: usize) {
        self.node_def.borrow_mut().insert(nid, id);
    }

    pub(crate) fn def_of_id(&self, nid: NodeId) -> Option<usize> {
        self.node_def.borrow().get(&nid).copied()
    }

    pub(crate) fn bind_scope(&self, n: &N, sc: usize) {
        self.node_scope.borrow_mut().insert(n.id(), sc);
    }

    /// The definition of symbol node `n`: terser `n.thedef`.
    pub fn def_of(&self, n: &N) -> Option<usize> {
        self.node_def.borrow().get(&n.id()).copied()
    }

    /// The scope index of scope node `n`.
    pub fn scope_of(&self, n: &N) -> Option<usize> {
        self.node_scope.borrow().get(&n.id()).copied()
    }

    /// terser's copy (`make_node(X, orig, orig)`, `clone()`): `to` keeps `from`'s definition
    /// and scope.
    pub fn copy_binding(&self, from: &N, to: &N) {
        if let Some(d) = self.def_of(from) {
            self.bind_def(to, d);
            crate::eval::copy_mangled(from.id(), to.id());
        }
        if let Some(s) = self.scope_of(from) {
            self.bind_scope(to, s);
        }
        if self.fresh_ref_nodes.borrow().contains(&from.id()) {
            self.fresh_ref_nodes.borrow_mut().insert(to.id());
        }
        let rs = self.ref_scope.borrow().get(&from.id()).copied();
        if let Some(s) = rs {
            self.ref_scope.borrow_mut().insert(to.id(), s);
        }
    }

    /// terser `self.scope` of a reference: where it was bound.
    pub fn ref_scope_of(&self, n: &N) -> Option<usize> {
        self.ref_scope.borrow().get(&n.id()).copied()
    }

    /// terser `clone(true)`: new nodes that keep their definitions and scopes.
    pub fn clone_deep(&self, n: &N) -> N {
        ast::deep_clone_with(n, &mut |old, new| self.copy_binding(old, new))
    }

    /// terser `clone(true)` without `figure_out_scope`: as `clone_deep`, and the
    /// copied declaration names are not in their definition's `orig`.
    pub fn clone_plain(&self, n: &N) -> N {
        ast::deep_clone_with(n, &mut |old, new| {
            self.copy_binding(old, new);
            if matches!(&old.data, Data::Symbol { kind, .. } if !matches!(kind, SymKind::Ref))
                && self.def_of(old).is_some()
            {
                self.copied_decls.borrow_mut().insert(new.id());
            }
        })
    }

    /// terser `fixed_value()` is `false` for reference `n` (its definition is
    /// one an inlined copy made).
    pub fn unfixed_ref(&self, n: &N) -> bool {
        self.fresh_ref_nodes.borrow().contains(&n.id())
    }

    /// terser `get_lhs` `def.references.length - def.replaced` for declaration name
    /// `name` (`None` when `member(expr.name, def.orig)` fails).
    pub fn referenced(&self, name: &N) -> Option<usize> {
        if self.copied_decls.borrow().contains(&name.id()) {
            return None;
        }
        let d = &self.defs[self.def_of(name)?];
        let unreplaced = d.unreplaced.get() as usize;
        if let Some(&(refs, replaced_then)) = self.fresh_refs.borrow().get(&name.id()) {
            return Some(
                (refs + unreplaced)
                    .saturating_sub(d.replaced.get().saturating_sub(replaced_then) as usize),
            );
        }
        Some((d.ref_count() + unreplaced).saturating_sub(d.replaced.get() as usize))
    }
}

pub fn index_func_fixed(table: &mut SymTable) {
    table.fixed_of_node.clear();
    for (id, def) in table.defs.iter().enumerate() {
        // terser keeps `fixed` as `() => node.value`, so a compressed
        // initializer is what later reads see. Every fixed node is tracked.
        let Some(value) = &def.fixed else { continue };
        table.fixed_of_node.entry(value.id()).or_default().push(id);
    }
}

/// Point `fixed` at `new_node` when it still holds `old`, the node that was just compressed.
/// terser's `fixed` reads the slot, so it sees the optimized node.
pub fn retarget_fixed(table: &mut SymTable, old: &N, new_node: &N) {
    let Some(ids) = table.fixed_of_node.remove(&old.id()) else {
        return;
    };
    for id in &ids {
        if let Some(def) = table.defs.get_mut(*id) {
            // By id: `fixed` may hold an earlier rebuild of `old` (terser's same object).
            if def.fixed.as_ref().is_some_and(|f| f.id() == old.id()) {
                def.fixed = Some(Rc::clone(new_node));
            }
        }
    }
    table
        .fixed_of_node
        .entry(new_node.id())
        .or_default()
        .extend(ids);
}

/// Drop declarations whose references were all replaced.
/// terser `lib/compress/drop-unused.js` drops a def when `unused` is on and
/// every reference was eliminated. This is the single-use constant case.
thread_local! {
    /// `toplevel.vars`: a global whose reads were all inlined can go.
    static DROP_GLOBALS: Cell<bool> = const { Cell::new(false) };
    /// `top_retain`: a retained global stays (drop-unused.js `in_use_ids`).
    static RETAIN: RefCell<Option<crate::TopRetain>> = const { RefCell::new(None) };
    /// The tree being dropped from and, once a candidate asks, the definitions and (for a
    /// read the table does not know) names it still reads.
    static LIVE: RefCell<Option<(N, Option<(HashSet<usize>, HashSet<String>)>)>> = const { RefCell::new(None) };
}

/// A read in the tree of definition `id` (or, unbound, of that name): what is left of a
/// reference that `replaced` counted may be a copy the table does not hold.
fn still_read(table: &SymTable, id: usize, name: &str) -> bool {
    LIVE.with(|l| {
        let mut l = l.borrow_mut();
        let Some((root, found)) = l.as_mut() else {
            return false;
        };
        let (ids, names) = found.get_or_insert_with(|| {
            fn walk(
                n: &N,
                table: &SymTable,
                ids: &mut HashSet<usize>,
                names: &mut HashSet<String>,
            ) {
                if let Data::Symbol {
                    kind: SymKind::Ref,
                    name,
                    ..
                } = &n.data
                {
                    match table.def_of(n) {
                        Some(id) => {
                            ids.insert(id);
                        }
                        None => {
                            names.insert(name.clone());
                        }
                    }
                    return;
                }
                ast::walk_children(n, &mut |c| walk(c, table, ids, names));
            }
            let mut ids = HashSet::default();
            let mut names = HashSet::default();
            walk(root, table, &mut ids, &mut names);
            (ids, names)
        });
        ids.contains(&id) || names.contains(name)
    })
}

pub fn drop_replaced_toplevel(
    root: &N,
    table: &SymTable,
    unused: bool,
    toplevel_vars: bool,
    top_retain: Option<&crate::TopRetain>,
) -> N {
    DROP_GLOBALS.with(|g| g.set(toplevel_vars));
    RETAIN.with(|r| *r.borrow_mut() = top_retain.cloned());
    LIVE.with(|l| *l.borrow_mut() = Some((Rc::clone(root), None)));
    let out = drop_replaced(root, table, unused);
    LIVE.with(|l| *l.borrow_mut() = None);
    DROP_GLOBALS.with(|g| g.set(false));
    RETAIN.with(|r| *r.borrow_mut() = None);
    out
}

pub fn drop_replaced(root: &N, table: &SymTable, unused: bool) -> N {
    if !unused {
        return Rc::clone(root);
    }
    drop_node(root, table)
}

fn drop_node(n: &N, table: &SymTable) -> N {
    match &n.data {
        Data::Toplevel { body } => renode(
            n,
            Data::Toplevel {
                body: drop_list(body, table),
            },
        ),
        Data::Block { body } => renode(
            n,
            Data::Block {
                body: drop_list(body, table),
            },
        ),
        Data::Func {
            kind,
            name,
            args,
            body,
            async_,
            generator,
        } => renode(
            n,
            Data::Func {
                kind: *kind,
                name: name.clone(),
                args: args.clone(),
                body: drop_list(body, table),
                async_: *async_,
                generator: *generator,
            },
        ),
        Data::Defs { kind, defs, await_ } => {
            let defs: Vec<N> = defs
                .iter()
                .filter(|def| !replaced_decl(def, table))
                .map(|def| drop_node(def, table))
                .collect();
            if defs.is_empty() {
                return node(n, Data::Empty);
            }
            renode(
                n,
                Data::Defs {
                    kind: *kind,
                    defs,
                    await_: *await_,
                },
            )
        }
        other => {
            // Rebuild only the containers that hold statements. Expressions keep
            // their replaced references from the compress walk.
            let _ = other;
            map_drop(n, table)
        }
    }
}

fn replaced_decl(def: &N, table: &SymTable) -> bool {
    let Data::VarDef { name, value } = &def.data else {
        return false;
    };
    let Some(id) = table.def_of(name) else {
        return false;
    };
    let d = &table.defs[id];
    if d.ref_count() == 0 || (d.replaced.get() as usize) < d.ref_count() {
        return false;
    }
    if d.assignments > 0
        || d.undeclared
        || d.exported
        || d.export_listed
        || (d.global && !DROP_GLOBALS.with(|g| g.get()))
    {
        return false;
    }
    if d.global && RETAIN.with(|r| r.borrow().as_ref().is_some_and(|t| t.retains(&d.name))) {
        return false;
    }
    if !value.as_ref().map(|v| !side_effect(v)).unwrap_or(true) {
        return false;
    }
    !still_read(table, id, &d.name)
}

fn side_effect(n: &N) -> bool {
    match &n.data {
        Data::Number { .. }
        | Data::String { .. }
        | Data::True
        | Data::False
        | Data::Null
        | Data::This => false,
        Data::Unary {
            op,
            expr,
            prefix: true,
        } if matches!(op.as_str(), "void" | "!" | "~" | "-" | "+") => side_effect(expr),
        Data::Symbol {
            kind: SymKind::Ref, ..
        } => false,
        _ => true,
    }
}

fn drop_list(stmts: &[N], table: &SymTable) -> Vec<N> {
    stmts
        .iter()
        .filter_map(|s| {
            let next = drop_node(s, table);
            // Only erase declarations removed here. An existing empty statement
            // still contributes a line-break opportunity inside a function.
            (!matches!(next.data, Data::Empty) || matches!(s.data, Data::Empty)).then_some(next)
        })
        .collect()
}

fn map_drop(n: &N, table: &SymTable) -> N {
    let go = |c: &N| drop_node(c, table);
    let data = match &n.data {
        Data::If { cond, body, alt } => Data::If {
            cond: go(cond),
            body: go(body),
            alt: alt.as_ref().map(|a| go(a)),
        },
        Data::For {
            init,
            cond,
            step,
            body,
        } => Data::For {
            init: init.as_ref().map(|v| go(v)),
            cond: cond.as_ref().map(|v| go(v)),
            step: step.as_ref().map(|v| go(v)),
            body: go(body),
        },
        Data::While { cond, body } => Data::While {
            cond: go(cond),
            body: go(body),
        },
        Data::Do { body, cond } => Data::Do {
            body: go(body),
            cond: go(cond),
        },
        Data::Switch { expr, body } => Data::Switch {
            expr: go(expr),
            body: body.iter().map(|s| go(s)).collect(),
        },
        Data::Try {
            body,
            catch,
            finally,
        } => Data::Try {
            body: go(body),
            catch: catch.as_ref().map(|v| go(v)),
            finally: finally.as_ref().map(|v| go(v)),
        },
        Data::Simple { body } => Data::Simple { body: go(body) },
        Data::Return { value } => Data::Return {
            value: value.as_ref().map(|v| go(v)),
        },
        Data::Call {
            expr,
            args,
            optional,
            is_new,
        } => Data::Call {
            expr: go(expr),
            args: args.iter().map(go).collect(),
            optional: *optional,
            is_new: *is_new,
        },
        Data::Unary { op, expr, prefix } => Data::Unary {
            op: op.clone(),
            expr: go(expr),
            prefix: *prefix,
        },
        Data::Seq { exprs } => Data::Seq {
            exprs: exprs.iter().map(go).collect(),
        },
        _ => return Rc::clone(n),
    };
    renode(n, data)
}

fn node(orig: &N, data: Data) -> N {
    Node::make(orig, data)
}

/// keep: `drop_replaced` is a port-only filter over the same statements (drop_unused edits
/// `definitions` in place too, du 391).
fn renode(orig: &N, data: Data) -> N {
    orig.rebuild(data)
}
