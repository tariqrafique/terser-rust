//! terser 5.46.2 `lib/propmangle.js`: `reserve_quoted_keys`,
//! `find_annotated_props` and `mangle_properties`. Private names (`#x`) are
//! mangled by the name mangler ([`crate::mangle`]).
//!
//! The tree is rebuilt only along the paths to a renamed property, so every
//! other node, symbols included, keeps its pointer and the name mangler's map
//! still applies.

use crate::{NameGen, NthIdentifier};
use ast::{Data, Key, Node, ANN_KEY, ANN_MANGLEPROP, N};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// terser `find_builtins`: `tools/domprops.js` and the standard globals' own
/// property names (`tools/builtins.mjs` writes the list).
const BUILTINS: &str = include_str!("builtins.txt");

/// `mangle.properties.keep_quoted`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeepQuoted {
    #[default]
    Off,
    On,
    /// `"strict"`: quoted keys are not reserved, only left alone where quoted.
    Strict,
}

/// terser `mangle_properties` options.
#[derive(Clone, Debug, Default)]
pub struct PropOptions {
    pub builtins: bool,
    /// The property name cache (`cache.props`, `$` stripped), if any.
    pub cache: Option<HashMap<String, String>>,
    /// `debug`: `None` when off, else the suffix (`true` is `""`).
    pub debug: Option<String>,
    pub keep_quoted: KeepQuoted,
    /// `None`: terser's `base54`, with the frequency the name mangler counted.
    pub nth_identifier: Option<NthIdentifier>,
    pub only_cache: bool,
    pub regex: Option<regress::Regex>,
    pub reserved: Vec<String>,
    pub undeclared: bool,
    pub only_annotated: bool,
}

/// What `mangle_properties` reads from the name mangler's scope analysis.
pub struct ScopeFacts<'a> {
    /// Pointers of symbol references bound to an undeclared global.
    pub undeclared: &'a HashSet<usize>,
    /// The mangled name of each renamed symbol (to print `Object.defineProperty`).
    pub mangled: &'a codegen::Names,
    /// The mangler's `base54`.
    pub base54: &'a NameGen,
}

/// terser `addStrings` / `mangleStrings` shape: the strings a property
/// expression can evaluate to (a sequence's last expression, both branches of
/// a conditional).
fn each_string(n: &N, f: &mut dyn FnMut(&str)) {
    match &n.data {
        Data::Seq { exprs } => {
            if let Some(last) = exprs.last() {
                each_string(last, f);
            }
        }
        Data::String { value, .. } => f(value),
        Data::Cond { cons, alt, .. } => {
            each_string(cons, f);
            each_string(alt, f);
        }
        _ => {}
    }
}

fn key_name(key: &Key) -> Option<&str> {
    match key {
        Key::Static { name, .. } => Some(name),
        _ => None,
    }
}

fn key_quoted(key: &Key) -> bool {
    matches!(key, Key::Static { quote: Some(_), .. })
}

/// terser `reserve_quoted_keys`: quoted object keys and string `[...]`
/// properties are added to `reserved` (before compress).
pub fn reserve_quoted_keys(root: &N, reserved: &mut Vec<String>) {
    let mut add = |name: &str| {
        if !reserved.iter().any(|r| r == name) {
            reserved.push(name.to_string());
        }
    };
    ast::walk(root, &mut |n| {
        match &n.data {
            Data::Prop {
                key, method: None, ..
            } => {
                if let Key::Static {
                    name,
                    quote: Some(_),
                } = key
                {
                    add(name);
                }
            }
            Data::Prop {
                key,
                private: false,
                ..
            }
            | Data::Field {
                key,
                private: false,
                ..
            } => {
                // terser `node.key.name` of a quoted method, accessor or field.
                if let Key::Static {
                    name,
                    quote: Some(_),
                } = key
                {
                    add(name);
                }
            }
            Data::Sub { prop, .. } => each_string(prop, &mut add),
            _ => {}
        }
        false
    });
}

/// terser `find_annotated_props`: names marked `/*@__MANGLE_PROP__*/`.
pub fn find_annotated_props(root: &N) -> HashSet<String> {
    let mut out = HashSet::new();
    ast::walk(root, &mut |n| {
        if n.has_annotation(ANN_MANGLEPROP) {
            match &n.data {
                Data::Prop {
                    key,
                    private: false,
                    ..
                }
                | Data::Field {
                    key,
                    private: false,
                    ..
                } => {
                    if let Some(name) = key_name(key) {
                        out.insert(name.to_string());
                    }
                }
                Data::Dot {
                    prop,
                    private: false,
                    ..
                } => {
                    out.insert(prop.clone());
                }
                Data::Sub { prop, .. } => {
                    if let Data::String { value, .. } = &prop.data {
                        out.insert(value.clone());
                    }
                }
                _ => {}
            }
        }
        false
    });
    out
}

