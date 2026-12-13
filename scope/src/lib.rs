#![forbid(unsafe_code)]

//! Scope analysis and name mangling for the terser 5.46.2 `mangle` set.
//!
//! One `Def` is shared by every binding and reference of a name. The mangled
//! spelling is chosen after character frequency is counted on the unmangled
//! print, which is what makes the output byte-exact.

use ast::fx::{FxMap, FxSet};
use ast::{Data, FuncKind, Key, SymKind, N};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub mod propmangle;

mod early;
pub use early::check_early_errors;

const LEADING: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ$_";
const DIGITS: &[u8] = b"0123456789";

const NONE: u32 = u32::MAX;

struct Def<'a> {
    /// The name in the source.
    orig: &'a str,
    /// The name `expand_names` gave it.
    renamed: Option<String>,
    mangled: Option<String>,
    scope: usize,
    global: bool,
    undeclared: bool,
    export_dont: bool,
    kind: SymKind,
    funarg: bool,
    /// Symbol occurrences bound to this definition (what the character frequency subtracts).
    uses: u32,
    /// The scope that last marked this definition enclosed, to skip repeats.
    last_mark: u32,
}

impl<'a> Def<'a> {
    fn new(name: &'a str, scope: usize, kind: SymKind) -> Self {
        Def {
            orig: name,
            renamed: None,
            mangled: None,
            scope,
            global: false,
            undeclared: false,
            export_dont: false,
            kind,
            funarg: kind == SymKind::Funarg,
            uses: 0,
            last_mark: NONE,
        }
    }

    #[inline]
    fn name(&self) -> &str {
        match &self.renamed {
            Some(n) => n,
            None => self.orig,
        }
    }
}

struct Scope<'a> {
    parent: Option<usize>,
    /// The function expression's own name definition (terser
    /// `AST_Function.next_mangled`: an argument never takes its mangled name).
    lambda_def: Option<usize>,
    fn_scope: usize,
    block: bool,
    func: bool,
    strict: bool,
    pinned: bool,
    has_block_defun: bool,
    vars_order: Vec<usize>,
    vars: FxMap<&'a str, usize>,
    /// terser `enclosed`, as a set. Until `finish_enclosed` it holds the marks made in this
    /// scope only, with repeats.
    enclosed: Vec<usize>,
    cname: i32,
}

/// terser `expand_names` walk: an `AST_Scope` node (its variables) or an
/// `AST_SymbolCatch` (its definition), in tree order.
enum RenameEvent<'a> {
    Scope(usize),
    Catch(&'a N),
}

enum LabelEvent<'a> {
    Enter,
    Label(&'a N),
    Leave,
}

struct Analyzer<'a> {
    scopes: Vec<Scope<'a>>,
    defs: Vec<Def<'a>>,
    node_def: FxMap<usize, u32>,
    cur: usize,
    fn_scope: usize,
    label_stack: Vec<HashMap<&'a str, usize>>,
    label_nodes: Vec<&'a N>,
    label_ref_nodes: Vec<&'a N>,
    label_events: Vec<LabelEvent<'a>>,
    rename_events: Vec<RenameEvent<'a>>,
    label_refs: HashMap<usize, usize>,
    /// References in tree order: the node, its name and kind, the scope it is in.
    refs: Vec<(&'a N, &'a str, SymKind, u32)>,
    error: Option<ScopeError>,
    privates: Vec<&'a str>,
    private_set: FxSet<&'a str>,
    opts: MangleOptions,
    /// terser `mangle_names` `unmangleable_names`: the names of the
    /// `MASK_EXPORT_DONT_MANGLE` definitions, which `next_mangled` never
    /// hands out in any scope.
    unmangleable_names: HashSet<String>,
    /// terser `toplevel.globals`: undeclared names. They also sit in the
    /// toplevel scope's `vars` unless a declaration there has the name.
    globals: FxMap<&'a str, usize>,
    /// The scope each reference was seen in (kept for `ie8` / `safari10` only).
    ref_scope: FxMap<usize, usize>,
    /// Catch parameters in tree order with their catch scope (`ie8` / `safari10`).
    catch_syms: Vec<(&'a N, usize)>,
    /// `for` / `for in` / `for of` scopes (`safari10`).
    for_scopes: Vec<usize>,
    /// `var x = function(){}`: the binding nodes (terser `function_defs`).
    fn_var_nodes: Vec<&'a N>,
    /// terser `mangle_names` `function_defs`, live while names are assigned.
    function_defs: Option<HashSet<usize>>,
    /// terser `mangle_names` `mangled_names`: the name cache's values, which
    /// a toplevel definition never takes.
    cache_values: HashSet<String>,
    updated_cache: Option<HashMap<String, String>>,
    /// `export {x as y} from "m"`: `x` names the other module's export and is
    /// bound as a global (terser pass 2, `AST_NameMapping` with `module_name`).
    forced_globals: FxSet<usize>,
    /// Whether the node being walked now has an `AST_Scope` parent (`tw.parent()
    /// instanceof AST_Scope`), and the same for its children.
    parent_is_scope: bool,
    children_parent_is_scope: bool,
    /// `finish_enclosed` ran: `enclosed` lists are sets and closed over the parents.
    enclosed_done: bool,
    /// `next_mangled`'s view of one scope's `enclosed`: the scope, how often it was asked
    /// in a row, and (once built) the names its definitions print with, packed.
    taken_scope: usize,
    taken_asked: u32,
    taken: Option<FxSet<u128>>,
    /// One symbol node was bound to two definitions (a node placed twice in the tree):
    /// the per-definition `uses` do not say which name each place prints.
    rebound: bool,
}

/// terser `scope.js` `format_mangler_options`. `module` implies `toplevel`.
#[derive(Clone, Debug, Default)]
pub struct MangleOptions {
    pub toplevel: bool,
    /// terser `figure_out_scope` with `module`: the code is strict, so a function
    /// declaration in a block is bound in the block.
    pub module: bool,
    /// Mangle names in scopes that use `eval` or `with`.
    pub eval: bool,
    /// terser `figure_out_scope` pass 3: a catch parameter is bound in the
    /// enclosing function scope; a function expression's name is mangled in
    /// the parent scope.
    pub ie8: bool,
    /// The catch rebinding of `ie8`, and a `for` scope never reuses a name of
    /// its parent scope (pass 4).
    pub safari10: bool,
    pub keep_fnames: KeepName,
    pub keep_classnames: KeepName,
    /// Never used as a mangled name and never mangled (`arguments` is always
    /// reserved).
    pub reserved: HashSet<String>,
    /// `mangle.cache.props` (the `$` already stripped): an undeclared or
    /// toplevel name found here takes the cached name.
    pub cache: Option<HashMap<String, String>>,
    pub nth_identifier: NthIdentifier,
    /// `mangle.properties` is set: property names leave the character
    /// frequency too.
    pub properties: bool,
}

/// terser `keep_name`: `true` or a RegExp tested against the name.
#[derive(Clone, Debug, Default)]
pub enum KeepName {
    #[default]
    Off,
    All,
    Pattern(regress::Regex),
}

impl KeepName {
    pub fn keeps(&self, name: &str) -> bool {
        match self {
            KeepName::Off => false,
            KeepName::All => true,
            KeepName::Pattern(re) => re.find(name).is_some(),
        }
    }

    pub fn is_on(&self) -> bool {
        !matches!(self, KeepName::Off)
    }
}

/// Custom identifier generator trained on each program before assigning names.
/// The implementation owns the weights and resets them at the start of each run.
pub trait WeightedIdentifierMangler: Send + Sync {
    fn reset(&self);
    fn consider(&self, text: &str, delta: i32);
    fn sort(&self);
    fn get(&self, index: i32) -> String;
}

/// Terser's `nth_identifier` option.
#[derive(Clone, Default)]
pub enum NthIdentifier {
    #[default]
    Base54,
    Weighted(std::sync::Arc<dyn WeightedIdentifierMangler>),
    /// `get(n)` returns this string for every `n`.
    Const(String),
    /// `get(n)` returns the `n`th character, `"undefined"` past the end.
    Index(Vec<char>),
    /// Rust counterpart for a function-valued `nth_identifier.get`.
    Callback(std::sync::Arc<dyn Fn(i32) -> String + Send + Sync>),
}

impl std::fmt::Debug for NthIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Base54 => f.write_str("Base54"),
            Self::Weighted(_) => f.write_str("Weighted"),
            Self::Const(value) => f.debug_tuple("Const").field(value).finish(),
            Self::Index(chars) => f.debug_tuple("Index").field(chars).finish(),
            Self::Callback(_) => f.write_str("Callback"),
        }
    }
}

