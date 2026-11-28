#![forbid(unsafe_code)]

//! Scope analysis and name mangling for the terser 5.51.4 `mangle` set.
//!
//! One `Def` is shared by every binding and reference of a name. The mangled
//! spelling is chosen after character frequency is counted on the unmangled
//! print, which is what makes the output byte-exact.

use ast::{Data, FuncKind, Key, N, SymKind};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub mod propmangle;

const LEADING: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ$_";
const DIGITS: &[u8] = b"0123456789";

struct Def {
    name: String,
    mangled: Option<String>,
    scope: usize,
    global: bool,
    undeclared: bool,
    export_dont: bool,
    kind: SymKind,
    funarg: bool,
}

struct Scope {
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
    vars: HashMap<String, usize>,
    enclosed: Vec<usize>,
    cname: i32,
}

/// terser `expand_names` walk: an `AST_Scope` node (its variables) or an
/// `AST_SymbolCatch` (its definition), in tree order.
enum RenameEvent {
    Scope(usize),
    Catch(N),
}

enum LabelEvent {
    Enter,
    Label(N),
    Leave,
}

struct Analyzer {
    scopes: Vec<Scope>,
    defs: Vec<Def>,
    node_def: HashMap<usize, usize>,
    cur: usize,
    fn_scope: usize,
    label_stack: Vec<HashMap<String, usize>>,
    label_nodes: Vec<N>,
    label_ref_nodes: Vec<N>,
    label_events: Vec<LabelEvent>,
    rename_events: Vec<RenameEvent>,
    label_refs: HashMap<usize, usize>,
    refs: Vec<(N, usize)>,
    error: Option<ScopeError>,
    privates: Vec<String>,
    opts: MangleOptions,
    /// terser `mangle_names` `unmangleable_names`: the names of the
    /// `MASK_EXPORT_DONT_MANGLE` definitions, which `next_mangled` never
    /// hands out in any scope.
    unmangleable_names: HashSet<String>,
    /// terser `toplevel.globals`: undeclared names. They also sit in the
    /// toplevel scope's `vars` unless a declaration there has the name.
    globals: HashMap<String, usize>,
    /// The scope each reference was seen in.
    ref_scope: HashMap<usize, usize>,
    /// Catch parameters in tree order with their catch scope (`ie8` / `safari10`).
    catch_syms: Vec<(N, usize)>,
    /// `for` / `for in` / `for of` scopes (`safari10`).
    for_scopes: Vec<usize>,
    /// `var x = function(){}`: the binding nodes (terser `function_defs`).
    fn_var_nodes: Vec<N>,
    /// terser `mangle_names` `function_defs`, live while names are assigned.
    function_defs: Option<HashSet<usize>>,
    /// terser `mangle_names` `mangled_names`: the name cache's values, which
    /// a toplevel definition never takes.
    cache_values: HashSet<String>,
    /// `export {x as y} from "m"`: `x` names the other module's export and is
    /// bound as a global (terser pass 2, `AST_NameMapping` with `module_name`).
    forced_globals: HashSet<usize>,
    /// Whether the node being walked now has an `AST_Scope` parent (`tw.parent()
    /// instanceof AST_Scope`), and the same for its children.
    parent_is_scope: bool,
    children_parent_is_scope: bool,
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
    Pattern(regex::Regex),
}

impl KeepName {
    pub fn keeps(&self, name: &str) -> bool {
        match self {
            KeepName::Off => false,
            KeepName::All => true,
            KeepName::Pattern(re) => re.is_match(name),
        }
    }

    pub fn is_on(&self) -> bool {
        !matches!(self, KeepName::Off)
    }
}

/// terser `nth_identifier`. `Base54` is terser's frequency-sorted `base54`;
/// the others stand for the function-valued options of the compress tests
/// (they have no `reset` / `sort`, so no frequency is counted).
#[derive(Clone, Debug, Default)]
pub enum NthIdentifier {
    #[default]
    Base54,
    /// `get(n)` returns this string for every `n`.
    Const(String),
    /// `get(n)` returns the `n`th character, `"undefined"` past the end.
    Index(Vec<char>),
}

/// A JavaScript RegExp as a Rust regex (`i`, `m`, `s` flags; `g` / `y` do not
/// change `test` on a fresh object).
pub fn js_regex(source: &str, flags: &str) -> Option<regex::Regex> {
    let mut prefix = String::new();
    for flag in ['i', 'm', 's'] {
        if flags.contains(flag) {
            prefix.push(flag);
        }
    }
    let pattern = if prefix.is_empty() { source.to_string() } else { format!("(?{prefix}){source}") };
    regex::Regex::new(&pattern).ok()
}