/// terser `AST_Dot` declared check: the innermost `.expression` of the chain.
fn chain_root(n: &N) -> &N {
    let mut root = n;
    loop {
        root = match &root.data {
            Data::Dot { expr, .. }
            | Data::Sub { expr, .. }
            | Data::Call { expr, .. }
            | Data::Unary { expr, .. }
            | Data::Chain { expr }
            | Data::Await { expr }
            | Data::Spread { expr } => expr,
            Data::Yield {
                expr: Some(expr), ..
            } => expr,
            _ => return root,
        };
    }
}

struct Mangler<'a> {
    opts: &'a PropOptions,
    facts: ScopeFacts<'a>,
    reserved: HashSet<String>,
    cache: HashMap<String, String>,
    names_to_mangle: HashSet<String>,
    unmangleable: HashSet<String>,
    annotated: &'a HashSet<String>,
    nth: Option<NameGen>,
    cname: i32,
    keep_quoted: bool,
    /// String nodes `mangleStrings` produced (terser clears their `_KEY`).
    done: HashSet<usize>,
}

fn is_numeric(name: &str) -> bool {
    // /^-?[0-9]+(\.[0-9]+)?(e[+-][0-9]+)?$/
    let s = name.strip_prefix('-').unwrap_or(name);
    let (mant, exp) = match s.find('e') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], Some(&mant[i + 1..])),
        None => (mant, None),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return false;
    }
    match exp {
        None => true,
        Some(e) => {
            let e = e.strip_prefix('+').or_else(|| e.strip_prefix('-'));
            e.is_some_and(digits)
        }
    }
}