/// A JavaScript RegExp as a Rust regex (`i`, `m`, `s` flags; `g` / `y` do not
/// change `test` on a fresh object).
pub fn js_regex(source: &str, flags: &str) -> Option<regress::Regex> {
    let flags = regress::Flags::new(flags.chars().map(|flag| flag as u32));
    regress::Regex::with_flags(source, flags).ok()
}

#[derive(Clone)]
pub struct ScopeError {
    /// `SyntaxError` for a `JS_Parse_Error` (terser's `js_error`), `Error` for a plain `Error`,
    /// which has no position.
    pub name: &'static str,
    pub message: String,
    pub line: u32,
    pub col: u32,
    pub pos: u32,
    pub filename: Option<String>,
}

/// The name mangler's result.
pub struct Mangled {
    /// Mangled name of each renamed symbol node (`Rc::as_ptr`).
    pub names: codegen::Names,
    /// Mangled name of each private name (`#x`).
    pub privates: HashMap<String, String>,
    /// Symbol references bound to undeclared globals (`Rc::as_ptr`); filled for
    /// `mangle.properties` only.
    pub undeclared: HashSet<usize>,
    /// `nth_identifier` as `compute_char_frequency` left it.
    pub base54: NameGen,
    /// The tree printed with the new names, when [`mangle_and_print`] could take it from
    /// the print the character frequency is counted on (`codegen::Template`).
    pub code: Option<String>,
    /// Updated global name cache after mangling.
    pub cache: HashMap<String, String>,
}

/// Whether the two ways of counting the character frequency are compared (debug builds, or
/// `TERSER_CHECK_FREQ` set).
fn check_freq() -> bool {
    cfg!(debug_assertions) || std::env::var_os("TERSER_CHECK_FREQ").is_some()
}

/// terser `figure_out_scope`, `compute_char_frequency`, `mangle_names` and
/// the naming of `mangle_private_properties`.
pub fn mangle(root: &N, opts: &MangleOptions) -> Result<Mangled, ScopeError> {
    mangle_and_print(root, opts, None)
}

/// [`mangle`] for a caller that prints `root` with `format` next: `Mangled::code` is that
/// print when one print could serve both the character frequency and the output.
pub fn mangle_and_print(
    root: &N,
    opts: &MangleOptions,
    format: Option<&codegen::OutputOptions>,
) -> Result<Mangled, ScopeError> {
    let mut a = Analyzer::new();
    a.opts = opts.clone();
    a.scopes[0].strict = opts.module;
    ast::prof::time("mangle.walk", || a.walk(root));
    if let Some(err) = a.error.clone() {
        return Err(err);
    }
    ast::prof::time("mangle.resolve", || a.resolve_refs());
    a.enclose_redefined_catches();
    if opts.ie8 || opts.safari10 {
        a.rebind_catches();
    }
    if opts.safari10 {
        a.enclose_for_scopes();
    }
    let mut freq = NameGen::new(opts.nth_identifier.clone());
    let mut template = None;
    // terser `compute_char_frequency` returns early for an `nth_identifier`
    // without `reset` / `consider` / `sort`.
    if let NthIdentifier::Weighted(generator) = &opts.nth_identifier {
        generator.reset();
        a.subtract_by_node(root, &mut freq);
        if opts.properties {
            subtract_props(root, &mut freq);
        }
        generator.consider(&codegen::print_without_comments(root), 1);
        generator.sort();
    } else if matches!(opts.nth_identifier, NthIdentifier::Base54) {
        // Frequency is counted on the comment-free print. The mangled result
        // still keeps license comments.
        // One print for the frequency and the output where that is exact (`codegen::Template`).
        // Not with private names (named from the frequency, printed through another table)
        // or labels (`assign` binds their nodes after this print).
        let fused = format.filter(|_| {
            a.privates.is_empty() && a.label_nodes.is_empty() && a.label_ref_nodes.is_empty()
        });
        template = ast::prof::time("mangle.print", || {
            fused.and_then(|format| codegen::print_template(root, format, &a.node_def))
        });
        match &template {
            Some(t) => {
                if check_freq() {
                    let mut slow = NameGen::new(opts.nth_identifier.clone());
                    slow.consider(&codegen::print_without_comments(root), 1);
                    let mut fast = NameGen::new(opts.nth_identifier.clone());
                    fast.consider(t.text(), 1);
                    assert!(slow.count == fast.count, "character frequency: the template print differs from the comment-free print");
                }
                freq.consider(t.text(), 1);
            }
            None => {
                let printed =
                    ast::prof::time("mangle.print", || codegen::print_without_comments(root));
                freq.consider(&printed, 1);
            }
        }
        // terser's print hook subtracts a symbol at each place it is printed; the
        // compressor can put one node at several places (collapse's `multi_replacer`).
        // The walk counted the places per definition; `rebind_catches` moves symbols
        // between definitions afterwards.
        let by_def = !(opts.ie8 || opts.safari10) && !a.rebound;
        if by_def {
            let before = check_freq().then(|| freq.count);
            a.subtract_by_def(&mut freq);
            if let Some(before) = before {
                let mut slow = NameGen::new(opts.nth_identifier.clone());
                slow.count = before;
                a.subtract_by_node(root, &mut slow);
                assert!(
                    slow.count == freq.count,
                    "character frequency: the per-definition count differs from the tree walk"
                );
            }
        } else {
            a.subtract_by_node(root, &mut freq);
        }
        if opts.properties {
            subtract_props(root, &mut freq);
        }
        freq.sort();
    }
    ast::prof::time("mangle.assign", || a.assign(&freq));
    let mut privates = HashMap::new();
    let mut n = -1i32;
    for name in &a.privates {
        n += 1;
        privates.insert(name.to_string(), freq.get(n));
    }
    let undeclared = if opts.properties {
        a.node_def
            .iter()
            .filter(|(_, id)| a.defs[**id as usize].undeclared)
            .map(|(p, _)| *p)
            .collect()
    } else {
        HashSet::new()
    };
    // The printer's table: each symbol node's definition, and the definitions' new names
    // (empty for one that keeps its name).
    let strs: Vec<String> = a
        .defs
        .iter_mut()
        .map(|d| match d.mangled.take() {
            Some(m) if m != d.name() => m,
            _ => String::new(),
        })
        .collect();
    let code = template.map(|t: codegen::Template| ast::prof::time("print", || t.finish(&strs)));
    let names = codegen::Names::from_defs(std::mem::take(&mut a.node_def), strs);
    Ok(Mangled {
        names,
        privates,
        undeclared,
        base54: freq,
        code,
        cache: a.updated_cache.unwrap_or_default(),
    })
}

/// terser `compute_char_frequency` with `mangle.properties`: each printed
/// `a.b` subtracts `b` (`#b` for a private name), each `a["b"]` its strings.
fn subtract_props(n: &N, freq: &mut NameGen) {
    fn skip_string(n: &N, freq: &mut NameGen) {
        match &n.data {
            Data::String { value, .. } => freq.consider(value, -1),
            Data::Cond { cons, alt, .. } => {
                skip_string(cons, freq);
                skip_string(alt, freq);
            }
            Data::Seq { exprs } => {
                if let Some(last) = exprs.last() {
                    skip_string(last, freq);
                }
            }
            _ => {}
        }
    }
    ast::walk_children(n, &mut |c| subtract_props(c, freq));
    match &n.data {
        Data::Dot {
            prop,
            private: true,
            ..
        } => freq.consider(&format!("#{prop}"), -1),
        Data::Dot { prop, .. } => freq.consider(prop, -1),
        Data::Sub { prop, .. } => skip_string(prop, freq),
        _ => {}
    }
}