#[derive(Clone)]
pub struct ScopeError {
    pub message: String,
    pub line: u32,
    pub col: u32,
}

pub fn mangle_map(root: &N) -> Result<(HashMap<usize, String>, HashMap<String, String>), ScopeError> {
    mangle_map_with(root, &MangleOptions::default())
}

pub fn mangle_map_with(root: &N, opts: &MangleOptions) -> Result<(HashMap<usize, String>, HashMap<String, String>), ScopeError> {
    let mut a = Analyzer::new();
    let m = mangle_in(&mut a, root, opts)?;
    let mut map = HashMap::new();
    for (ptr, id) in &a.node_def {
        if let Some(name) = m.names.get(*ptr) {
            let _ = id;
            map.insert(*ptr, name.to_string());
        }
    }
    Ok((map, m.privates))
}

/// The name mangler's result.
pub struct Mangled {
    /// Mangled name of each renamed symbol node (`Rc::as_ptr`).
    pub names: codegen::Names,
    /// Mangled name of each private name (`#x`).
    pub privates: HashMap<String, String>,
    /// Symbol references bound to undeclared globals (`Rc::as_ptr`).
    pub undeclared: HashSet<usize>,
    /// `nth_identifier` as `compute_char_frequency` left it.
    pub base54: NameGen,
}

/// terser `figure_out_scope`, `compute_char_frequency`, `mangle_names` and
/// the naming of `mangle_private_properties`.
pub fn mangle(root: &N, opts: &MangleOptions) -> Result<Mangled, ScopeError> {
    mangle_in(&mut Analyzer::new(), root, opts)
}

fn mangle_in(a: &mut Analyzer, root: &N, opts: &MangleOptions) -> Result<Mangled, ScopeError> {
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
    let mut freq = NameGen::new(opts.nth_identifier.clone());
    // terser `compute_char_frequency` returns early for an `nth_identifier`
    // without `reset` / `consider` / `sort`.
    if matches!(opts.nth_identifier, NthIdentifier::Base54) {
        // NameGenuency is counted on the comment-free print. The mangled result
        // still keeps license comments.
        let printed = codegen::print_without_comments(root);
        freq.consider(&printed, 1);
        // terser's print hook subtracts a symbol at each place it is printed; the
        // compressor can put one node at several places (collapse's `multi_replacer`).
        let mangleable: HashMap<usize, String> = a.mangleable_nodes().into_iter().collect();
        fn uses(n: &N, out: &mut HashMap<usize, usize>) {
            *out.entry(Rc::as_ptr(n) as usize).or_insert(0) += 1;
            ast::walk_children(n, &mut |c| uses(c, out));
        }
        let mut counts = HashMap::new();
        uses(root, &mut counts);
        for (ptr, name) in &mangleable {
            for _ in 0..counts.get(ptr).copied().unwrap_or(1).max(1) {
                freq.consider(name, -1);
            }
        }
        if opts.properties {
            subtract_props(root, &mut freq);
        }
        freq.sort();
    }
    a.assign(&freq);
    let map: codegen::Names = a
        .node_def
        .iter()
        .filter_map(|(ptr, id)| a.defs[*id].mangled.clone().filter(|m| *m != a.defs[*id].name).map(|m| (*ptr, m)))
        .collect();
    let mut privates = HashMap::new();
    let mut n = -1i32;
    for name in &a.privates {
        n += 1;
        privates.insert(name.clone(), freq.get(n));
    }
    let undeclared = a.node_def.iter().filter(|(_, id)| a.defs[**id].undeclared).map(|(p, _)| *p).collect();
    Ok(Mangled { names: map, privates, undeclared, base54: freq })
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
        Data::Dot { prop, private: true, .. } => freq.consider(&format!("#{prop}"), -1),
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
                    visit.push(id);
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
        if let Some(cached) = cache.as_ref().filter(|_| d.global).and_then(|c| c.get(&d.name)) {
            avoid.insert(cached.clone());
        } else if a.unmangleable(id) {
            avoid.insert(d.name.clone());
        }
    }
    let originals: Vec<String> = a.defs.iter().map(|d| d.name.clone()).collect();
    let mut cname = 0i32;
    for id in visit {
        if a.defs[id].global && cache.is_some() {
            continue;
        }
        if a.unmangleable(id) || a.reserved(&a.defs[id].name) {
            continue;
        }
        let name = match a.redefined_catch(id) {
            Some(redef) => a.defs[redef].name.clone(),
            None => loop {
                let name = freq.get(cname);
                cname += 1;
                if !avoid.contains(&name) && !is_reserved(&name) {
                    break name;
                }
            },
        };
        a.defs[id].name = name;
    }
    let mut map: HashMap<usize, String> = HashMap::new();
    for (ptr, id) in &a.node_def {
        if a.defs[*id].name != originals[*id] {
            map.insert(*ptr, a.defs[*id].name.clone());
        }
    }
    fn rename(n: &N, map: &HashMap<usize, String>) -> N {
        if let Data::Symbol { kind, quote, .. } = &n.data {
            if let Some(name) = map.get(&(Rc::as_ptr(n) as usize)) {
                return n.rebuild(Data::Symbol { name: name.clone(), kind: *kind, quote: *quote });
            }
        }
        ast::map_children(n, &mut |c| rename(c, map))
    }
    if map.is_empty() {
        return Ok(Rc::clone(root));
    }
    Ok(rename(root, &map))
}