impl Mangler<'_> {
    fn can_mangle(&self, name: &str) -> bool {
        if self.unmangleable.contains(name) || self.reserved.contains(name) {
            return false;
        }
        if self.opts.only_cache {
            return self.cache.contains_key(name);
        }
        !is_numeric(name)
    }

    fn should_mangle(&self, name: &str) -> bool {
        if self.opts.only_annotated && !self.annotated.contains(name) {
            return false;
        }
        if let Some(re) = &self.opts.regex {
            if re.find(name).is_none() {
                return self.annotated.contains(name);
            }
        }
        if self.reserved.contains(name) {
            return false;
        }
        self.cache.contains_key(name) || self.names_to_mangle.contains(name)
    }

    fn add(&mut self, name: &str) {
        if self.can_mangle(name) {
            self.names_to_mangle.insert(name.to_string());
        }
        if !self.should_mangle(name) {
            self.unmangleable.insert(name.to_string());
        }
    }

    fn mangle(&mut self, name: &str) -> String {
        if !self.should_mangle(name) {
            return name.to_string();
        }
        if let Some(m) = self.cache.get(name) {
            return m.clone();
        }
        let mut mangled = None;
        if let Some(suffix) = &self.opts.debug {
            let debug = format!("_${name}${suffix}_");
            if self.can_mangle(&debug) {
                mangled = Some(debug);
            }
        }
        let mangled = match mangled {
            Some(m) => m,
            None => loop {
                self.cname += 1;
                let m = match &self.nth {
                    Some(nth) => nth.get(self.cname),
                    None => self.facts.base54.get(self.cname),
                };
                if self.can_mangle(&m) {
                    break m;
                }
            },
        };
        self.cache.insert(name.to_string(), mangled.clone());
        mangled
    }

    fn is_define_property(&self, callee: &N) -> bool {
        let Data::Dot {
            expr,
            prop,
            optional: false,
            private: false,
            ..
        } = &callee.data
        else {
            return false;
        };
        prop == "defineProperty"
            && matches!(&expr.data, Data::Symbol { name, .. } if name == "Object")
            && !self
                .facts
                .mangled
                .contains_key(&(Rc::as_ptr(expr) as usize))
    }

    /// Step 1: find candidates to mangle.
    fn scan(&mut self, root: &N) {
        ast::walk(root, &mut |n| {
            match &n.data {
                Data::Prop { private: true, .. } | Data::Field { private: true, .. } => {}
                Data::Dot { private: true, .. } => {}
                Data::Prop {
                    key, method: None, ..
                } => {
                    if let Some(name) = key_name(key) {
                        if !self.keep_quoted || !key_quoted(key) {
                            self.add(name);
                        }
                    }
                }
                Data::Prop { key, .. } | Data::Field { key, .. } => {
                    if !self.keep_quoted || !key_quoted(key) {
                        // terser `node.key.name`: a computed key that is a
                        // symbol counts by its name.
                        match key {
                            Key::Static { name, .. } => self.add(name),
                            Key::Computed(e) => {
                                if let Data::Symbol { name, .. } = &e.data {
                                    self.add(name);
                                }
                            }
                            Key::Private(_) => {}
                        }
                    }
                }
                Data::Dot { prop, quote, .. } => {
                    let declared = self.opts.undeclared
                        || !self
                            .facts
                            .undeclared
                            .contains(&(Rc::as_ptr(chain_root(n)) as usize));
                    if declared && (!self.keep_quoted || quote.is_none()) {
                        self.add(prop);
                    }
                }
                Data::Sub { prop, .. } => {
                    if !self.keep_quoted {
                        let mut names = Vec::new();
                        each_string(prop, &mut |s| names.push(s.to_string()));
                        names.iter().for_each(|s| self.add(s));
                    }
                }
                Data::Call { expr, args, .. } if self.is_define_property(expr) => {
                    if let Some(arg) = args.get(1) {
                        let mut names = Vec::new();
                        each_string(arg, &mut |s| names.push(s.to_string()));
                        names.iter().for_each(|s| self.add(s));
                    }
                }
                Data::Binary { op, left, .. } if op == "in" => {
                    let mut names = Vec::new();
                    each_string(left, &mut |s| names.push(s.to_string()));
                    names.iter().for_each(|s| self.add(s));
                }
                Data::String { value, .. } if n.has_annotation(ANN_KEY) => self.add(value),
                _ => {}
            }
            false
        });
    }

    /// terser `mangleStrings`.
    fn mangle_strings(&mut self, n: &N) -> N {
        match &n.data {
            Data::Seq { exprs } if !exprs.is_empty() => {
                let mut exprs = exprs.clone();
                let last = exprs.len() - 1;
                let new_last = self.mangle_strings(&exprs[last]);
                if Rc::ptr_eq(&new_last, &exprs[last]) {
                    return Rc::clone(n);
                }
                exprs[last] = new_last;
                n.rebuild(Data::Seq { exprs })
            }
            Data::String {
                value,
                quote,
                units,
            } => {
                let mangled = self.mangle(value);
                // `clear_annotation(node, _KEY)`: a new node without annotations.
                let out = Node::make(
                    n,
                    Data::String {
                        value: mangled,
                        quote: *quote,
                        units: units.clone(),
                    },
                );
                self.done.insert(Rc::as_ptr(&out) as usize);
                out
            }
            Data::Cond { cond, cons, alt } => {
                let c = self.mangle_strings(cons);
                let a = self.mangle_strings(alt);
                if Rc::ptr_eq(&c, cons) && Rc::ptr_eq(&a, alt) {
                    return Rc::clone(n);
                }
                n.rebuild(Data::Cond {
                    cond: Rc::clone(cond),
                    cons: c,
                    alt: a,
                })
            }
            _ => Rc::clone(n),
        }
    }

    fn mangle_key(&mut self, key: &Key) -> Option<Key> {
        let Key::Static { name, quote } = key else {
            return None;
        };
        let m = self.mangle(name);
        (m != *name).then(|| Key::Static {
            name: m,
            quote: *quote,
        })
    }

    /// Step 2: the `before` hook of the transformer. `None` leaves the node.
    fn edit(&mut self, n: &N) -> Option<N> {
        match &n.data {
            Data::Prop { private: true, .. } | Data::Field { private: true, .. } => None,
            Data::Dot { private: true, .. } => None,
            Data::Prop {
                key,
                value,
                method,
                static_,
                private,
                generator,
                async_,
            } => {
                if self.keep_quoted && key_quoted(key) {
                    return None;
                }
                let key = self.mangle_key(key)?;
                Some(n.rebuild(Data::Prop {
                    method: *method,
                    key,
                    value: Rc::clone(value),
                    static_: *static_,
                    private: *private,
                    generator: *generator,
                    async_: *async_,
                }))
            }
            Data::Field {
                key,
                value,
                static_,
                private,
            } => {
                if self.keep_quoted && key_quoted(key) {
                    return None;
                }
                let key = self.mangle_key(key)?;
                Some(n.rebuild(Data::Field {
                    key,
                    value: value.clone(),
                    static_: *static_,
                    private: *private,
                }))
            }
            Data::Dot {
                expr,
                prop,
                optional,
                quote,
                private,
            } => {
                if self.keep_quoted && quote.is_some() {
                    return None;
                }
                let m = self.mangle(prop);
                (m != *prop).then(|| {
                    n.rebuild(Data::Dot {
                        expr: Rc::clone(expr),
                        prop: m,
                        optional: *optional,
                        quote: *quote,
                        private: *private,
                    })
                })
            }
            Data::Sub {
                expr,
                prop,
                optional,
            } => {
                if self.keep_quoted {
                    return None;
                }
                let p = self.mangle_strings(prop);
                (!Rc::ptr_eq(&p, prop)).then(|| {
                    n.rebuild(Data::Sub {
                        expr: Rc::clone(expr),
                        prop: p,
                        optional: *optional,
                    })
                })
            }
            Data::Call {
                expr,
                args,
                optional,
                is_new,
            } if self.is_define_property(expr) && args.len() > 1 => {
                let a = self.mangle_strings(&args[1]);
                if Rc::ptr_eq(&a, &args[1]) {
                    return None;
                }
                let mut args = args.clone();
                args[1] = a;
                Some(n.rebuild(Data::Call {
                    expr: Rc::clone(expr),
                    args,
                    optional: *optional,
                    is_new: *is_new,
                }))
            }
            Data::Binary { op, left, right } if op == "in" => {
                let l = self.mangle_strings(left);
                (!Rc::ptr_eq(&l, left)).then(|| {
                    n.rebuild(Data::Binary {
                        op: op.clone(),
                        left: l,
                        right: Rc::clone(right),
                    })
                })
            }
            Data::String {
                value,
                quote,
                units,
            } if n.has_annotation(ANN_KEY) && !self.done.contains(&(Rc::as_ptr(n) as usize)) => {
                let mangled = self.mangle(value);
                let out = Node::make(
                    n,
                    Data::String {
                        value: mangled,
                        quote: *quote,
                        units: units.clone(),
                    },
                );
                self.done.insert(Rc::as_ptr(&out) as usize);
                Some(out)
            }
            _ => None,
        }
    }

    fn transform(&mut self, n: &N) -> N {
        let edited = self.edit(n);
        let node = edited.as_ref().unwrap_or(n);
        let mut changed = edited.is_some();
        let rebuilt = ast::map_children(node, &mut |c| {
            let t = self.transform(c);
            if !Rc::ptr_eq(&t, c) {
                changed = true;
            }
            t
        });
        if changed {
            rebuilt
        } else {
            Rc::clone(n)
        }
    }
}