/// terser `AST_Toplevel.expand_names` after `figure_out_scope` (the
/// `rename` option of the compress tests): every function-level variable and
/// catch parameter that may be mangled gets the next `nth_identifier` name in
/// one sequence over the whole tree, before compress. Block-scoped
/// declarations other than catch parameters keep their names.
pub fn expand_names(root: &N, opts: &MangleOptions) -> Result<N, ScopeError> {
    let mut a = Analyzer::new();
    a.opts = opts.clone();
    a.scopes[0].strict = opts.module;
    a.walk(root);
    if let Some(err) = a.error.clone() {
        return Err(err);
    }
    a.resolve_refs();
    a.enclose_redefined_catches();
    if opts.ie8 || opts.safari10 {
        a.rebind_catches();
    }
    if opts.safari10 {
        a.enclose_for_scopes();
    }
    let freq = NameGen::new(opts.nth_identifier.clone());
    let events = std::mem::take(&mut a.rename_events);
    let mut visit: Vec<usize> = Vec::new();
    let mut globals: Vec<usize> = a.globals.values().copied().collect();
    globals.sort_unstable();
    visit.extend(globals);
    for event in &events {
        match event {
            RenameEvent::Scope(id) => visit.extend(a.scopes[*id].vars_order.iter().copied()),
            RenameEvent::Catch(n) => {
                if let Some(&id) = a.node_def.get(&(Rc::as_ptr(n) as usize)) {
                    visit.push(id as usize);
                }
            }
        }
    }
    // terser `find_colliding_names`.
    let cache = opts.cache.clone();
    let mut avoid: HashSet<String> = opts.reserved.clone();
    avoid.insert("arguments".into());
    for &id in &visit {
        let d = &a.defs[id];
        if let Some(cached) = cache
            .as_ref()
            .filter(|_| d.global)
            .and_then(|c| c.get(d.name()))
        {
            avoid.insert(cached.clone());
        } else if a.unmangleable(id) {
            avoid.insert(d.name().to_string());
        }
    }
    let mut cname = 0i32;
    for id in visit {
        if a.defs[id].global && cache.is_some() {
            continue;
        }
        if a.unmangleable(id) || a.reserved(a.defs[id].name()) {
            continue;
        }
        let name = match a.redefined_catch(id) {
            Some(redef) => a.defs[redef].name().to_string(),
            None => loop {
                let name = freq.get(cname);
                cname += 1;
                if !avoid.contains(&name) && !is_reserved(&name) {
                    break name;
                }
            },
        };
        a.defs[id].renamed = Some(name);
    }
    let mut map: FxMap<usize, &str> = FxMap::default();
    for (ptr, id) in &a.node_def {
        let d = &a.defs[*id as usize];
        if d.name() != d.orig {
            map.insert(*ptr, d.name());
        }
    }
    fn rename(n: &N, map: &FxMap<usize, &str>) -> N {
        if let Data::Symbol { kind, quote, .. } = &n.data {
            if let Some(name) = map.get(&(Rc::as_ptr(n) as usize)) {
                return n.rebuild(Data::Symbol {
                    name: name.to_string(),
                    kind: *kind,
                    quote: *quote,
                });
            }
        }
        ast::map_children(n, &mut |c| rename(c, map))
    }
    if map.is_empty() {
        return Ok(Rc::clone(root));
    }
    Ok(rename(root, &map))
}

impl<'a> Analyzer<'a> {
    fn new() -> Self {
        let top = Scope {
            parent: None,
            lambda_def: None,
            fn_scope: 0,
            block: false,
            func: true,
            strict: false,
            pinned: false,
            has_block_defun: false,
            vars_order: Vec::new(),
            vars: FxMap::default(),
            enclosed: Vec::new(),
            cname: -1,
        };
        Self {
            scopes: vec![top],
            defs: Vec::new(),
            node_def: FxMap::default(),
            cur: 0,
            fn_scope: 0,
            label_stack: vec![HashMap::new()],
            label_nodes: Vec::new(),
            label_ref_nodes: Vec::new(),
            label_events: Vec::new(),
            rename_events: vec![RenameEvent::Scope(0)],
            label_refs: HashMap::new(),
            refs: Vec::new(),
            error: None,
            privates: Vec::new(),
            private_set: FxSet::default(),
            opts: MangleOptions::default(),
            unmangleable_names: HashSet::new(),
            globals: FxMap::default(),
            ref_scope: FxMap::default(),
            catch_syms: Vec::new(),
            for_scopes: Vec::new(),
            fn_var_nodes: Vec::new(),
            parent_is_scope: false,
            children_parent_is_scope: false,
            function_defs: None,
            cache_values: HashSet::new(),
            updated_cache: None,
            forced_globals: FxSet::default(),
            enclosed_done: false,
            taken_scope: usize::MAX,
            taken_asked: 0,
            taken: None,
            rebound: false,
        }
    }

    fn note_private(&mut self, name: &'a str) {
        if self.private_set.insert(name) {
            self.privates.push(name);
        }
    }

    /// Bind the symbol node at `ptr` to `def`: one more place that prints the definition.
    #[inline]
    fn bind(&mut self, ptr: usize, def: usize) {
        if let Some(old) = self.node_def.insert(ptr, def as u32) {
            if old as usize != def {
                self.rebound = true;
            }
        }
        self.defs[def].uses += 1;
    }

    fn define(
        &mut self,
        scope: usize,
        node: &'a N,
        name: &'a str,
        kind: SymKind,
    ) -> Result<(), ScopeError> {
        let ptr = Rc::as_ptr(node) as usize;
        if let Some(id) = self.scopes[scope].vars.get(name).copied() {
            self.bind(ptr, id);
            if scope != self.cur || self.scopes[self.cur].block {
                self.note_enclosed(self.cur, id);
            }
            return Ok(());
        }
        let id = self.defs.len();
        let mut def = Def::new(name, scope, kind);
        def.global = self.scopes[scope].parent.is_none();
        self.defs.push(def);
        self.scopes[scope].vars.insert(name, id);
        self.scopes[scope].vars_order.push(id);
        self.bind(ptr, id);
        if scope != self.cur || self.scopes[self.cur].block {
            self.note_enclosed(self.cur, id);
        }
        Ok(())
    }

    /// `catch (name) { var name }` prints the catch with the function-scoped
    /// variable's mangled name. The two defs stay separate.
    fn redefined_catch(&self, id: usize) -> Option<usize> {
        let def = &self.defs[id];
        if def.kind != SymKind::Catch || !self.scopes[def.scope].block {
            return None;
        }
        let defun = self.scopes[def.scope].fn_scope;
        self.scopes[defun].vars.get(def.name()).copied()
    }

    fn def_global(&mut self, node: &'a N, name: &'a str) {
        let ptr = Rc::as_ptr(node) as usize;
        if let Some(&id) = self.globals.get(name) {
            self.bind(ptr, id);
            self.note_enclosed(self.cur, id);
            return;
        }
        let id = self.defs.len();
        let mut def = Def::new(name, 0, SymKind::Ref);
        def.global = true;
        def.undeclared = true;
        self.defs.push(def);
        self.globals.insert(name, id);
        if !self.scopes[0].vars.contains_key(name) {
            self.scopes[0].vars.insert(name, id);
            self.scopes[0].vars_order.push(id);
        }
        self.bind(ptr, id);
        self.note_enclosed(self.cur, id);
    }

    fn find(&self, scope: usize, name: &str) -> Option<usize> {
        let mut s = Some(scope);
        while let Some(id) = s {
            if let Some(def) = self.scopes[id].vars.get(name) {
                return Some(*def);
            }
            s = self.scopes[id].parent;
        }
        None
    }

    /// terser `mark_enclosed`: `def` joins the `enclosed` of every scope from `from` up to
    /// its own scope.
    fn note_enclosed(&mut self, from: usize, def: usize) {
        if !self.enclosed_done {
            // Recorded where it was seen; `finish_enclosed` carries it to the parents.
            if self.defs[def].last_mark != from as u32 {
                self.defs[def].last_mark = from as u32;
                self.scopes[from].enclosed.push(def);
            }
            return;
        }
        let target = self.defs[def].scope;
        let mut s = Some(from);
        while let Some(id) = s {
            if !self.scopes[id].enclosed.contains(&def) {
                self.scopes[id].enclosed.push(def);
            }
            if id == target {
                break;
            }
            s = self.scopes[id].parent;
        }
    }

    /// Make every `enclosed` the set terser builds: without repeats, and holding what the
    /// scopes below marked for a definition of this scope or one above it.
    fn finish_enclosed(&mut self) {
        let n = self.scopes.len();
        // Children by parent; scope ids are in tree order, so a child comes after its parent.
        let mut first = vec![0u32; n + 1];
        for s in &self.scopes {
            if let Some(p) = s.parent {
                first[p + 1] += 1;
            }
        }
        for i in 0..n {
            first[i + 1] += first[i];
        }
        let mut fill = first.clone();
        let mut kids = vec![0u32; first[n] as usize];
        for (i, s) in self.scopes.iter().enumerate() {
            if let Some(p) = s.parent {
                kids[fill[p] as usize] = i as u32;
                fill[p] += 1;
            }
        }
        let mut stamp = vec![NONE; self.defs.len()];
        for p in (0..n).rev() {
            let mut list = std::mem::take(&mut self.scopes[p].enclosed);
            let mark = p as u32;
            list.retain(|&d| {
                let new = stamp[d] != mark;
                stamp[d] = mark;
                new
            });
            for &c in &kids[first[p] as usize..first[p + 1] as usize] {
                let c = c as usize;
                for &d in &self.scopes[c].enclosed {
                    if self.defs[d].scope != c && stamp[d] != mark {
                        stamp[d] = mark;
                        list.push(d);
                    }
                }
            }
            self.scopes[p].enclosed = list;
        }
        self.enclosed_done = true;
    }