impl Analyzer {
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
            vars: HashMap::new(),
            enclosed: Vec::new(),
            cname: -1,
        };
        Self {
            scopes: vec![top],
            defs: Vec::new(),
            node_def: HashMap::new(),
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
            opts: MangleOptions::default(),
            unmangleable_names: HashSet::new(),
            globals: HashMap::new(),
            ref_scope: HashMap::new(),
            catch_syms: Vec::new(),
            for_scopes: Vec::new(),
            fn_var_nodes: Vec::new(),
            parent_is_scope: false,
            children_parent_is_scope: false,
            function_defs: None,
            cache_values: HashSet::new(),
            forced_globals: HashSet::new(),
        }
    }

    fn note_private(&mut self, name: &str) {
        if !self.privates.iter().any(|p| p == name) {
            self.privates.push(name.to_string());
        }
    }

    fn define(&mut self, scope: usize, node: &N, name: &str, kind: SymKind) -> Result<(), ScopeError> {
        let ptr = Rc::as_ptr(node) as usize;
        if let Some(id) = self.scopes[scope].vars.get(name).copied() {
            if redeclares(&self.defs[id], kind) {
                let (line, col) = node.start.as_ref().map(|t| (t.line, t.col)).unwrap_or((1, 0));
                let err = ScopeError { message: format!("\"{name}\" is redeclared"), line, col };
                self.error = Some(err.clone());
                return Err(err);
            }
            self.node_def.insert(ptr, id);
            if scope != self.cur || self.scopes[self.cur].block {
                self.note_enclosed(self.cur, id);
            }
            return Ok(());
        }
        let id = self.defs.len();
        let global = self.scopes[scope].parent.is_none();
        self.defs.push(Def {
            name: name.to_string(),
            mangled: None,
            scope,
            global,
            undeclared: false,
            export_dont: false,
            kind,
            funarg: kind == SymKind::Funarg,
        });
        self.scopes[scope].vars.insert(name.to_string(), id);
        self.scopes[scope].vars_order.push(id);
        self.node_def.insert(ptr, id);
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
        self.scopes[defun].vars.get(&def.name).copied()
    }

    fn def_global(&mut self, node: &N, name: &str) {
        let ptr = Rc::as_ptr(node) as usize;
        if let Some(&id) = self.globals.get(name) {
            self.node_def.insert(ptr, id);
            self.note_enclosed(self.cur, id);
            return;
        }
        let id = self.defs.len();
        self.defs.push(Def {
            name: name.to_string(),
            mangled: None,
            scope: 0,
            global: true,
            undeclared: true,
            export_dont: false,
            kind: SymKind::Ref,
            funarg: false,
        });
        self.globals.insert(name.to_string(), id);
        if !self.scopes[0].vars.contains_key(name) {
            self.scopes[0].vars.insert(name.to_string(), id);
            self.scopes[0].vars_order.push(id);
        }
        self.node_def.insert(ptr, id);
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

    fn note_enclosed(&mut self, from: usize, def: usize) {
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
            vars: HashMap::new(),
            enclosed: Vec::new(),
            cname: -1,
        });
        self.cur = id;
        if func {
            self.rename_events.push(RenameEvent::Scope(id));
            self.fn_scope = id;
            if !matches_arrow_scope() {
                // arguments is installed by walk_func when it is not an arrow
            }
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

    fn walk(&mut self, n: &N) {
        // terser's `AST_Scope`s: the toplevel, lambdas, classes and static blocks.
        let scope_node = matches!(n.data, Data::Toplevel { .. } | Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. });
        let saved = std::mem::replace(&mut self.children_parent_is_scope, scope_node);
        self.parent_is_scope = saved;
        self.walk_node(n);
        self.children_parent_is_scope = saved;
    }

    fn walk_node(&mut self, n: &N) {
        self.scan_private(n);
        match &n.data {
            Data::Func { kind, name, args, body, .. } => self.walk_func(n, *kind, name.as_ref(), args, body),
            Data::Class { name, extends, props, .. } => {
                // A declaration name is bound outside the class. An expression
                // name is bound inside, and `extends` is resolved from inside
                // so the class scope will not reuse that binding's name.
                if let Some(name) = name {
                    if let Data::Symbol { name: nm, kind: SymKind::DefClass, .. } = &name.data {
                        let _ = self.define(self.cur, name, nm, SymKind::DefClass);
                    }
                }
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(false, true, true);
                if let Some(name) = name {
                    if let Data::Symbol { kind: SymKind::Class, name: nm, .. } = &name.data {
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
            Data::For { init, cond, step, body } => {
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
            Data::ForIn { init, object, body, .. } => {
                let prev_c = self.cur;
                let prev_f = self.fn_scope;
                self.push_scope(true, false, false);
                self.for_scopes.push(self.cur);
                self.walk(init);
                self.walk(object);
                self.walk(body);
                self.pop_scope(prev_c, prev_f);
            }
            Data::ForOf { init, object, body, .. } => {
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
                    self.label_stack[top].insert(name.clone(), Rc::as_ptr(label) as usize);
                    self.label_nodes.push(Rc::clone(label));
                    self.label_events.push(LabelEvent::Enter);
                    self.label_events.push(LabelEvent::Label(Rc::clone(label)));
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
            Data::Call { expr, args, is_new, .. } => {
                let eval_call = !*is_new && matches!(&expr.data, Data::Symbol { name, kind: SymKind::Ref, .. } if name == "eval");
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
            Data::Export { names: Some(names), module_name: Some(_), .. } => {
                for m in names {
                    if let Data::NameMap { name, .. } = &m.data {
                        self.forced_globals.insert(Rc::as_ptr(name) as usize);
                    }
                }
                self.walk_children(&n.data);
            }
            Data::Export { is_default, definition: Some(def), .. } => {
                self.walk_children(&n.data);
                let default_decl = *is_default
                    && matches!(def.data, Data::Func { kind: FuncKind::Decl, .. } | Data::Class { stmt: true, .. });
                if !default_decl {
                    let mut syms = Vec::new();
                    export_decl_symbols(def, &mut syms);
                    for sym in syms {
                        if let Some(&id) = self.node_def.get(&(Rc::as_ptr(&sym) as usize)) {
                            self.defs[id].export_dont = true;
                        }
                    }
                }
            }
            other => self.walk_children(other),
        }
    }

    fn scan_private(&mut self, n: &N) {
        match &n.data {
            Data::Dot { prop, private: true, .. } => self.note_private(prop),
            Data::Field { key: Key::Private(name), .. } | Data::Prop { key: Key::Private(name), .. } => self.note_private(name),
            Data::Symbol { kind: SymKind::Private, name, .. } => self.note_private(name),
            _ => {}
        }
    }

    fn walk_children(&mut self, data: &Data) {
        let kids: Vec<N> = child_nodes(data);
        for k in kids {
            self.walk(&k);
        }
    }

    fn walk_func(&mut self, n: &N, kind: FuncKind, name: Option<&N>, args: &[N], body: &[N]) {
        let strict_body = body_is_strict(body) || self.scopes[self.cur].strict || kind == FuncKind::Accessor;
        // terser `mangle_names`: `node instanceof AST_Defun && !(tw.parent() instanceof
        // AST_Scope)` (a block, an `if`, a label, a `case`, an `export`) puts the defun
        // scope in `scopes_with_block_defuns`.
        if kind == FuncKind::Decl && !self.parent_is_scope {
            let fs = self.fn_scope;
            self.scopes[fs].has_block_defun = true;
        }
        if kind == FuncKind::Decl {
            if let Some(name) = name {
                if let Data::Symbol { name: nm, kind: sk, .. } = &name.data {
                    let target = if self.scopes[self.cur].strict { self.cur } else { self.fn_scope };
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
                if let Data::Symbol { name: nm, kind: sk, .. } = &name.data {
                    let _ = self.define(fs, name, nm, *sk);
                    if kind == FuncKind::Expr {
                        self.scopes[fs].lambda_def = self.node_def.get(&(Rc::as_ptr(name) as usize)).copied();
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
        let _ = n;
    }

    fn define_arguments(&mut self, scope: usize) {
        if self.scopes[scope].vars.contains_key("arguments") {
            return;
        }
        let id = self.defs.len();
        self.defs.push(Def {
            name: "arguments".into(),
            mangled: None,
            scope,
            global: false,
            undeclared: false,
            export_dont: false,
            kind: SymKind::Funarg,
            funarg: true,
        });
        self.scopes[scope].vars.insert("arguments".into(), id);
        self.scopes[scope].vars_order.push(id);
    }

    fn walk_block(&mut self, body: &[N]) {
        let prev_c = self.cur;
        let prev_f = self.fn_scope;
        self.push_scope(true, false, false);
        for s in body {
            self.walk(s);
        }
        self.pop_scope(prev_c, prev_f);
    }

    fn walk_vardef(&mut self, n: &N) {
        if let Data::VarDef { name, value } = &n.data {
            let scope = match binding_scope_kind(name) {
                Some(SymKind::Var) => self.fn_scope,
                Some(_) => self.cur,
                None => self.cur,
            };
            self.bind_pattern(name, scope);
            if let (Data::Symbol { .. }, Some(v)) = (&name.data, value) {
                if matches!(v.data, Data::Func { name: None, .. }) {
                    self.fn_var_nodes.push(Rc::clone(name));
                }
            }
            if let Some(v) = value {
                self.walk(v);
            }
        } else {
            self.walk(n);
        }
    }

    fn bind_pattern(&mut self, n: &N, scope: usize) {
        match &n.data {
            Data::Symbol { kind, name, .. } if is_binding(*kind) => {
                let where_ = if *kind == SymKind::Var { self.fn_scope } else { scope };
                let _ = self.define(where_, n, name, *kind);
                if *kind == SymKind::Catch {
                    self.catch_syms.push((Rc::clone(n), where_));
                    self.rename_events.push(RenameEvent::Catch(Rc::clone(n)));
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

    fn see_symbol(&mut self, n: &N, kind: SymKind, name: &str) {
        match kind {
            SymKind::Ref | SymKind::Export => self.refs.push((Rc::clone(n), self.cur)),
            SymKind::Label => self.label_nodes.push(Rc::clone(n)),
            SymKind::LabelRef => self.refs_label(n),
            SymKind::Var | SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Funarg | SymKind::Catch | SymKind::Import => {
                let scope = if kind == SymKind::Var || kind == SymKind::Funarg { self.fn_scope } else { self.cur };
                if !self.node_def.contains_key(&(Rc::as_ptr(n) as usize)) {
                    let _ = self.define(scope, n, name, kind);
                }
            }
            _ => {}
        }
    }

    fn refs_label(&mut self, n: &N) {
        if let Data::Symbol { name, .. } = &n.data {
            for frame in self.label_stack.iter().rev() {
                if let Some(label_ptr) = frame.get(name) {
                    self.label_refs.insert(Rc::as_ptr(n) as usize, *label_ptr);
                    self.label_ref_nodes.push(Rc::clone(n));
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

    fn resolve_refs(&mut self) {
        let refs = std::mem::take(&mut self.refs);
        for (n, scope) in &refs {
            if let Data::Symbol { name, kind, .. } = &n.data {
                if *kind == SymKind::LabelRef || *kind == SymKind::Label {
                    continue;
                }
                let ptr = Rc::as_ptr(n) as usize;
                self.ref_scope.insert(ptr, *scope);
                let found = if self.forced_globals.contains(&ptr) { None } else { self.find(*scope, name) };
                if let Some(id) = found {
                    self.node_def.insert(ptr, id);
                    self.note_enclosed(*scope, id);
                } else {
                    let saved = self.cur;
                    self.cur = *scope;
                    self.def_global(n, name);
                    self.cur = saved;
                    if *kind == SymKind::Export {
                        if let Some(&id) = self.node_def.get(&ptr) {
                            self.defs[id].export_dont = true;
                        }
                    }
                }
            }
        }
    }

    fn mangleable_nodes(&self) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for (ptr, id) in &self.node_def {
            if self.freq_subtract(*id) {
                out.push((*ptr, self.defs[*id].name.clone()));
            }
        }
        for n in &self.label_nodes {
            if let Data::Symbol { name, .. } = &n.data {
                out.push((Rc::as_ptr(n) as usize, name.clone()));
            }
        }
        for n in &self.label_ref_nodes {
            if let Data::Symbol { name, .. } = &n.data {
                out.push((Rc::as_ptr(n) as usize, name.clone()));
            }
        }
        out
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
            if fdefs.contains(&id) && self.opts.keep_fnames.keeps(&d.name) {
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
            SymKind::Lambda | SymKind::Defun => self.opts.keep_fnames.keeps(&d.name),
            SymKind::Method => true,
            SymKind::Class | SymKind::DefClass => self.opts.keep_classnames.keeps(&d.name),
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
            let ptr = Rc::as_ptr(&node) as usize;
            let Some(&old) = self.node_def.get(&ptr) else { continue };
            let name = self.defs[old].name.clone();
            let defun = self.scopes[cscope].fn_scope;
            let def = match self.find(defun, &name).or_else(|| self.globals.get(&name).copied()) {
                Some(def) => def,
                None => {
                    let id = self.defs.len();
                    self.defs.push(Def {
                        name: name.clone(),
                        mangled: None,
                        scope: defun,
                        global: self.scopes[defun].parent.is_none(),
                        undeclared: false,
                        export_dont: false,
                        kind: SymKind::Catch,
                        funarg: false,
                    });
                    self.scopes[defun].vars.insert(name.clone(), id);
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
                self.node_def.insert(r, def);
                let from = self.ref_scope.get(&r).copied().unwrap_or(cscope);
                self.note_enclosed(from, def);
            }
            self.node_def.insert(ptr, def);
            self.note_enclosed(cscope, def);
        }
    }

    /// terser `figure_out_scope` pass 4 (`safari10`): a loop scope encloses
    /// every variable of its parent scope.
    fn enclose_for_scopes(&mut self) {
        for scope in self.for_scopes.clone() {
            let Some(parent) = self.scopes[scope].parent else { continue };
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
                        Data::Symbol { name, .. } => name.clone(),
                        _ => String::new(),
                    };
                    let mut name;
                    loop {
                        lname += 1;
                        name = freq.get(lname);
                        if !is_reserved(&name) {
                            break;
                        }
                    }
                    label_names.insert(Rc::as_ptr(n) as usize, name.clone());
                    let id = self.defs.len();
                    self.defs.push(Def {
                        name: original,
                        mangled: Some(name),
                        scope: 0,
                        global: false,
                        undeclared: false,
                        export_dont: false,
                        kind: SymKind::Label,
                        funarg: false,
                    });
                    self.node_def.insert(Rc::as_ptr(n) as usize, id);
                }
            }
        }
        let refs = self.label_refs.clone();
        for (rptr, lptr) in refs {
            if let Some(name) = label_names.get(&lptr) {
                let original = self
                    .label_nodes
                    .iter()
                    .find(|n| Rc::as_ptr(n) as usize == lptr)
                    .and_then(|n| match &n.data {
                        Data::Symbol { name, .. } => Some(name.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| name.clone());
                let id = self.defs.len();
                self.defs.push(Def {
                    name: original,
                    mangled: Some(name.clone()),
                    scope: 0,
                    global: false,
                    undeclared: false,
                    export_dont: false,
                    kind: SymKind::LabelRef,
                    funarg: false,
                });
                self.node_def.insert(rptr, id);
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
        let mut walked = Vec::new();
        self.collect(0, &mut walked);
        order.extend(walked.into_iter().filter(|id| !self.defs[*id].undeclared));
        if self.opts.keep_fnames.is_on() {
            let mut fdefs = HashSet::new();
            for n in &self.fn_var_nodes {
                if let Some(&id) = self.node_def.get(&(Rc::as_ptr(n) as usize)) {
                    if self.opts.keep_fnames.keeps(&self.defs[id].name) {
                        fdefs.insert(id);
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
                self.unmangleable_names.insert(self.defs[id].name.clone());
            } else if !self.reserved(&self.defs[id].name) {
                to_mangle.push(id);
            }
        }
        if self.opts.keep_fnames.is_on() || self.opts.keep_classnames.is_on() {
            for &id in &to_mangle {
                if self.defs[id].name.encode_utf16().count() < 6 && self.unmangleable(id) {
                    self.unmangleable_names.insert(self.defs[id].name.clone());
                }
            }
        }
        for id in to_mangle {
            // terser `SymbolDef.mangle`.
            let global = self.defs[id].global;
            if let Some(cached) = cache.as_ref().filter(|_| global).and_then(|c| c.get(&self.defs[id].name)) {
                self.defs[id].mangled = Some(cached.clone());
                continue;
            }
            if self.defs[id].mangled.is_some() || self.unmangleable(id) {
                continue;
            }
            let name = if let Some(redef) = self.redefined_catch(id) {
                self.defs[redef].mangled.clone().unwrap_or_else(|| self.defs[redef].name.clone())
            } else {
                let mut scope = self.defs[id].scope;
                if self.opts.ie8 && self.defs[id].kind == SymKind::Lambda {
                    scope = self.scopes[scope].parent.unwrap_or(scope);
                }
                self.scope_next_mangled(scope, id, freq)
            };
            if global {
                if let Some(cache) = cache.as_mut() {
                    cache.insert(self.defs[id].name.clone(), name.clone());
                }
            }
            self.defs[id].mangled = Some(name);
        }
        self.function_defs = None;
    }

    fn collect(&self, scope: usize, out: &mut Vec<usize>) {
        for id in &self.scopes[scope].vars_order {
            out.push(*id);
        }
        let children: Vec<usize> = self.scopes.iter().enumerate().filter(|(_, s)| s.parent == Some(scope)).map(|(i, _)| i).collect();
        for c in children {
            self.collect(c, out);
        }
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
            Some(lambda) if self.defs[def].kind == SymKind::Funarg => {
                Some(self.defs[lambda].mangled.clone().unwrap_or_else(|| self.defs[lambda].name.clone()))
            }
            _ => None,
        };
        loop {
            let name = self.next_mangled(scope, freq);
            if tricky.as_deref() != Some(name.as_str()) {
                return name;
            }
        }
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
            let hit = self.scopes[scope].enclosed.iter().any(|id| {
                let d = &self.defs[*id];
                if let Some(mangled) = &d.mangled {
                    mangled == &m
                } else if self.unmangleable(*id) {
                    d.name == m
                } else {
                    false
                }
            });
            if !hit {
                return m;
            }
        }
    }
}

fn matches_arrow_scope() -> bool {
    false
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
        SymKind::Var | SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Funarg | SymKind::Catch | SymKind::Import | SymKind::Defun | SymKind::Lambda | SymKind::Class | SymKind::DefClass
    )
}

fn child_nodes(data: &Data) -> Vec<N> {
    let mut v = Vec::new();
    match data {
        Data::Toplevel { body } | Data::Block { body } | Data::StaticBlock { body } | Data::Default { body } => v.extend(body.iter().cloned()),
        Data::Simple { body } | Data::Throw { value: body } | Data::Spread { expr: body } | Data::Await { expr: body } | Data::Chain { expr: body } => v.push(Rc::clone(body)),
        Data::Return { value } | Data::Yield { expr: value, .. } => {
            if let Some(x) = value { v.push(Rc::clone(x)); }
        }
        Data::If { cond, body, alt } => {
            v.push(Rc::clone(cond));
            v.push(Rc::clone(body));
            if let Some(a) = alt { v.push(Rc::clone(a)); }
        }
        Data::While { cond, body } | Data::Do { body, cond } => {
            v.push(Rc::clone(cond));
            v.push(Rc::clone(body));
        }
        Data::Try { body, catch, finally } => {
            v.push(Rc::clone(body));
            if let Some(c) = catch { v.push(Rc::clone(c)); }
            if let Some(f) = finally { v.push(Rc::clone(f)); }
        }
        Data::Finally { body } => v.push(Rc::clone(body)),
        Data::Case { expr, body } => {
            v.push(Rc::clone(expr));
            v.extend(body.iter().cloned());
        }
        Data::VarDef { name, value } => {
            v.push(Rc::clone(name));
            if let Some(x) = value { v.push(Rc::clone(x)); }
        }
        Data::Array { elements } | Data::Seq { exprs: elements } | Data::Destructuring { names: elements, .. } => {
            v.extend(elements.iter().cloned())
        }
        Data::Object { props } => v.extend(props.iter().cloned()),
        Data::Prop { key, value, .. } => {
            if let Key::Computed(e) = key { v.push(Rc::clone(e)); }
            v.push(Rc::clone(value));
        }
        Data::Field { key, value, .. } => {
            if let Key::Computed(e) = key { v.push(Rc::clone(e)); }
            if let Some(x) = value { v.push(Rc::clone(x)); }
        }
        Data::Binary { left, right, .. } | Data::Assign { left, right, .. } | Data::DefaultAssign { left, right } | Data::PrivateIn { key: left, value: right } => {
            v.push(Rc::clone(left));
            v.push(Rc::clone(right));
        }
        Data::Unary { expr, .. } | Data::Dot { expr, .. } | Data::Sub { expr, .. } => v.push(Rc::clone(expr)),
        Data::Cond { cond, cons, alt } => {
            v.push(Rc::clone(cond));
            v.push(Rc::clone(cons));
            v.push(Rc::clone(alt));
        }
        Data::Template { segments } => {
            for s in segments {
                if let ast::Seg::Expr(e) = s { v.push(Rc::clone(e)); }
            }
        }
        Data::TaggedTemplate { tag, template } => {
            v.push(Rc::clone(tag));
            v.push(Rc::clone(template));
        }
        Data::DynImport { args, .. } => v.extend(args.iter().cloned()),
        Data::NameMap { foreign, name } => {
            v.push(Rc::clone(foreign));
            v.push(Rc::clone(name));
        }
        Data::Import { imported_name, imported_names, module_name, attributes, .. } => {
            if let Some(n) = imported_name { v.push(Rc::clone(n)); }
            if let Some(ns) = imported_names { v.extend(ns.iter().cloned()); }
            v.push(Rc::clone(module_name));
            if let Some(a) = attributes { v.push(Rc::clone(a)); }
        }
        Data::Export { names, value, definition, module_name, attributes, .. } => {
            if let Some(ns) = names { v.extend(ns.iter().cloned()); }
            if let Some(x) = value { v.push(Rc::clone(x)); }
            if let Some(x) = definition { v.push(Rc::clone(x)); }
            if let Some(x) = module_name { v.push(Rc::clone(x)); }
            if let Some(x) = attributes { v.push(Rc::clone(x)); }
        }
        _ => {}
    }
    // Dot and Sub both pushed expr; Sub also needs prop. The Sub arm above
    // only pushed expr via the combined pattern, then a second Sub arm is
    // unreachable. Handle prop in the combined arm instead.
    if let Data::Sub { prop, .. } = data {
        v.push(Rc::clone(prop));
    }
    v
}

fn body_is_strict(body: &[N]) -> bool {
    body.iter().any(|n| matches!(&n.data, Data::Directive { value, .. } if value == "use strict"))
}

fn redeclares(old: &Def, kind: SymKind) -> bool {
    let block = matches!(kind, SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Class | SymKind::DefClass | SymKind::Catch);
    let old_block = matches!(old.kind, SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Class | SymKind::DefClass | SymKind::Catch);
    if block && old_block {
        return true;
    }
    if block && matches!(old.kind, SymKind::Defun | SymKind::Var) {
        return true;
    }
    if matches!(kind, SymKind::Defun | SymKind::Var) && old_block {
        return true;
    }
    false
}

fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "break" | "case" | "catch" | "class" | "const" | "continue" | "debugger" | "default"
            | "delete" | "do" | "else" | "export" | "extends" | "finally" | "for" | "function"
            | "if" | "in" | "instanceof" | "let" | "new" | "return" | "switch" | "throw" | "try"
            | "typeof" | "var" | "void" | "while" | "with" | "enum" | "import" | "super" | "this"
            | "false" | "null" | "true" | "implements" | "interface" | "package" | "private"
            | "protected" | "public" | "static" | "arguments"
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
        let mut freq = Self { nth, leading, digits, count, chars: Vec::new() };
        freq.sort();
        freq
    }

    fn consider(&mut self, s: &str, delta: i32) {
        for c in s.chars().rev() {
            if let Some(Some(n)) = self.count.get_mut(c as usize) {
                *n += delta;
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
fn export_decl_symbols(n: &N, out: &mut Vec<N>) {
    // terser `mark_export` looks `level` parents up from the symbol, counted
    // from the innermost destructuring. That reaches the `AST_Export` only
    // when the innermost destructuring is the definition's own pattern, so
    // a name in a nested pattern (`export const {c:[d]}=x`) is mangled.
    fn pattern(n: &N, nested: bool, out: &mut Vec<N>) {
        match &n.data {
            Data::Symbol { .. } => out.push(Rc::clone(n)),
            Data::Destructuring { names, .. } => {
                if !nested {
                    names.iter().for_each(|x| pattern(x, true, out));
                }
            }
            Data::DefaultAssign { left, .. } | Data::Spread { expr: left } => pattern(left, nested, out),
            Data::Prop { value, .. } => pattern(value, nested, out),
            _ => {}
        }
    }
    match &n.data {
        Data::Func { name: Some(nm), .. } | Data::Class { name: Some(nm), .. } => out.push(Rc::clone(nm)),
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