/// terser `mangle_properties`. `annotated` is `find_annotated_props` of the
/// tree `minify` parsed (or of `root` for the compress tests).
pub fn mangle_properties(
    root: &N,
    opts: &PropOptions,
    annotated: &HashSet<String>,
    facts: ScopeFacts<'_>,
) -> N {
    mangle_properties_with_cache(root, opts, annotated, facts).0
}

/// [`mangle_properties`] with the updated name cache.
pub fn mangle_properties_with_cache(
    root: &N,
    opts: &PropOptions,
    annotated: &HashSet<String>,
    facts: ScopeFacts<'_>,
) -> (N, HashMap<String, String>) {
    let mut reserved: HashSet<String> = opts.reserved.iter().cloned().collect();
    if !opts.builtins {
        reserved.extend(BUILTINS.lines().map(str::to_string));
    }
    let cache = opts.cache.clone().unwrap_or_default();
    let unmangleable: HashSet<String> = cache.values().cloned().collect();
    let mut m = Mangler {
        opts,
        facts,
        reserved,
        cache,
        names_to_mangle: HashSet::new(),
        unmangleable,
        annotated,
        nth: opts.nth_identifier.clone().map(NameGen::new),
        cname: -1,
        keep_quoted: opts.keep_quoted != KeepQuoted::Off,
        done: HashSet::new(),
    };
    m.scan(root);
    let transformed = m.transform(root);
    (transformed, m.cache)
}

#[cfg(test)]
mod tests {
    use super::is_numeric;

    #[test]
    fn numeric_names() {
        for s in ["0", "-1", "1.5", "1e+5", "12e-3"] {
            assert!(is_numeric(s), "{s}");
        }
        for s in ["", "a", "1.", ".5", "1e5", "0x1", "1e+"] {
            assert!(!is_numeric(s), "{s}");
        }
    }
}