    fn push_scope(&mut self, block: bool, func: bool, strict: bool) -> usize {
        let id = self.scopes.len();
        let parent = self.cur;
        let fn_scope = if func { id } else { self.fn_scope };
        self.scopes.push(Scope {
            parent: Some(parent),
            lambda_def: None,
            fn_scope,
            block,
            func,
            strict: strict || self.scopes[parent].strict,
            pinned: false,
            has_block_defun: false,
            vars_order: Vec::new(),
            vars: FxMap::default(),
            enclosed: Vec::new(),
            cname: -1,
        });
        self.cur = id;
        if func {
            self.rename_events.push(RenameEvent::Scope(id));
            self.fn_scope = id;
        }
        id
    }

    fn pop_scope(&mut self, prev_cur: usize, prev_fn: usize) {
        self.cur = prev_cur;
        self.fn_scope = prev_fn;
    }

    fn pin_eval(&mut self) {
        let mut s = Some(self.cur);
        while let Some(id) = s {
            self.scopes[id].pinned = true;
            s = self.scopes[id].parent;
        }
    }

    fn walk(&mut self, n: &'a N) {
        // terser's `AST_Scope`s: the toplevel, lambdas, classes and static blocks.
        let scope_node = matches!(
            n.data,
            Data::Toplevel { .. }
                | Data::Func { .. }
                | Data::Class { .. }
                | Data::StaticBlock { .. }
        );
        let saved = std::mem::replace(&mut self.children_parent_is_scope, scope_node);
        self.parent_is_scope = saved;
        self.walk_node(n);
        self.children_parent_is_scope = saved;
    }

    fn walk_node(&mut self, n: &'a N) {
        self.scan_private(n);
        match &n.data {
            Data::Func {
                kind,
                name,
                args,
                body,
                ..
            } => self.walk_func(*kind, name.as_ref(), args, body),
            Data::Class {
                name,
                extends,
                props,
                ..
            } => {
                // A declaration name is bound outside the class. An expression
                // name is bound inside, and `extends` is resolved from inside
                // so the class scope will not reuse that binding's name.
                if let Some(name) = name {
                    if let Data::Symbol {
                        name: nm,
                        kind: SymKind::DefClass,
                        ..
                    } = &name.data
                    {
                        let _ = self.define(self.cur, name, nm, SymKind::DefClass);
                    }
                }
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(false, true, true);
                if let Some(name) = name {
                    if let Data::Symbol {
                        kind: SymKind::Class,
                        name: nm,
                        ..
                    } = &name.data
                    {
                        let _ = self.define(self.cur, name, nm, SymKind::Class);
                    }
                }
                if let Some(ext) = extends {
                    self.walk(ext);
                }
                for p in props {
                    self.walk(p);
                }
                self.pop_scope(prev_c, prev_f);
            }
            Data::Toplevel { body } => {
                if body_is_strict(body) {
                    self.scopes[self.cur].strict = true;
                }
                for stmt in body {
                    self.walk(stmt);
                }
            }
            Data::StaticBlock { body } => {
                // A static block is its own function scope: `var` stays inside it.
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(false, true, true);
                for stmt in body {
                    self.walk(stmt);
                }
                self.pop_scope(prev_c, prev_f);
            }
            Data::Block { body } => self.walk_block(body),
            Data::For {
                init,
                cond,
                step,
                body,
            } => {
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                self.for_scopes.push(self.cur);
                if let Some(i) = init {
                    self.walk(i);
                }
                if let Some(c) = cond {
                    self.walk(c);
                }
                if let Some(s) = step {
                    self.walk(s);
                }
                self.walk(body);
                self.pop_scope(prev_c, prev_f);
            }
            Data::ForIn {
                init, object, body, ..
            } => {
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                self.for_scopes.push(self.cur);
                self.walk(init);
                self.walk(object);
                self.walk(body);
                self.pop_scope(prev_c, prev_f);
            }
            Data::ForOf {
                init, object, body, ..
            } => {
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                self.for_scopes.push(self.cur);
                self.walk(init);
                self.walk(object);
                self.walk(body);
                self.pop_scope(prev_c, prev_f);
            }
            Data::Switch { expr, body } => {
                self.walk(expr);
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                for b in body {
                    self.walk(b);
                }
                self.pop_scope(prev_c, prev_f);
            }
            Data::Catch { arg, body } => {
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                if let Some(arg) = arg {
                    self.bind_pattern(arg, self.cur);
                }
                // The catch parameter and the catch block share one scope.
                // A nested block would restart the name counter and reuse the
                // parameter's mangled name.
                match &body.data {
                    Data::Block { body } => {
                        for stmt in body {
                            self.walk(stmt);
                        }
                    }
                    _ => self.walk(body),
                }
                self.pop_scope(prev_c, prev_f);
            }
            Data::Labeled { label, body } => {
                if let Data::Symbol { name, .. } = &label.data {
                    self.label_stack.push(HashMap::new());
                    let top = self.label_stack.len() - 1;
                    self.label_stack[top].insert(name.as_str(), Rc::as_ptr(label) as usize);
                    self.label_nodes.push(label);
                    self.label_events.push(LabelEvent::Enter);
                    self.label_events.push(LabelEvent::Label(label));
                    self.walk(body);
                    self.label_events.push(LabelEvent::Leave);
                    self.label_stack.pop();
                } else {
                    self.walk(body);
                }
            }
            Data::With { expr, body } => {
                self.walk(expr);
                self.pin_eval();
                self.walk(body);
            }
            Data::Defs { defs, .. } => {
                for d in defs {
                    self.walk_vardef(d);
                }
            }
            Data::Symbol { kind, name, .. } => self.see_symbol(n, *kind, name),
            Data::Call {
                expr, args, is_new, ..
            } => {
                let eval_call = !*is_new
                    && matches!(&expr.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval");
                self.walk(expr);
                for a in args {
                    self.walk(a);
                }
                if eval_call {
                    self.pin_eval();
                }
            }
            Data::Break { label } | Data::Continue { label } => {
                if let Some(label) = label {
                    self.refs_label(label);
                }
            }
            // terser `mark_export`: a declaration directly under `export`
            // keeps its name, except a default-exported function or class.
            Data::Export {
                names: Some(names),
                module_name: Some(_),
                ..
            } => {
                for m in names {
                    if let Data::NameMap { name, .. } = &m.data {
                        self.forced_globals.insert(Rc::as_ptr(name) as usize);
                    }
                }
                self.walk_children(&n.data);
            }
            Data::Export {
                is_default,
                definition: Some(def),
                ..
            } => {
                self.walk_children(&n.data);
                let default_decl = *is_default
                    && matches!(
                        def.data,
                        Data::Func {
                            kind: FuncKind::Decl,
                            ..
                        } | Data::Class { stmt: true, .. }
                    );
                if !default_decl {
                    let mut syms = Vec::new();
                    export_decl_symbols(def, &mut syms);
                    for sym in syms {
                        if let Some(&id) = self.node_def.get(&(Rc::as_ptr(sym) as usize)) {
                            self.defs[id as usize].export_dont = true;
                        }
                    }
                }
            }
            other => self.walk_children(other),
        }
    }

    #[inline]
    fn scan_private(&mut self, n: &'a N) {
        match &n.data {
            Data::Dot {
                prop,
                private: true,
                ..
            } => self.note_private(prop),
            Data::Field {
                key: Key::Private(name),
                ..
            }
            | Data::Prop {
                key: Key::Private(name),
                ..
            } => self.note_private(name),
            Data::Symbol {
                kind: SymKind::Private,
                name,
                ..
            } => self.note_private(name),
            _ => {}
        }
    }

    /// The children of a node `walk_node` has no case for, in tree order.
    fn walk_children(&mut self, data: &'a Data) {
        match data {
            Data::Toplevel { body }
            | Data::Block { body }
            | Data::StaticBlock { body }
            | Data::Default { body } => {
                for x in body {
                    self.walk(x);
                }
            }
            Data::Simple { body }
            | Data::Throw { value: body }
            | Data::Spread { expr: body }
            | Data::Await { expr: body }
            | Data::Chain { expr: body } => self.walk(body),
            Data::Return { value } | Data::Yield { expr: value, .. } => {
                if let Some(x) = value {
                    self.walk(x);
                }
            }
            Data::If { cond, body, alt } => {
                self.walk(cond);
                self.walk(body);
                if let Some(a) = alt {
                    self.walk(a);
                }
            }
            Data::While { cond, body } | Data::Do { body, cond } => {
                self.walk(cond);
                self.walk(body);
            }
            Data::Try {
                body,
                catch,
                finally,
            } => {
                self.walk(body);
                if let Some(c) = catch {
                    self.walk(c);
                }
                if let Some(f) = finally {
                    self.walk(f);
                }
            }
            Data::Finally { body } => self.walk(body),
            Data::Case { expr, body } => {
                self.walk(expr);
                for x in body {
                    self.walk(x);
                }
            }
            Data::VarDef { name, value } => {
                self.walk(name);
                if let Some(x) = value {
                    self.walk(x);
                }
            }
            Data::Array { elements }
            | Data::Seq { exprs: elements }
            | Data::Destructuring {
                names: elements, ..
            } => {
                for x in elements {
                    self.walk(x);
                }
            }
            Data::Object { props } => {
                for x in props {
                    self.walk(x);
                }
            }
            Data::Prop { key, value, .. } => {
                if let Key::Computed(e) = key {
                    self.walk(e);
                }
                self.walk(value);
            }
            Data::Field { key, value, .. } => {
                if let Key::Computed(e) = key {
                    self.walk(e);
                }
                if let Some(x) = value {
                    self.walk(x);
                }
            }
            Data::Binary { left, right, .. }
            | Data::Assign { left, right, .. }
            | Data::DefaultAssign { left, right }
            | Data::PrivateIn {
                key: left,
                value: right,
            } => {
                self.walk(left);
                self.walk(right);
            }
            Data::Unary { expr, .. } | Data::Dot { expr, .. } => self.walk(expr),
            Data::Sub { expr, prop, .. } => {
                self.walk(expr);
                self.walk(prop);
            }
            Data::Cond { cond, cons, alt } => {
                self.walk(cond);
                self.walk(cons);
                self.walk(alt);
            }
            Data::Template { segments } => {
                for s in segments {
                    if let ast::Seg::Expr(e) = s {
                        self.walk(e);
                    }
                }
            }
            Data::TaggedTemplate { tag, template } => {
                self.walk(tag);
                self.walk(template);
            }
            Data::NameMap { foreign, name } => {
                self.walk(foreign);
                self.walk(name);
            }
            Data::Import {
                imported_name,
                imported_names,
                module_name,
                attributes,
                ..
            } => {
                if let Some(n) = imported_name {
                    self.walk(n);
                }
                if let Some(ns) = imported_names {
                    for x in ns {
                        self.walk(x);
                    }
                }
                self.walk(module_name);
                if let Some(a) = attributes {
                    self.walk(a);
                }
            }
            Data::Export {
                names,
                value,
                definition,
                module_name,
                attributes,
                ..
            } => {
                if let Some(ns) = names {
                    for x in ns {
                        self.walk(x);
                    }
                }
                if let Some(x) = value {
                    self.walk(x);
                }
                if let Some(x) = definition {
                    self.walk(x);
                }
                if let Some(x) = module_name {
                    self.walk(x);
                }
                if let Some(x) = attributes {
                    self.walk(x);
                }
            }
            _ => {}
        }
    }

    fn walk_func(&mut self, kind: FuncKind, name: Option<&'a N>, args: &'a [N], body: &'a [N]) {
        let strict_body =
            body_is_strict(body) || self.scopes[self.cur].strict || kind == FuncKind::Accessor;
        // terser `mangle_names`: `node instanceof AST_Defun && !(tw.parent() instanceof
        // AST_Scope)` (a block, an `if`, a label, a `case`, an `export`) puts the defun
        // scope in `scopes_with_block_defuns`.
        if kind == FuncKind::Decl && !self.parent_is_scope {
            let fs = self.fn_scope;
            self.scopes[fs].has_block_defun = true;
        }
        if kind == FuncKind::Decl {
            if let Some(name) = name {
                if let Data::Symbol {
                    name: nm, kind: sk, ..
                } = &name.data
                {
                    let target = if self.scopes[self.cur].strict {
                        self.cur
                    } else {
                        self.fn_scope
                    };
                    let _ = self.define(target, name, nm, *sk);
                }
            }
        }
        let prev_c = self.cur;
        let prev_f = self.fn_scope;
        self.push_scope(false, true, strict_body);
        let fs = self.cur;
        if kind != FuncKind::Arrow {
            self.define_arguments(fs);
        }
        if kind != FuncKind::Decl {
            if let Some(name) = name {
                if let Data::Symbol {
                    name: nm, kind: sk, ..
                } = &name.data
                {
                    let _ = self.define(fs, name, nm, *sk);
                    if kind == FuncKind::Expr {
                        self.scopes[fs].lambda_def = self
                            .node_def
                            .get(&(Rc::as_ptr(name) as usize))
                            .map(|d| *d as usize);
                    }
                }
            }
        }
        for arg in args {
            self.bind_pattern(arg, fs);
        }
        for stmt in body {
            self.walk(stmt);
        }
        self.pop_scope(prev_c, prev_f);
    }

    fn define_arguments(&mut self, scope: usize) {
        if self.scopes[scope].vars.contains_key("arguments") {
            return;
        }
        let id = self.defs.len();
        self.defs
            .push(Def::new("arguments", scope, SymKind::Funarg));
        self.scopes[scope].vars.insert("arguments", id);
        self.scopes[scope].vars_order.push(id);
    }

    fn walk_block(&mut self, body: &'a [N]) {
        let prev_c = self.cur;
        let prev_f = self.fn_scope;
        self.push_scope(true, false, false);
        for s in body {
            self.walk(s);
        }
        self.pop_scope(prev_c, prev_f);
    }

    fn walk_vardef(&mut self, n: &'a N) {
        if let Data::VarDef { name, value } = &n.data {
            let scope = match binding_scope_kind(name) {
                Some(SymKind::Var) => self.fn_scope,
                Some(_) => self.cur,
                None => self.cur,
            };
            self.bind_pattern(name, scope);
            if let (Data::Symbol { .. }, Some(v)) = (&name.data, value) {
                if matches!(v.data, Data::Func { name: None, .. }) {
                    self.fn_var_nodes.push(name);
                }
            }
            if let Some(v) = value {
                self.walk(v);
            }
        } else {
            self.walk(n);
        }
    }

    fn bind_pattern(&mut self, n: &'a N, scope: usize) {
        match &n.data {
            Data::Symbol { kind, name, .. } if is_binding(*kind) => {
                let where_ = if *kind == SymKind::Var {
                    self.fn_scope
                } else {
                    scope
                };
                let _ = self.define(where_, n, name, *kind);
                if *kind == SymKind::Var {
                    self.rebind_var(n, name, where_);
                }
                if *kind == SymKind::Catch {
                    self.catch_syms.push((n, where_));
                    self.rename_events.push(RenameEvent::Catch(n));
                }
            }
            Data::DefaultAssign { left, right } | Data::Assign { left, right, .. } => {
                self.bind_pattern(left, scope);
                self.walk(right);
            }
            Data::Destructuring { names, .. } => {
                for name in names {
                    self.bind_pattern(name, scope);
                }
            }
            Data::Spread { expr } => self.bind_pattern(expr, scope),
            Data::Prop { key, value, .. } => {
                if let Key::Computed(e) = key {
                    self.walk(e);
                }
                self.bind_pattern(value, scope);
            }
            Data::Hole => {}
            _ => self.walk(n),
        }
    }

    fn see_symbol(&mut self, n: &'a N, kind: SymKind, name: &'a str) {
        match kind {
            SymKind::Ref | SymKind::Export => self.refs.push((n, name, kind, self.cur as u32)),
            SymKind::Label => self.label_nodes.push(n),
            SymKind::LabelRef => self.refs_label(n),
            SymKind::Var
            | SymKind::Let
            | SymKind::Const
            | SymKind::Using
            | SymKind::Funarg
            | SymKind::Catch
            | SymKind::Import => {
                let scope = if kind == SymKind::Var || kind == SymKind::Funarg {
                    self.fn_scope
                } else {
                    self.cur
                };
                if !self.node_def.contains_key(&(Rc::as_ptr(n) as usize)) {
                    let _ = self.define(scope, n, name, kind);
                    if kind == SymKind::Var {
                        self.rebind_var(n, name, scope);
                    }
                } else {
                    // The node is at a second place in the tree.
                    self.rebound = true;
                }
            }
            _ => {}
        }
    }

    /// terser `figure_out_scope`, `defun !== scope`: a `var` in a block takes the definition the
    /// block's scope chain finds, which a `let`, `const` or `using` of the same name in between is
    /// (a redeclaration the spec rejects and terser does not).
    fn rebind_var(&mut self, n: &'a N, name: &str, def_scope: usize) {
        if def_scope == self.cur {
            return;
        }
        let ptr = Rc::as_ptr(n) as usize;
        if let Some(found) = self.find(self.cur, name) {
            if self
                .node_def
                .get(&ptr)
                .is_some_and(|&d| d as usize != found)
                && matches!(
                    self.defs[found].kind,
                    SymKind::Let | SymKind::Const | SymKind::Using
                )
            {
                self.bind(ptr, found);
            }
        }
    }

    fn refs_label(&mut self, n: &'a N) {
        if let Data::Symbol { name, .. } = &n.data {
            for frame in self.label_stack.iter().rev() {
                if let Some(label_ptr) = frame.get(name.as_str()) {
                    self.label_refs.insert(Rc::as_ptr(n) as usize, *label_ptr);
                    self.label_ref_nodes.push(n);
                    return;
                }
            }
        }
    }

    fn enclose_redefined_catches(&mut self) {
        let catches: Vec<usize> = self
            .defs
            .iter()
            .enumerate()
            .filter(|(_, def)| def.kind == SymKind::Catch)
            .map(|(id, _)| id)
            .collect();
        for id in catches {
            if let Some(redef) = self.redefined_catch(id) {
                self.note_enclosed(self.defs[id].scope, redef);
            }
        }
    }

    /// terser `figure_out_scope` pass 2: bind every reference, an unbound one to a global.
    ///
    /// The definition a reference finds is the innermost one of its name on the scope
    /// chain. One pass over the scopes in tree order keeps the innermost definition of every
    /// name in `bound`, so a reference costs one lookup whatever its depth.
    fn resolve_refs(&mut self) {
        let refs = std::mem::take(&mut self.refs);
        let nscopes = self.scopes.len();
        // References grouped by scope.
        let mut first = vec![0u32; nscopes + 1];
        for (_, _, _, scope) in &refs {
            first[*scope as usize + 1] += 1;
        }
        for i in 0..nscopes {
            first[i + 1] += first[i];
        }
        let mut fill = first.clone();
        let mut by_scope = vec![0u32; refs.len()];
        for (i, (_, _, _, scope)) in refs.iter().enumerate() {
            let at = &mut fill[*scope as usize];
            by_scope[*at as usize] = i as u32;
            *at += 1;
        }
        let mut found = vec![NONE; refs.len()];
        {
            let mut bound: FxMap<&'a str, u32> = FxMap::default();
            // Open scopes, each with the length of `undo` when it opened.
            let mut open: Vec<(usize, usize)> = Vec::new();
            let mut undo: Vec<(&'a str, u32)> = Vec::new();
            for s in 0..nscopes {
                let parent = self.scopes[s].parent;
                while let Some(&(top, base)) = open.last() {
                    if Some(top) == parent {
                        break;
                    }
                    for (name, prev) in undo.drain(base..).rev() {
                        if prev == NONE {
                            bound.remove(name);
                        } else {
                            bound.insert(name, prev);
                        }
                    }
                    open.pop();
                }
                open.push((s, undo.len()));
                for &id in &self.scopes[s].vars_order {
                    let name = self.defs[id].orig;
                    let prev = bound.insert(name, id as u32).unwrap_or(NONE);
                    undo.push((name, prev));
                }
                if bound.is_empty() {
                    continue;
                }
                for &i in &by_scope[first[s] as usize..first[s + 1] as usize] {
                    if let Some(&id) = bound.get(refs[i as usize].1) {
                        found[i as usize] = id;
                    }
                }
            }
        }
        let keep_ref_scope = self.opts.ie8 || self.opts.safari10;
        for (i, (n, name, kind, scope)) in refs.iter().enumerate() {
            let scope = *scope as usize;
            {
                let ptr = Rc::as_ptr(*n) as usize;
                if keep_ref_scope {
                    self.ref_scope.insert(ptr, scope);
                }
                let found = if !self.forced_globals.is_empty() && self.forced_globals.contains(&ptr)
                {
                    None
                } else if found[i] != NONE {
                    Some(found[i] as usize)
                } else {
                    // An undeclared global an earlier reference put in the toplevel's `vars`.
                    self.scopes[0].vars.get(name).copied()
                };
                if let Some(id) = found {
                    self.bind(ptr, id);
                    self.note_enclosed(scope, id);
                } else {
                    let saved = self.cur;
                    self.cur = scope;
                    self.def_global(n, name);
                    self.cur = saved;
                    if *kind == SymKind::Export {
                        if let Some(&id) = self.node_def.get(&ptr) {
                            self.defs[id as usize].export_dont = true;
                        }
                    }
                }
            }
        }
        self.finish_enclosed();
    }

    /// The character frequency without the mangleable symbols, from the walk's count of
    /// each definition's places.
    fn subtract_by_def(&self, freq: &mut NameGen) {
        for (id, d) in self.defs.iter().enumerate() {
            if d.uses > 0 && self.freq_subtract(id) {
                freq.consider(d.name(), -(d.uses as i32));
            }
        }
        for n in self.label_nodes.iter().chain(&self.label_ref_nodes) {
            if let Data::Symbol { name, .. } = &n.data {
                freq.consider(name, -1);
            }
        }
    }

    /// The same from the tree: each symbol node's name, once per place the node is at.
    fn subtract_by_node(&self, root: &N, freq: &mut NameGen) {
        let mut mangleable: FxMap<usize, &str> = FxMap::default();
        for (ptr, id) in &self.node_def {
            if self.freq_subtract(*id as usize) {
                mangleable.insert(*ptr, self.defs[*id as usize].name());
            }
        }
        for n in self.label_nodes.iter().chain(&self.label_ref_nodes) {
            if let Data::Symbol { name, .. } = &n.data {
                mangleable.insert(Rc::as_ptr(*n) as usize, name);
            }
        }
        if let NthIdentifier::Weighted(generator) = &freq.nth {
            ast::walk(root, &mut |node| {
                if let Some(name) = mangleable.get(&(Rc::as_ptr(node) as usize)) {
                    generator.consider(name, -1);
                }
                false
            });
            return;
        }
        fn uses(n: &N, out: &mut FxMap<usize, i32>) {
            if matches!(n.data, Data::Symbol { .. }) {
                *out.entry(Rc::as_ptr(n) as usize).or_insert(0) += 1;
            }
            ast::walk_children(n, &mut |c| uses(c, out));
        }
        let mut counts = FxMap::default();
        uses(root, &mut counts);
        for (ptr, name) in &mangleable {
            freq.consider(name, -counts.get(ptr).copied().unwrap_or(1).max(1));
        }
    }

    /// Names removed from the frequency count. Reserved names such as
    /// `arguments` are still subtracted, because terser's print hook uses
    /// `unmangleable` and that check does not look at `reserved`.
    fn freq_subtract(&self, id: usize) -> bool {
        !self.unmangleable(id)
    }

    /// terser `format_mangler_options` `reserved` (always with `arguments`).
    fn reserved(&self, name: &str) -> bool {
        name == "arguments" || self.opts.reserved.contains(name)
    }

    /// terser `SymbolDef.unmangleable`.
    fn unmangleable(&self, id: usize) -> bool {
        let d = &self.defs[id];
        if let Some(fdefs) = &self.function_defs {
            if fdefs.contains(&id) && self.opts.keep_fnames.keeps(d.name()) {
                return true;
            }
        }
        if (d.global && !self.opts.toplevel) || d.undeclared || d.export_dont {
            return true;
        }
        if !self.opts.eval && self.scopes[d.scope].pinned {
            return true;
        }
        match d.kind {
            SymKind::Lambda | SymKind::Defun => self.opts.keep_fnames.keeps(d.name()),
            SymKind::Method => true,
            SymKind::Class | SymKind::DefClass => self.opts.keep_classnames.keeps(d.name()),
            _ => false,
        }
    }

    /// terser `figure_out_scope` pass 3 (`ie8` / `safari10`): a catch
    /// parameter and its references are bound to the enclosing function
    /// scope's variable of that name, a global, or a new variable there. The
    /// catch scope keeps its own definition, which is still mangled.
    fn rebind_catches(&mut self) {
        let catches = std::mem::take(&mut self.catch_syms);
        for (node, cscope) in catches {
            let ptr = Rc::as_ptr(node) as usize;
            let Some(&old) = self.node_def.get(&ptr) else {
                continue;
            };
            let name = self.defs[old as usize].orig;
            let defun = self.scopes[cscope].fn_scope;
            let def = match self
                .find(defun, name)
                .or_else(|| self.globals.get(name).copied())
            {
                Some(def) => def,
                None => {
                    let id = self.defs.len();
                    let mut def = Def::new(name, defun, SymKind::Catch);
                    def.global = self.scopes[defun].parent.is_none();
                    self.defs.push(def);
                    self.scopes[defun].vars.insert(name, id);
                    self.scopes[defun].vars_order.push(id);
                    id
                }
            };
            let mut refs: Vec<usize> = self
                .node_def
                .iter()
                .filter(|(p, d)| **d == old && **p != ptr)
                .map(|(p, _)| *p)
                .collect();
            refs.sort_unstable();
            for r in refs {
                self.node_def.insert(r, def as u32);
                let from = self.ref_scope.get(&r).copied().unwrap_or(cscope);
                self.note_enclosed(from, def);
            }
            self.node_def.insert(ptr, def as u32);
            self.note_enclosed(cscope, def);
        }
    }

    /// terser `figure_out_scope` pass 4 (`safari10`): a loop scope encloses
    /// every variable of its parent scope.
    fn enclose_for_scopes(&mut self) {
        for scope in self.for_scopes.clone() {
            let Some(parent) = self.scopes[scope].parent else {
                continue;
            };
            let vars: Vec<usize> = self.scopes[parent]
                .vars_order
                .iter()
                .copied()
                .filter(|id| !self.defs[*id].undeclared)
                .collect();
            for id in vars {
                if !self.scopes[scope].enclosed.contains(&id) {
                    self.scopes[scope].enclosed.push(id);
                }
            }
        }
    }

    fn assign(&mut self, freq: &NameGen) {
        // Sibling labels reuse names. The counter is saved around each
        // labeled statement and restored after its body.
        let mut lname = -1i32;
        let mut saved: Vec<i32> = Vec::new();
        let events = std::mem::take(&mut self.label_events);
        let mut label_names: HashMap<usize, String> = HashMap::new();
        for event in &events {
            match event {
                LabelEvent::Enter => saved.push(lname),
                LabelEvent::Leave => lname = saved.pop().unwrap_or(-1),
                LabelEvent::Label(n) => {
                    let original = match &n.data {
                        Data::Symbol { name, .. } => name.as_str(),
                        _ => "",
                    };
                    let mut name;
                    loop {
                        lname += 1;
                        name = freq.get(lname);
                        if !is_reserved(&name) {
                            break;
                        }
                    }
                    label_names.insert(Rc::as_ptr(*n) as usize, name.clone());
                    let id = self.defs.len();
                    let mut def = Def::new(original, 0, SymKind::Label);
                    def.mangled = Some(name);
                    self.defs.push(def);
                    self.node_def.insert(Rc::as_ptr(*n) as usize, id as u32);
                }
            }
        }
        let refs = std::mem::take(&mut self.label_refs);
        if !refs.is_empty() {
            let originals: FxMap<usize, &'a str> = self
                .label_nodes
                .iter()
                .rev()
                .filter_map(|n| match &n.data {
                    Data::Symbol { name, .. } => Some((Rc::as_ptr(*n) as usize, name.as_str())),
                    _ => None,
                })
                .collect();
            for (rptr, lptr) in refs {
                if let Some(name) = label_names.get(&lptr) {
                    // A label that is no symbol has no original name; any name that is not
                    // the mangled one will do.
                    let original = originals.get(&lptr).copied();
                    let id = self.defs.len();
                    let mut def = Def::new(original.unwrap_or(""), 0, SymKind::LabelRef);
                    if original.is_none() {
                        def.renamed = Some(name.clone());
                    }
                    def.mangled = Some(name.clone());
                    self.defs.push(def);
                    self.node_def.insert(rptr, id as u32);
                }
            }
        }

        // terser `mangle_names`: with a name cache the globals come first,
        // then every scope's variables in tree order.
        let mut cache = self.opts.cache.clone();
        if let Some(cache) = &cache {
            self.cache_values = cache.values().cloned().collect();
        }
        let mut order = Vec::new();
        if cache.is_some() {
            let mut globals: Vec<usize> = self.globals.values().copied().collect();
            globals.sort_unstable();
            order.extend(globals);
        }
        // Scope ids are in tree order: a scope's variables, then its children's.
        for s in &self.scopes {
            order.extend(
                s.vars_order
                    .iter()
                    .copied()
                    .filter(|id| !self.defs[*id].undeclared),
            );
        }
        if self.opts.keep_fnames.is_on() {
            let mut fdefs = HashSet::new();
            for n in &self.fn_var_nodes {
                if let Some(&id) = self.node_def.get(&(Rc::as_ptr(*n) as usize)) {
                    if self.opts.keep_fnames.keeps(self.defs[id as usize].name()) {
                        fdefs.insert(id as usize);
                    }
                }
            }
            self.function_defs = Some(fdefs);
        }
        // terser `collect`: every exported definition's name is set aside
        // before any definition is mangled.
        let mut to_mangle = Vec::new();
        for id in order {
            if self.defs[id].export_dont {
                self.unmangleable_names
                    .insert(self.defs[id].name().to_string());
            } else if !self.reserved(self.defs[id].name()) {
                to_mangle.push(id);
            }
        }
        if self.opts.keep_fnames.is_on() || self.opts.keep_classnames.is_on() {
            for &id in &to_mangle {
                if self.defs[id].name().encode_utf16().count() < 6 && self.unmangleable(id) {
                    self.unmangleable_names
                        .insert(self.defs[id].name().to_string());
                }
            }
        }
        for id in to_mangle {
            // terser `SymbolDef.mangle`.
            let global = self.defs[id].global;
            if let Some(cached) = cache
                .as_ref()
                .filter(|_| global)
                .and_then(|c| c.get(self.defs[id].name()))
            {
                self.defs[id].mangled = Some(cached.clone());
                self.taken_scope = usize::MAX;
                continue;
            }
            if self.defs[id].mangled.is_some() || self.unmangleable(id) {
                continue;
            }
            let name = if let Some(redef) = self.redefined_catch(id) {
                // A name that no scope counter handed out.
                self.taken_scope = usize::MAX;
                self.defs[redef]
                    .mangled
                    .clone()
                    .unwrap_or_else(|| self.defs[redef].name().to_string())
            } else {
                let mut scope = self.defs[id].scope;
                if self.opts.ie8 && self.defs[id].kind == SymKind::Lambda {
                    scope = self.scopes[scope].parent.unwrap_or(scope);
                }
                self.scope_next_mangled(scope, id, freq)
            };
            if global {
                if let Some(cache) = cache.as_mut() {
                    cache.insert(self.defs[id].name().to_string(), name.clone());
                }
            }
            self.defs[id].mangled = Some(name);
        }
        self.function_defs = None;
        self.updated_cache = cache;
    }

    /// terser's `next_mangled` methods: `AST_Toplevel` skips the name cache's
    /// values, `AST_Function` keeps an argument off the function's own name.
    fn scope_next_mangled(&mut self, scope: usize, def: usize, freq: &NameGen) -> String {
        if scope == 0 {
            loop {
                let name = self.next_mangled(scope, freq);
                if !self.cache_values.contains(&name) {
                    return name;
                }
            }
        }
        let tricky = match self.scopes[scope].lambda_def {
            Some(lambda) if self.defs[def].kind == SymKind::Funarg => Some(
                self.defs[lambda]
                    .mangled
                    .clone()
                    .unwrap_or_else(|| self.defs[lambda].name().to_string()),
            ),
            _ => None,
        };
        loop {
            let name = self.next_mangled(scope, freq);
            if tricky.as_deref() != Some(name.as_str()) {
                return name;
            }
        }
    }

    /// terser `next_mangled`'s test: a definition in `scope.enclosed` prints as `m` (its
    /// mangled name, or its own name when it is not mangled).
    ///
    /// The definitions of one scope are mangled in a row, each asking this of the same
    /// `enclosed`. After two scans the names are put in a set. The set stays right while only
    /// this scope's counter hands out names: a name it gave is never asked about again, and
    /// any other way a definition gets its name resets `taken_scope`.
    fn name_taken(&mut self, scope: usize, m: &str) -> bool {
        if self.taken_scope != scope {
            self.taken_scope = scope;
            self.taken_asked = 0;
            self.taken = None;
        }
        let packed = pack_name(m);
        if let (Some(set), Some(key)) = (&self.taken, packed) {
            let hit = set.contains(&key);
            debug_assert_eq!(
                hit,
                self.name_taken_scan(scope, m),
                "next_mangled: the name set of scope {scope} is stale for {m}"
            );
            return hit;
        }
        self.taken_asked += 1;
        if self.taken.is_none() && self.taken_asked > 2 && packed.is_some() {
            let mut set = FxSet::default();
            for id in &self.scopes[scope].enclosed {
                let d = &self.defs[*id];
                let name = match &d.mangled {
                    Some(mangled) => mangled.as_str(),
                    None if self.unmangleable(*id) => d.name(),
                    None => continue,
                };
                // A longer name is never a candidate that is looked up in the set.
                if let Some(key) = pack_name(name) {
                    set.insert(key);
                }
            }
            let hit = packed.is_some_and(|key| set.contains(&key));
            self.taken = Some(set);
            return hit;
        }
        self.name_taken_scan(scope, m)
    }

    fn name_taken_scan(&self, scope: usize, m: &str) -> bool {
        self.scopes[scope].enclosed.iter().any(|id| {
            let d = &self.defs[*id];
            if let Some(mangled) = &d.mangled {
                mangled == m
            } else if self.unmangleable(*id) {
                d.name() == m
            } else {
                false
            }
        })
    }

    fn next_mangled(&mut self, mut scope: usize, freq: &NameGen) -> String {
        if self.scopes[scope].block {
            let fs = self.scopes[scope].fn_scope;
            if self.scopes[fs].has_block_defun {
                scope = fs;
            }
        }
        loop {
            self.scopes[scope].cname += 1;
            let m = freq.get(self.scopes[scope].cname);
            if is_reserved(&m) || self.reserved(&m) || self.unmangleable_names.contains(&m) {
                continue;
            }
            if !self.name_taken(scope, &m) {
                return m;
            }
        }
    }
}

/// A name of at most 15 bytes as one integer (the length, then the bytes).
fn pack_name(name: &str) -> Option<u128> {
    let b = name.as_bytes();
    if b.len() > 15 {
        return None;
    }
    let mut v = b.len() as u128;
    for &c in b {
        v = (v << 8) | c as u128;
    }
    Some(v)
}

fn binding_scope_kind(n: &N) -> Option<SymKind> {
    match &n.data {
        Data::Symbol { kind, .. } => Some(*kind),
        Data::DefaultAssign { left, .. } | Data::Assign { left, .. } => binding_scope_kind(left),
        Data::Destructuring { names, .. } => names.first().and_then(binding_scope_kind),
        Data::Prop { value, .. } => binding_scope_kind(value),
        Data::Spread { expr } => binding_scope_kind(expr),
        _ => None,
    }
}

fn is_binding(kind: SymKind) -> bool {
    matches!(
        kind,
        SymKind::Var
            | SymKind::Let
            | SymKind::Const
            | SymKind::Using
            | SymKind::Funarg
            | SymKind::Catch
            | SymKind::Import
            | SymKind::Defun
            | SymKind::Lambda
            | SymKind::Class
            | SymKind::DefClass
    )
}

fn body_is_strict(body: &[N]) -> bool {
    body.iter()
        .any(|n| matches!(&n.data, Data::Directive { value, .. } if value == "use strict"))
}

fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "export"
            | "extends"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "in"
            | "instanceof"
            | "let"
            | "new"
            | "return"
            | "switch"
            | "throw"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "enum"
            | "import"
            | "super"
            | "this"
            | "false"
            | "null"
            | "true"
            | "implements"
            | "interface"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "static"
            | "arguments"
    )
}

/// terser `base54` (frequency-sorted) or another `nth_identifier`.
pub struct NameGen {
    nth: NthIdentifier,
    leading: Vec<char>,
    digits: Vec<char>,
    /// Frequency of each base54 character (all ASCII), by code; `None` for any other.
    count: [Option<i32>; 128],
    chars: Vec<char>,
}

impl NameGen {
    pub fn new(nth: NthIdentifier) -> Self {
        let leading: Vec<char> = LEADING.iter().map(|b| *b as char).collect();
        let digits: Vec<char> = DIGITS.iter().map(|b| *b as char).collect();
        let mut count = [None; 128];
        for c in leading.iter().chain(digits.iter()) {
            count[*c as usize] = Some(0);
        }
        let mut freq = Self {
            nth,
            leading,
            digits,
            count,
            chars: Vec::new(),
        };
        freq.sort();
        freq
    }

    /// `consider(str, delta)`: every base54 character of `s` counts `delta`.
    fn consider(&mut self, s: &str, delta: i32) {
        if let NthIdentifier::Weighted(generator) = &self.nth {
            generator.consider(s, delta);
            return;
        }
        if s.len() < 32 {
            for b in s.bytes() {
                if let Some(Some(n)) = self.count.get_mut(b as usize) {
                    *n += delta;
                }
            }
            return;
        }
        // The base54 characters are ASCII; the bytes of any other character are above 127.
        let mut seen = [0i32; 256];
        for b in s.bytes() {
            seen[b as usize] += 1;
        }
        for (slot, n) in self.count.iter_mut().zip(seen) {
            if let Some(c) = slot {
                *c += n * delta;
            }
        }
    }

    fn sort(&mut self) {
        let cmp = |a: &char, b: &char| {
            let fb = self.count.get(*b as usize).copied().flatten().unwrap_or(0);
            let fa = self.count.get(*a as usize).copied().flatten().unwrap_or(0);
            fb.cmp(&fa)
        };
        let mut leading = self.leading.clone();
        let mut digits = self.digits.clone();
        leading.sort_by(cmp);
        digits.sort_by(cmp);
        self.chars = leading;
        self.chars.extend(digits);
    }

    pub fn get(&self, mut num: i32) -> String {
        match &self.nth {
            NthIdentifier::Base54 => {}
            NthIdentifier::Const(s) => return s.clone(),
            NthIdentifier::Index(chars) => {
                return usize::try_from(num)
                    .ok()
                    .and_then(|i| chars.get(i))
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "undefined".into())
            }
            NthIdentifier::Weighted(generator) => return generator.get(num),
            NthIdentifier::Callback(callback) => return callback(num),
        }
        let mut ret = String::new();
        let mut base = 54i32;
        num += 1;
        loop {
            num -= 1;
            let idx = (num % base) as usize;
            ret.push(self.chars.get(idx).copied().unwrap_or('a'));
            num /= base;
            base = 64;
            if num <= 0 {
                break;
            }
        }
        ret
    }
}

pub fn touch() {
    ast::touch();
}

/// Declaration symbols of an `export` definition.
fn export_decl_symbols<'a>(n: &'a N, out: &mut Vec<&'a N>) {
    // terser `mark_export` looks `level` parents up from the symbol, counted
    // from the innermost destructuring. That reaches the `AST_Export` only
    // when the innermost destructuring is the definition's own pattern, so
    // a name in a nested pattern (`export const {c:[d]}=x`) is mangled.
    fn pattern<'a>(n: &'a N, nested: bool, out: &mut Vec<&'a N>) {
        match &n.data {
            Data::Symbol { .. } => out.push(n),
            Data::Destructuring { names, .. } => {
                if !nested {
                    names.iter().for_each(|x| pattern(x, true, out));
                }
            }
            Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => {
                pattern(left, nested, out)
            }
            Data::Prop { value, .. } => pattern(value, nested, out),
            _ => {}
        }
    }
    match &n.data {
        Data::Func { name: Some(nm), .. } | Data::Class { name: Some(nm), .. } => out.push(nm),
        Data::Defs { defs, .. } => {
            for d in defs {
                if let Data::VarDef { name, .. } = &d.data {
                    pattern(name, false, out);
                }
            }
        }
        _ => {}
    }
}
