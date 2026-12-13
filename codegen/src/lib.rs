#![forbid(unsafe_code)]

//! Printer: terser 5.46.2 `lib/output.js` (`OutputStream` and the `DEFPRINT` generators).
//! [`OutputOptions`] holds the `format` options; [`print`] uses `OutputStream`'s defaults.

mod options;

pub use options::{Comments, OutputOptions};

use ast::fx::FxMap;
use ast::{
    is_basic_identifier, Comment, Data, DefKind, FuncKind, Key, MethodKind, SymKind, Tok, N,
};
use std::collections::HashMap;
use std::rc::Rc;

/// The name mangler's result for the printer: each symbol node's definition (by
/// `Rc::as_ptr`) and each definition's new name, empty for one that keeps its name.
#[derive(Default, Clone)]
pub struct Names {
    map: FxMap<usize, u32>,
    strs: Vec<String>,
}

impl Names {
    pub fn from_defs(map: FxMap<usize, u32>, strs: Vec<String>) -> Self {
        Self { map, strs }
    }

    /// The new name of the symbol node at `ptr`, if it has one.
    #[inline]
    pub fn get(&self, ptr: usize) -> Option<&str> {
        let s = self.strs.get(*self.map.get(&ptr)? as usize)?;
        (!s.is_empty()).then_some(s.as_str())
    }

    pub fn contains_key(&self, ptr: &usize) -> bool {
        self.get(*ptr).is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Ids handed out by a counter (comment lists, comments): a growable bit set.
#[derive(Default)]
struct IdBits(Vec<u64>);

impl IdBits {
    #[inline]
    fn contains(&self, id: &u32) -> bool {
        self.0
            .get((*id >> 6) as usize)
            .is_some_and(|w| w & (1u64 << (*id & 63)) != 0)
    }

    #[inline]
    fn insert(&mut self, id: u32) {
        let w = (id >> 6) as usize;
        if w >= self.0.len() {
            self.0.resize(w + 1, 0);
        }
        self.0[w] |= 1u64 << (id & 63);
    }
}

thread_local! {
    static COMMENTS: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with the printers told how many comments the tokens of the trees they print hold
/// at most: `all` of any kind, `some` that [`ast::is_some_comment`] keeps. The caller has
/// them from [`ast::comments_noted`], read before the trees were parsed and again now.
///
/// A print whose `comments` option lets none of them through then leaves the tokens alone
/// (they are most of what a print reads besides the nodes themselves): with nothing to
/// print, the only other use of the comment lists is the parentheses around a `return` or
/// `throw` value with comments before it, in a statement that has no token of its own; a
/// print that meets one starts again with the tokens. Debug builds check each token.
pub fn with_comment_counts<R>(all: u64, some: u64, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<(u64, u64)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            COMMENTS.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(COMMENTS.with(|c| c.replace(Some((all, some)))));
    f()
}

/// Whether `comment_filter` keeps none of the comments counted by [`with_comment_counts`].
fn prints_no_comment(opts: &OutputOptions) -> bool {
    let Some((all, some)) = COMMENTS.with(|c| c.get()) else {
        return false;
    };
    if opts.preserve_annotations {
        return all == 0;
    }
    match &opts.comments {
        Comments::None => true,
        Comments::Some => some == 0,
        Comments::All | Comments::Regex(_) | Comments::Callback(_) | Comments::NodeCallback(_) => {
            all == 0
        }
    }
}

/// `print_to_string(options)` with `OutputStream`'s default options.
pub fn print(root: &N) -> String {
    print_impl(root, &OutputOptions::default(), false)
}

/// `print_to_string(options)` with the given format options.
pub fn print_with(root: &N, opts: &OutputOptions) -> String {
    print_impl(root, opts, false)
}

/// Print with source-map mapping points.
pub fn print_with_mappings(root: &N, opts: &OutputOptions) -> (String, Vec<Mapping>) {
    print_names_with_mappings(root, opts, false, None, None)
}

/// The string terser feeds to character frequency: `print_to_string()` with no
/// options (a read-only stream), which skips comments and shebangs.
pub fn print_without_comments(root: &N) -> String {
    print_impl(root, &OutputOptions::default(), true)
}

/// terser `node.print_to_string()` on any node: as `print_without_comments`, but a
/// statement's trailing `;` stays pending (only `AST_Toplevel` flushes it).
pub fn print_fragment(root: &N) -> String {
    if matches!(root.data, Data::Toplevel { .. }) {
        return print_impl(root, &OutputOptions::default(), true);
    }
    let mut out = Out::new(OutputOptions::default(), true, false);
    out.print_node(root, false);
    out.get()
}

fn print_impl(root: &N, opts: &OutputOptions, readonly: bool) -> String {
    print_names(root, opts, readonly, None, None)
}

fn print_names(
    root: &N,
    opts: &OutputOptions,
    readonly: bool,
    names: Option<&Names>,
    privates: Option<&HashMap<String, String>>,
) -> String {
    print_names_internal(root, opts, readonly, names, privates, false).0
}

fn print_names_with_mappings(
    root: &N,
    opts: &OutputOptions,
    readonly: bool,
    names: Option<&Names>,
    privates: Option<&HashMap<String, String>>,
) -> (String, Vec<Mapping>) {
    print_names_internal(root, opts, readonly, names, privates, true)
}

fn print_names_internal(
    root: &N,
    opts: &OutputOptions,
    readonly: bool,
    names: Option<&Names>,
    privates: Option<&HashMap<String, String>>,
    collect_mappings: bool,
) -> (String, Vec<Mapping>) {
    let run = |with_lists: bool| {
        let mut out = Out::new(opts.clone(), readonly, collect_mappings);
        out.no_comments &= !with_lists;
        out.buf.reserve(source_len(root));
        out.names = names.filter(|n| !n.is_empty());
        out.privates = privates.filter(|p| !p.is_empty());
        out.print_node(root, false);
        if !matches!(root.data, Data::Toplevel { .. }) {
            out.print("");
        }
        let code = out.get();
        let mappings = out.mappings(&code);
        (out, code, mappings)
    };
    let (out, mut code, mut mappings) = run(false);
    #[cfg(debug_assertions)]
    if out.no_comments && !out.redo {
        assert!(
            run(true).1 == code,
            "print: leaving the comment lists alone changed the output"
        );
    }
    if out.redo {
        (_, code, mappings) = run(true);
    }
    (code, mappings)
}

/// Print with mangled names.
pub fn print_mangled(root: &N, names: &Names, privates: &HashMap<String, String>) -> String {
    print_mangled_with(root, names, privates, &OutputOptions::default())
}

/// [`print_mangled`] with the given format options.
pub fn print_mangled_with(
    root: &N,
    names: &Names,
    privates: &HashMap<String, String>,
    opts: &OutputOptions,
) -> String {
    print_names(root, opts, false, Some(names), Some(privates))
}

/// [`print_mangled_with`] and the mappings for source-map generation.
pub fn print_mangled_with_mappings(
    root: &N,
    names: &Names,
    privates: &HashMap<String, String>,
    opts: &OutputOptions,
) -> (String, Vec<Mapping>) {
    print_names_with_mappings(root, opts, false, Some(names), Some(privates))
}

/// A source-map point in generated and original UTF-16 coordinates (zero-based lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub generated_line: u32,
    pub generated_column: u32,
    /// Source file key from the token's parse options.
    pub source: Option<String>,
    pub original_line: Option<u32>,
    pub original_column: Option<u32>,
    pub name: Option<String>,
}

/// One print that serves both of the name mangler's uses (terser prints twice: the
/// character frequency reads `print_to_string()` of the tree with its original names, and
/// the output is printed again with the new ones). [`print_template`] prints with the
/// original names and records where each symbol node of a definition landed;
/// [`Template::finish`] puts the new names in. It is only made when the two prints are
/// known to differ in nothing but those names (and in what the frequency does not count):
///
/// - the format options are the defaults but for `comments`, `shebang`, `preamble`,
///   `wrap_iife` and `wrap_func_args` (parentheses only), so the frequency print, which uses
///   the defaults, has the same text;
/// - no comment, shebang or preamble was printed (the frequency print has none);
/// - every recorded name is an unquoted ASCII identifier, as the new names are: the printer
///   only looks at whether the character before or after a token is an identifier character;
/// - an import or export name map, whose `foreign as local` form depends on the local's
///   final name, has plain ASCII names on both sides; its text is rebuilt in `finish`.
///
/// Anything else gives `None` and the caller prints twice as before.
pub struct Template {
    buf: String,
    events: Vec<Ev>,
}

enum Ev {
    /// A symbol's name at `at..at + len`.
    Sym { at: u32, len: u32, def: u32 },
    /// A name map at `at..at + len`.
    Map {
        at: u32,
        len: u32,
        def: u32,
        import: bool,
        foreign: Box<str>,
    },
}

fn template_options(o: &OutputOptions) -> bool {
    let d = OutputOptions::default();
    // `indent_level`, `indent_start` and `width` are only read with `beautify`.
    o.ascii_only == d.ascii_only
        && !o.beautify
        && o.braces == d.braces
        && o.ecma == d.ecma
        && o.ie8 == d.ie8
        && o.inline_script == d.inline_script
        && o.keep_numbers == d.keep_numbers
        && o.keep_quoted_props == d.keep_quoted_props
        && o.max_line_len.is_none()
        && !o.preserve_annotations
        && o.quote_keys == d.quote_keys
        && o.quote_style == d.quote_style
        && o.safari10 == d.safari10
        && o.semicolons
        && o.shorthand == d.shorthand
        && o.webkit == d.webkit
}

fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

fn key_source_name(key: &Key) -> Option<&str> {
    match key {
        Key::Static { name, .. } | Key::Private(name) => Some(name),
        Key::Computed(expr) => match &expr.data {
            Data::Symbol { name, .. } => Some(name),
            _ => None,
        },
    }
}

/// The text of a name map as `print_name_map` prints it without `beautify`, for unquoted
/// ASCII names: `foreign as local` (import) or `local as foreign` (export) when they
/// differ, with the spaces `print` puts between two identifier characters.
fn name_map_text(out: &mut String, import: bool, foreign: &str, local: &str) {
    if foreign == local {
        out.push_str(local);
        return;
    }
    let (first, second) = if import {
        (foreign, local)
    } else {
        (local, foreign)
    };
    out.push_str(first);
    if first.chars().last().is_some_and(ident_unit) {
        out.push(' ');
    }
    out.push_str("as");
    if second
        .chars()
        .next()
        .is_some_and(|c| ident_char(c) || c == '\\')
    {
        out.push(' ');
    }
    out.push_str(second);
}

/// Room for the print of `root` when it is a whole program: about the length of its source
/// (the position of its last token), so that the output does not grow by copies. Minified
/// output is shorter; a longer one grows as before.
fn source_len(root: &N) -> usize {
    match (&root.data, &root.end) {
        (Data::Toplevel { .. }, Some(end)) => end.pos as usize,
        _ => 0,
    }
}

/// See [`Template`]. `defs` is each symbol node's definition (by `Rc::as_ptr`), as
/// [`Names::from_defs`] takes it.
pub fn print_template(
    root: &N,
    opts: &OutputOptions,
    defs: &FxMap<usize, u32>,
) -> Option<Template> {
    if !template_options(opts) || !matches!(root.data, Data::Toplevel { .. }) {
        return None;
    }
    let run = |with_lists: bool| {
        let mut out = Out::new(opts.clone(), false, false);
        out.no_comments &= !with_lists;
        out.buf.reserve(source_len(root));
        // At most one event per symbol node.
        out.events.reserve(defs.len());
        out.tmpl = Some(defs);
        out.print_node(root, false);
        out
    };
    let mut out = run(false);
    #[cfg(debug_assertions)]
    if out.no_comments && !out.redo {
        let slow = run(true);
        assert!(
            slow.buf == out.buf && slow.tmpl_abort == out.tmpl_abort,
            "print: leaving the comment lists alone changed the output"
        );
    }
    if out.redo {
        out = run(true);
    }
    if out.tmpl_abort || out.buf.len() > u32::MAX as usize {
        return None;
    }
    let events = std::mem::take(&mut out.events);
    Some(Template {
        buf: out.get(),
        events,
    })
}

impl Template {
    /// The print with the original names: what terser's `compute_char_frequency` reads.
    pub fn text(&self) -> &str {
        &self.buf
    }

    /// The print with the new names: `strs` is each definition's new name, empty for one
    /// that keeps its name (as in [`Names::from_defs`]).
    pub fn finish(self, strs: &[String]) -> String {
        let new_name = |def: u32| strs.get(def as usize).filter(|s| !s.is_empty());
        let mut out = String::with_capacity(self.buf.len());
        let mut copied = 0usize;
        for ev in &self.events {
            match ev {
                Ev::Sym { at, len, def } => {
                    if let Some(name) = new_name(*def) {
                        out.push_str(&self.buf[copied..*at as usize]);
                        out.push_str(name);
                        copied = (*at + *len) as usize;
                    }
                }
                Ev::Map {
                    at,
                    len,
                    def,
                    import,
                    foreign,
                } => {
                    if let Some(name) = new_name(*def) {
                        out.push_str(&self.buf[copied..*at as usize]);
                        name_map_text(&mut out, *import, foreign, name);
                        copied = (*at + *len) as usize;
                    }
                }
            }
        }
        out.push_str(&self.buf[copied..]);
        out
    }
}

struct Out<'a> {
    opts: OutputOptions,
    collect_mappings: bool,
    pending_mapping: Vec<PendingMapping>,
    recorded_mappings: Vec<RecordedMapping>,
    names: Option<&'a Names>,
    /// [`print_template`]: each symbol node's definition; the names printed are the
    /// original ones and `events` records where.
    tmpl: Option<&'a FxMap<usize, u32>>,
    events: Vec<Ev>,
    /// Something was printed that a template cannot stand for.
    tmpl_abort: bool,
    /// Inside a name map that records one event for its whole text.
    tmpl_in_map: bool,
    privates: Option<&'a HashMap<String, String>>,
    /// `OutputStream()` without options: no comments, no shebang.
    readonly: bool,
    /// [`with_comment_counts`]: no token holds a comment that `comment_filter` keeps, and
    /// the comment lists are not looked at.
    no_comments: bool,
    /// A print with `no_comments` met a case that the lists decide: print again with them.
    redo: bool,
    buf: String,
    /// `last`: the byte range in `buf` of the string last printed.
    last: (usize, usize),
    /// Whether `current_col` is read: `beautify`, `max_line_len` or no `semicolons`.
    track_col: bool,
    /// Reused for the text of strings and numbers.
    scratch: String,
    might_need_semicolon: bool,
    might_need_space: bool,
    need_space: bool,
    need_newline_indented: bool,
    /// `might_add_newline`: a byte offset into `buf`, 0 for none.
    might_add_newline: usize,
    /// `newline_insert`: a byte offset into `buf`.
    newline_insert: Option<usize>,
    indentation: f64,
    /// `current_col`, in UTF-16 units.
    current_col: usize,
    has_parens: bool,
    in_directive: bool,
    printed_lists: IdBits,
    printed_comments: IdBits,
    /// Scope node whose body is inside `use asm`, if any.
    use_asm: Option<usize>,
    active_scope: Option<usize>,
    stack: Vec<&'a N>,
}

struct PendingMapping {
    source: String,
    original_line: u32,
    original_column: u32,
    name: Option<String>,
}

struct RecordedMapping {
    generated_offset: usize,
    source: String,
    original_line: u32,
    original_column: u32,
    name: Option<String>,
}

impl<'a> Out<'a> {
    fn new(opts: OutputOptions, readonly: bool, collect_mappings: bool) -> Self {
        Self {
            track_col: collect_mappings
                || opts.beautify
                || opts.max_line_len.is_some()
                || !opts.semicolons,
            collect_mappings,
            pending_mapping: Vec::new(),
            recorded_mappings: Vec::new(),
            no_comments: !readonly && prints_no_comment(&opts),
            redo: false,
            opts,
            names: None,
            privates: None,
            tmpl: None,
            events: Vec::new(),
            tmpl_abort: false,
            tmpl_in_map: false,
            readonly,
            buf: String::new(),
            last: (0, 0),
            scratch: String::new(),
            might_need_semicolon: false,
            might_need_space: false,
            need_space: false,
            need_newline_indented: false,
            might_add_newline: 0,
            newline_insert: None,
            indentation: 0.0,
            current_col: 0,
            has_parens: false,
            in_directive: false,
            printed_lists: IdBits::default(),
            printed_comments: IdBits::default(),
            use_asm: None,
            active_scope: None,
            stack: Vec::new(),
        }
    }

    #[inline]
    fn parent(&self, n: usize) -> Option<&'a N> {
        self.stack.len().checked_sub(2 + n).map(|i| self.stack[i])
    }

    /// `last`.
    #[inline]
    fn last_str(&self) -> &str {
        &self.buf[self.last.0..self.last.1]
    }

    /// The name a symbol node prints with.
    #[inline]
    fn mapped_name(&self, node: &N, original: &'a str) -> &'a str {
        match self.names {
            Some(names) => names.get(Rc::as_ptr(node) as usize).unwrap_or(original),
            None => original,
        }
    }

    #[inline]
    fn mapped_private(&self, name: &'a str) -> &'a str {
        match self.privates {
            Some(p) => p.get(name).map(String::as_str).unwrap_or(name),
            None => name,
        }
    }

    fn print_node(&mut self, node: &'a N, force: bool) {
        self.stack.push(node);
        let ptr = Rc::as_ptr(node) as usize;
        let is_scope = matches!(
            node.data,
            Data::Toplevel { .. }
                | Data::Func { .. }
                | Data::Class { .. }
                | Data::StaticBlock { .. }
        );
        let prev_scope = self.active_scope;
        if is_scope {
            self.active_scope = Some(ptr);
        }
        let parens = force || needs_parens(self, node);
        if parens {
            self.print("(");
            self.emit(node);
            self.print(")");
        } else {
            self.emit(node);
        }
        if self.use_asm == Some(ptr) {
            self.use_asm = None;
        }
        if is_scope {
            self.active_scope = prev_scope;
        }
        self.stack.pop();
    }

    fn emit(&mut self, node: &'a N) {
        let was_directive = self.in_directive;
        if matches!(node.data, Data::Directive { .. }) {
            // keep
        }
        if !self.no_comments || self.buf.is_empty() {
            self.prepend_comments(node);
        }
        self.add_node_mapping(node);
        self.codegen(node);
        if !self.no_comments {
            self.append_comments(node);
        }
        let _ = was_directive;
    }

    fn codegen(&mut self, node: &'a N) {
        match &node.data {
            Data::Toplevel { body } => {
                self.display_body(body, true, true);
                self.print("");
            }
            Data::Directive {
                value,
                quote,
                units,
            } => {
                if value == "use asm" && self.use_asm.is_none() {
                    self.use_asm = self.active_scope;
                }
                self.print_js(value, units.as_deref(), Some(*quote), false);
                self.semicolon();
            }
            Data::Simple { body } => {
                let escape = self.in_directive;
                if let Data::String {
                    value,
                    quote,
                    units,
                } = &body.data
                {
                    self.add_node_mapping(body);
                    self.print_js(value, units.as_deref(), Some(*quote), escape);
                } else {
                    self.print_node(body, false);
                }
                self.semicolon();
            }
            Data::Empty => self.semicolon(),
            Data::Block { body } => self.print_braced(node, body, false),
            Data::Labeled { label, body } => {
                self.print_node(label, false);
                self.colon();
                self.print_node(body, false);
            }
            Data::Debugger => {
                self.print("debugger");
                self.semicolon();
            }
            Data::Do { body, cond } => {
                self.print("do");
                self.space();
                self.make_block(body);
                self.space();
                self.print("while");
                self.space();
                self.print("(");
                self.print_node(cond, false);
                self.print(")");
                self.semicolon();
            }
            Data::While { cond, body } => {
                self.print("while");
                self.space();
                self.print("(");
                self.print_node(cond, false);
                self.print(")");
                self.space();
                self.print_body_stmt(body);
            }
            Data::For {
                init,
                cond,
                step,
                body,
            } => {
                self.print("for");
                self.space();
                self.print("(");
                if let Some(init) = init {
                    if is_defs(init) {
                        self.print_node(init, false);
                    } else {
                        let force = contains_in(init);
                        self.print_node(init, force);
                    }
                    self.print(";");
                    self.space();
                } else {
                    self.print(";");
                }
                if let Some(cond) = cond {
                    self.print_node(cond, false);
                    self.print(";");
                    self.space();
                } else {
                    self.print(";");
                }
                if let Some(step) = step {
                    self.print_node(step, false);
                }
                self.print(")");
                self.space();
                self.print_body_stmt(body);
            }
            Data::ForIn { init, object, body }
            | Data::ForOf {
                init, object, body, ..
            } => {
                let await_ = matches!(&node.data, Data::ForOf { await_: true, .. });
                let kw = if matches!(node.data, Data::ForOf { .. }) {
                    "of"
                } else {
                    "in"
                };
                self.print("for");
                if await_ {
                    self.space();
                    self.print("await");
                }
                self.space();
                self.print("(");
                self.print_node(init, false);
                self.space();
                self.print(kw);
                self.space();
                self.print_node(object, false);
                self.print(")");
                self.space();
                self.print_body_stmt(body);
            }
            Data::With { expr, body } => {
                self.print("with");
                self.space();
                self.print("(");
                self.print_node(expr, false);
                self.print(")");
                self.space();
                self.print_body_stmt(body);
            }
            Data::If { cond, body, alt } => {
                self.print("if");
                self.space();
                self.print("(");
                self.print_node(cond, false);
                self.print(")");
                self.space();
                if let Some(alt) = alt {
                    self.make_then(body);
                    self.space();
                    self.print("else");
                    self.space();
                    if matches!(alt.data, Data::If { .. }) {
                        self.print_node(alt, false);
                    } else {
                        self.print_maybe_braced(alt);
                    }
                } else {
                    self.print_body_stmt(body);
                }
            }
            Data::Switch { expr, body } => {
                self.print("switch");
                self.space();
                self.print("(");
                self.print_node(expr, false);
                self.print(")");
                self.space();
                if body.is_empty() {
                    self.print_braced_empty(node);
                } else {
                    let last = body.len() - 1;
                    self.with_block(|out| {
                        for (i, branch) in body.iter().enumerate() {
                            out.indent(true);
                            out.print_node(branch, false);
                            let has_body = match &branch.data {
                                Data::Case { body, .. } | Data::Default { body } => {
                                    !body.is_empty()
                                }
                                _ => false,
                            };
                            if i < last && has_body {
                                out.newline();
                            }
                        }
                    });
                }
            }
            Data::Case { expr, body } => {
                self.print("case");
                self.space();
                self.print_node(expr, false);
                self.print(":");
                self.print_switch_body(body);
            }
            Data::Default { body } => {
                self.print("default:");
                self.print_switch_body(body);
            }
            Data::Try {
                body,
                catch,
                finally,
            } => {
                self.print("try");
                self.space();
                self.print_node(body, false);
                if let Some(c) = catch {
                    self.space();
                    self.print_node(c, false);
                }
                if let Some(f) = finally {
                    self.space();
                    self.print_node(f, false);
                }
            }
            Data::Catch { arg, body } => {
                self.print("catch");
                if let Some(arg) = arg {
                    self.space();
                    self.print("(");
                    self.print_node(arg, false);
                    self.print(")");
                }
                self.space();
                self.print_braced_block(node, body);
            }
            Data::Finally { body } => {
                self.print("finally");
                self.space();
                self.print_braced_block(node, body);
            }
            Data::Defs { kind, defs, await_ } => {
                let kw = match kind {
                    DefKind::Var => "var",
                    DefKind::Let => "let",
                    DefKind::Const => "const",
                    DefKind::Using => {
                        if *await_ {
                            "await using"
                        } else {
                            "using"
                        }
                    }
                };
                self.print(kw);
                self.space();
                for (i, def) in defs.iter().enumerate() {
                    if i > 0 {
                        self.comma();
                    }
                    self.print_node(def, false);
                }
                let in_for_init = self.parent(0).is_some_and(|p| match &p.data {
                    Data::For {
                        init: Some(init), ..
                    }
                    | Data::ForIn { init, .. }
                    | Data::ForOf { init, .. } => Rc::ptr_eq(init, node),
                    _ => false,
                });
                if !in_for_init {
                    self.semicolon();
                }
            }
            Data::VarDef { name, value } => {
                self.print_node(name, false);
                if let Some(value) = value {
                    self.space();
                    self.print("=");
                    self.space();
                    let noin = self.parent(1).is_some_and(|p| {
                        matches!(
                            p.data,
                            Data::For { .. } | Data::ForIn { .. } | Data::ForOf { .. }
                        )
                    });
                    self.print_node(value, noin && contains_in(value));
                }
            }
            Data::Func { kind, .. } => {
                if *kind == FuncKind::Arrow {
                    self.print_arrow(node);
                } else {
                    // Methods pass `nokeyword` into `print_func` directly. Nested
                    // declarations inside a method still need the keyword.
                    let nokeyword = *kind == FuncKind::Accessor;
                    self.print_func(node, nokeyword);
                }
            }
            Data::Class {
                name,
                extends,
                props,
                ..
            } => {
                self.print("class");
                self.space();
                if let Some(name) = name {
                    self.print_node(name, false);
                    self.space();
                }
                if let Some(ext) = extends {
                    let parens = !matches!(
                        ext.data,
                        Data::Symbol { .. }
                            | Data::Dot { .. }
                            | Data::Sub { .. }
                            | Data::Class { stmt: false, .. }
                            | Data::Func {
                                kind: FuncKind::Expr,
                                ..
                            }
                    );
                    self.print("extends");
                    if parens {
                        self.print("(");
                    } else {
                        self.space();
                    }
                    self.print_node(ext, false);
                    if parens {
                        self.print(")");
                    } else {
                        self.space();
                    }
                }
                if props.is_empty() {
                    self.print("{}");
                } else {
                    self.with_block(|out| {
                        for (i, prop) in props.iter().enumerate() {
                            if i > 0 {
                                out.newline();
                            }
                            out.indent(false);
                            out.print_node(prop, false);
                        }
                        out.newline();
                    });
                }
            }
            Data::Return { value } => {
                self.print("return");
                self.print_exit_value(value.as_ref());
                self.semicolon();
            }
            Data::Throw { value } => {
                self.print("throw");
                self.print_exit_value(Some(value));
                self.semicolon();
            }
            Data::Break { label } | Data::Continue { label } => {
                let kw = if matches!(node.data, Data::Break { .. }) {
                    "break"
                } else {
                    "continue"
                };
                self.print(kw);
                if let Some(label) = label {
                    self.space();
                    self.print_node(label, false);
                }
                self.semicolon();
            }
            Data::Import {
                imported_name,
                imported_names,
                module_name,
                attributes,
            } => {
                self.print("import");
                self.space();
                if let Some(n) = imported_name {
                    self.print_node(n, false);
                }
                if imported_name.is_some() && imported_names.is_some() {
                    self.print(",");
                    self.space();
                }
                if let Some(names) = imported_names {
                    self.print_import_names(names);
                }
                if imported_name.is_some() || imported_names.is_some() {
                    self.space();
                    self.print("from");
                    self.space();
                }
                self.print_node(module_name, false);
                if let Some(attr) = attributes {
                    self.print("with");
                    self.print_node(attr, false);
                }
                self.semicolon();
            }
            Data::Export {
                is_default,
                names,
                value,
                definition,
                module_name,
                attributes,
            } => {
                self.print("export");
                self.space();
                if *is_default {
                    self.print("default");
                    self.space();
                }
                if let Some(names) = names {
                    self.print_export_names(names);
                } else if let Some(value) = value {
                    self.print_node(value, false);
                } else if let Some(def) = definition {
                    self.print_node(def, false);
                    if is_defs(def) {
                        if let Some(attr) = attributes {
                            self.print("with");
                            self.print_node(attr, false);
                        }
                        return;
                    }
                }
                if let Some(m) = module_name {
                    self.space();
                    self.print("from");
                    self.space();
                    self.print_node(m, false);
                }
                if let Some(attr) = attributes {
                    self.print("with");
                    self.print_node(attr, false);
                }
                let semi = value.as_ref().is_some_and(|v| {
                    !matches!(
                        v.data,
                        Data::Func {
                            kind: FuncKind::Decl | FuncKind::Expr,
                            ..
                        } | Data::Class { .. }
                    )
                }) || module_name.is_some()
                    || names.is_some();
                if semi {
                    self.semicolon();
                }
            }
            Data::NameMap { foreign, name } => self.print_name_map(node, foreign, name),
            Data::Symbol { name, quote, kind } => {
                let shown = if *kind == SymKind::Private {
                    self.mapped_private(name)
                } else {
                    self.mapped_name(node, name)
                };
                if let Some(q) = quote {
                    self.print_string(shown, Some(*q), false);
                } else {
                    if *kind == SymKind::Private {
                        self.print("#");
                    }
                    self.print_name(shown);
                }
                if let Some(defs) = self.tmpl {
                    if let Some(&def) = defs.get(&(Rc::as_ptr(node) as usize)) {
                        if quote.is_some()
                            || *kind == SymKind::Private
                            || !plain_name(name)
                            || self.last_str() != name.as_str()
                        {
                            self.tmpl_abort = true;
                        } else if !self.tmpl_in_map {
                            self.events.push(Ev::Sym {
                                at: self.last.0 as u32,
                                len: name.len() as u32,
                                def,
                            });
                        }
                    }
                }
            }
            Data::This => self.print("this"),
            Data::Super => self.print("super"),
            Data::NewTarget => self.print("new.target"),
            Data::Null => self.print("null"),
            Data::True => self.print("true"),
            Data::False => self.print("false"),
            Data::Infinity => self.print("Infinity"),
            Data::Number { value, raw } => {
                if (self.opts.keep_numbers || self.use_asm.is_some()) && !raw.is_empty() {
                    self.print(raw);
                } else if *value >= 0.0 && *value < 1000.0 && value.fract() == 0.0 {
                    // `make_num`: the decimal digits are the shortest candidate.
                    const DIGITS: &[u8; 10] = b"0123456789";
                    let n = *value as usize;
                    let d = [DIGITS[n / 100], DIGITS[n / 10 % 10], DIGITS[n % 10]];
                    let skip = if n >= 100 {
                        0
                    } else if n >= 10 {
                        1
                    } else {
                        2
                    };
                    self.print(std::str::from_utf8(&d[skip..]).unwrap_or("0"));
                } else {
                    self.print(&make_num(*value));
                }
            }
            Data::BigInt { value } => {
                // `keep_numbers` prints `raw` in terser; the port keeps no BigInt raw.
                self.print(&format!("{value}n"));
            }
            Data::String {
                value,
                quote,
                units,
            } => self.print_js(value, units.as_deref(), Some(*quote), self.in_directive),
            Data::RegExp { source, flags } => self.print_regexp(node, source, flags),
            Data::Array { elements } => {
                self.print("[");
                let len = elements.len();
                if len > 0 {
                    self.space();
                }
                for (i, el) in elements.iter().enumerate() {
                    if i > 0 {
                        self.comma();
                    }
                    self.print_node(el, false);
                    if i + 1 == len && matches!(el.data, Data::Hole) {
                        self.comma();
                    }
                }
                if len > 0 {
                    self.space();
                }
                self.print("]");
            }
            Data::Hole => {}
            Data::Object { props } => {
                if props.is_empty() {
                    self.print_braced_empty(node);
                } else {
                    self.with_block(|out| {
                        for (i, prop) in props.iter().enumerate() {
                            if i > 0 {
                                out.print(",");
                                out.newline();
                            }
                            out.indent(false);
                            out.print_node(prop, false);
                        }
                        out.newline();
                    });
                }
            }
            Data::Prop {
                method,
                key,
                value,
                static_,
                private,
                generator,
                async_,
            } => {
                self.print_prop(
                    node, *method, key, value, *static_, *private, *generator, *async_,
                );
            }
            Data::Field {
                key,
                value,
                static_,
                private,
            } => {
                if *static_ {
                    self.print("static");
                    self.space();
                }
                match key {
                    Key::Private(name) | Key::Static { name, .. } if *private => {
                        self.print("#");
                        self.print_prop_name(self.mapped_private(name), None);
                    }
                    Key::Static { name, quote } => {
                        self.print_prop_name(name, *quote);
                    }
                    Key::Computed(expr) => {
                        self.print("[");
                        self.print_node(expr, false);
                        self.print("]");
                    }
                    Key::Private(name) => {
                        self.print("#");
                        self.print_prop_name(self.mapped_private(name), None);
                    }
                }
                if let Some(value) = value {
                    self.print("=");
                    self.print_node(value, false);
                }
                self.semicolon();
            }
            Data::StaticBlock { body } => {
                self.print("static");
                self.space();
                self.print_braced(node, body, false);
            }
            Data::Spread { expr } => {
                self.print("...");
                self.print_node(expr, false);
            }
            Data::Destructuring { array, names } => {
                self.print(if *array { "[" } else { "{" });
                let len = names.len();
                for (i, name) in names.iter().enumerate() {
                    if i > 0 {
                        self.comma();
                    }
                    self.print_node(name, false);
                    if i + 1 == len && matches!(name.data, Data::Hole) {
                        self.comma();
                    }
                }
                self.print(if *array { "]" } else { "}" });
            }
            Data::Seq { exprs } => {
                for (i, e) in exprs.iter().enumerate() {
                    if i > 0 {
                        self.comma();
                        if self.should_break() {
                            self.newline();
                            self.indent(false);
                        }
                    }
                    self.print_node(e, false);
                }
            }
            Data::Dot {
                expr,
                prop,
                optional,
                private,
                ..
            } => {
                self.print_node(expr, false);
                if *private {
                    if *optional {
                        self.print("?");
                    }
                    self.print(".#");
                    if let Some(token) = node.end.as_ref() {
                        self.queue_mapping(token, token.source_name.as_deref());
                    }
                    self.print_name(self.mapped_private(prop));
                } else {
                    let computed = if is_reserved(prop) {
                        self.opts.ie8
                    } else {
                        !is_identifier_string(prop, self.opts.ecma >= 2015.0 && !self.opts.safari10)
                    };
                    if *optional {
                        self.print("?.");
                    }
                    if computed {
                        self.print("[");
                        if let Some(token) = node.end.as_ref() {
                            self.queue_mapping(token, token.source_name.as_deref());
                        }
                        self.print_string(prop, None, false);
                        self.print("]");
                    } else {
                        if let Data::Number { value, .. } = &expr.data {
                            if *value >= 0.0 && !self.last_num_dot() {
                                self.print(".");
                            }
                        }
                        if !*optional {
                            self.print(".");
                        }
                        if let Some(token) = node.end.as_ref() {
                            self.queue_mapping(token, token.source_name.as_deref());
                        }
                        self.print_name(prop);
                    }
                }
            }
            Data::Sub {
                expr,
                prop,
                optional,
            } => {
                self.print_node(expr, false);
                if *optional {
                    self.print("?.");
                }
                self.print("[");
                self.print_node(prop, false);
                self.print("]");
            }
            Data::Chain { expr } => self.print_node(expr, false),
            Data::Call {
                expr,
                args,
                optional,
                is_new,
            } => {
                if *is_new {
                    self.print("new");
                    self.space();
                }
                self.print_node(expr, false);
                if *is_new && args.is_empty() {
                    return;
                }
                if matches!(&expr.data, Data::Call { .. } | Data::Func { .. }) {
                    if let Some(token) = node.start.as_ref() {
                        self.queue_mapping(token, token.source_name.as_deref());
                    }
                }
                if *optional {
                    self.print("?.");
                }
                self.print("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.comma();
                    }
                    self.print_node(arg, false);
                }
                self.print(")");
            }
            Data::Unary { op, expr, prefix } => {
                if *prefix {
                    if op == "--" && self.last_str().ends_with('!') {
                        self.print(" ");
                    }
                    self.print(op);
                    if op.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                        || (op.ends_with(['+', '-'])
                            && matches!(&expr.data, Data::Unary { op: inner, prefix: true, .. } if inner.starts_with(['+', '-'])))
                    {
                        self.space();
                    }
                    self.print_node(expr, false);
                } else {
                    self.print_node(expr, false);
                    self.print(op);
                }
            }
            Data::Binary { op, left, right } => {
                self.print_node(left, false);
                if op.starts_with('>') && self.last_str().ends_with("--") {
                    self.print(" ");
                } else {
                    self.space();
                }
                self.print(op);
                self.space();
                self.print_node(right, false);
            }
            Data::DefaultAssign { left, right } => {
                self.print_node(left, false);
                self.space();
                self.print("=");
                self.space();
                self.print_node(right, false);
            }
            Data::Assign {
                op, left, right, ..
            } => {
                self.print_node(left, false);
                if op.starts_with('>') && self.last_str().ends_with("--") {
                    self.print(" ");
                } else {
                    self.space();
                }
                self.print(op);
                self.space();
                self.print_node(right, false);
            }
            Data::Cond { cond, cons, alt } => {
                self.print_node(cond, false);
                self.space();
                self.print("?");
                self.space();
                self.print_node(cons, false);
                self.space();
                self.colon();
                self.print_node(alt, false);
            }
            Data::Await { expr } => {
                self.print("await");
                self.space();
                let parens = !matches!(
                    expr.data,
                    Data::Call { .. }
                        | Data::Symbol { .. }
                        | Data::Dot { .. }
                        | Data::Sub { .. }
                        | Data::Unary { .. }
                        | Data::Null
                        | Data::True
                        | Data::False
                        | Data::Infinity
                        | Data::Number { .. }
                        | Data::BigInt { .. }
                        | Data::String { .. }
                        | Data::RegExp { .. }
                        | Data::Await { .. }
                        | Data::Object { .. }
                );
                if parens {
                    self.print("(");
                }
                self.print_node(expr, false);
                if parens {
                    self.print(")");
                }
            }
            Data::Yield { expr, star } => {
                self.print(if *star { "yield*" } else { "yield" });
                if let Some(expr) = expr {
                    self.space();
                    self.print_node(expr, false);
                }
            }
            Data::Template { segments } => self.print_template(node, segments, false),
            Data::TaggedTemplate { tag, template } => {
                let paren = tag_needs_paren(tag);
                if paren {
                    self.print("(");
                }
                self.print_node(tag, false);
                if paren {
                    self.print(")");
                }
                self.print_node(template, false);
            }
            Data::ImportMeta => self.print("import.meta"),
            Data::PrivateIn { key, value } => {
                self.print_node(key, false);
                self.space();
                self.print("in");
                self.space();
                self.print_node(value, false);
            }
        }
    }

    fn print_exit_value(&mut self, value: Option<&'a N>) {
        let Some(value) = value else { return };
        self.space();
        let pending = if self.no_comments {
            // `prepend_comments` on the statement marks the value's list as printed, unless
            // the statement has no token: then the marks of the nodes before it decide.
            if self.stack.last().is_some_and(|stmt| stmt.start.is_none())
                && value
                    .start
                    .as_ref()
                    .is_some_and(|t| !t.comments_before.is_empty())
            {
                self.redo = true;
            }
            false
        } else {
            value.start.as_ref().is_some_and(|t| {
                !self.printed_lists.contains(&t.comments_id) && !t.comments_before.is_empty()
            })
        };
        if pending {
            self.print("(");
            self.print_node(value, false);
            self.print(")");
        } else {
            self.print_node(value, false);
        }
    }

    fn print_arrow(&mut self, node: &'a N) {
        let Data::Func {
            name: _,
            args,
            body,
            async_,
            ..
        } = &node.data
        else {
            return;
        };
        // terser: a parent that is an `AST_Binary` but not an `AST_Assign` or `AST_DefaultAssign`
        // (both are separate nodes here), an `AST_Unary`, or an `AST_Call` (a `new` too) whose
        // callee this is.
        let needs = self.parent(0).is_some_and(|p| match &p.data {
            Data::Binary { .. } | Data::Unary { .. } => true,
            Data::Call { expr, .. } => Rc::ptr_eq(expr, node),
            _ => false,
        });
        if needs {
            self.print("(");
        }
        if *async_ {
            self.print("async");
            self.space();
        }
        if args.len() == 1 && matches!(args[0].data, Data::Symbol { .. }) {
            self.print_node(&args[0], false);
        } else {
            self.print("(");
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    self.comma();
                }
                self.print_node(arg, false);
            }
            self.print(")");
        }
        self.space();
        self.print("=>");
        self.space();
        if body.len() == 1 {
            if let Data::Return { value } = &body[0].data {
                match value {
                    None => self.print("{}"),
                    Some(ret) if left_is_object(ret) => {
                        self.print("(");
                        self.print_node(ret, false);
                        self.print(")");
                    }
                    Some(ret) => self.print_node(ret, false),
                }
            } else {
                self.print_braced(node, body, false);
            }
        } else {
            self.print_braced(node, body, false);
        }
        if needs {
            self.print(")");
        }
    }

    /// `AST_Lambda._do_print(output, nokeyword)`.
    fn print_func(&mut self, func: &'a N, nokeyword: bool) {
        let Data::Func {
            async_,
            generator,
            name,
            args,
            body,
            ..
        } = &func.data
        else {
            return;
        };
        let (async_, generator, name) = (*async_, *generator, name.as_ref());
        if !nokeyword {
            if async_ {
                self.print("async");
                self.space();
            }
            self.print("function");
            if generator {
                self.print("*");
            }
            if name.is_some() {
                self.space();
            }
        }
        if let Some(name) = name {
            if matches!(name.data, Data::Symbol { .. } | Data::This | Data::Super) || !nokeyword {
                if matches!(name.data, Data::Symbol { .. }) || !nokeyword {
                    self.print_node(name, false);
                }
            } else {
                self.print("[");
                self.print_node(name, false);
                self.print("]");
            }
        }
        self.print("(");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.comma();
            }
            self.print_node(arg, false);
        }
        self.print(")");
        self.space();
        self.print_braced(func, body, true);
    }

    fn print_prop(
        &mut self,
        node: &'a N,
        method: Option<MethodKind>,
        key: &'a Key,
        value: &'a N,
        static_: bool,
        private: bool,
        generator: bool,
        async_: bool,
    ) {
        let is_method = method.is_some()
            || matches!(
                value.data,
                Data::Func {
                    kind: FuncKind::Accessor,
                    ..
                }
            );
        if is_method {
            if static_ {
                self.print("static");
                self.space();
            }
            let ty = match method {
                Some(MethodKind::Get) => Some("get"),
                Some(MethodKind::Set) => Some("set"),
                Some(MethodKind::Method) | None => {
                    if generator && async_ {
                        Some("async*")
                    } else if generator {
                        Some("*")
                    } else if async_ {
                        Some("async")
                    } else {
                        None
                    }
                }
            };
            if let Some(ty) = ty {
                if ty != "*" {
                    self.print(ty);
                    self.space();
                } else {
                    self.print("*");
                }
            }
            if private {
                self.print("#");
            }
            match key {
                Key::Static { name, quote } => {
                    self.print_prop_name(name, *quote);
                }
                Key::Private(name) => {
                    self.print_prop_name(self.mapped_private(name), None);
                }
                Key::Computed(expr) => {
                    self.print("[");
                    self.print_node(expr, false);
                    self.print("]");
                }
            }
            if !matches!(key, Key::Computed(_)) {
                if let Some(token) = node.start.as_ref().and_then(|t| t.method_key.as_ref()) {
                    self.queue_mapping(token, token.source_name.as_deref());
                }
            }
            if let Data::Func { .. } = &value.data {
                self.print_func(value, true);
            } else {
                self.print_node(value, false);
            }
            return;
        }
        // AST_ObjectKeyVal
        if let (
            true,
            Key::Static {
                name: key_name,
                quote,
            },
        ) = (self.opts.shorthand, key)
        {
            let shown = |n: &'a N| match &n.data {
                Data::Symbol { name, .. } => Some(self.mapped_name(n, name)),
                _ => None,
            };
            if shown(value).is_some_and(|s| s == *key_name) && !is_reserved(key_name) {
                if !self.print_prop_name(key_name, *quote) {
                    self.colon();
                    self.print_node(value, false);
                }
                return;
            }
            if let Data::DefaultAssign { left, right } = &value.data {
                if shown(left).is_some_and(|s| s == *key_name) {
                    if !self.print_prop_name(key_name, *quote) {
                        self.colon();
                        self.print_node(left, false);
                    }
                    self.space();
                    self.print("=");
                    self.space();
                    self.print_node(right, false);
                    return;
                }
            }
        }
        match key {
            Key::Static { name, quote } => {
                self.print_prop_name(name, *quote);
            }
            Key::Private(name) => {
                self.print("#");
                self.print_name(self.mapped_private(name));
            }
            Key::Computed(expr) => {
                self.print("[");
                self.print_node(expr, false);
                self.print("]");
            }
        }
        self.colon();
        self.print_node(value, false);
    }

    /// `print_property_name`: returns whether the name can be a shorthand.
    fn print_prop_name(&mut self, key: &str, quote: Option<char>) -> bool {
        if self.opts.quote_keys {
            self.print_string(key, None, false);
            return false;
        }
        if let Some(num) = numeric_key(key) {
            if self.opts.keep_numbers {
                self.print(key);
            } else {
                self.print(&make_num(num));
            }
            return false;
        }
        let print_string = if is_reserved(key) {
            self.opts.ie8
        } else if self.opts.ecma < 2015.0 || self.opts.safari10 {
            !is_basic_identifier(key)
        } else {
            !is_identifier_string(key, true)
        };
        if print_string || (quote.is_some() && self.opts.keep_quoted_props) {
            self.print_string(key, quote, false);
            return false;
        }
        self.print_name(key);
        true
    }

    fn print_import_names(&mut self, names: &'a [N]) {
        if names.len() == 1 && is_star_name(&names[0], true) {
            self.print_node(&names[0], false);
            return;
        }
        self.print("{");
        for (i, name) in names.iter().enumerate() {
            self.space();
            self.print_node(name, false);
            if i + 1 < names.len() {
                self.print(",");
            }
        }
        self.space();
        self.print("}");
    }

    fn print_export_names(&mut self, names: &'a [N]) {
        if names.len() == 1 && is_star_name(&names[0], false) {
            self.print_node(&names[0], false);
            return;
        }
        self.print("{");
        for (i, name) in names.iter().enumerate() {
            self.space();
            self.print_node(name, false);
            if i + 1 < names.len() {
                self.print(",");
            }
        }
        self.space();
        self.print("}");
    }

    fn print_name_map(&mut self, node: &'a N, foreign: &'a N, name: &'a N) {
        let def = self
            .tmpl
            .and_then(|defs| defs.get(&(Rc::as_ptr(name) as usize)).copied());
        let Some(def) = def else {
            return self.print_name_map_inner(node, foreign, name);
        };
        // The local name may change: one event for the whole text, which `finish` rebuilds.
        let nested = std::mem::replace(&mut self.tmpl_in_map, true);
        self.print_name_map_inner(node, foreign, name);
        self.tmpl_in_map = nested;
        let is_import = self
            .parent(0)
            .is_some_and(|p| matches!(p.data, Data::Import { .. }));
        let (fname, fquote) = sym_info(foreign);
        let (nname, nquote) = sym_info(name);
        let mut expected = String::new();
        name_map_text(&mut expected, is_import, fname, nname);
        let plain = fquote.is_none()
            && nquote.is_none()
            && fname.is_ascii()
            && !fname.is_empty()
            && plain_name(nname);
        if nested || !plain || !self.buf.ends_with(expected.as_str()) {
            self.tmpl_abort = true;
            return;
        }
        let at = self.buf.len() - expected.len();
        self.events.push(Ev::Map {
            at: at as u32,
            len: expected.len() as u32,
            def,
            import: is_import,
            foreign: fname.into(),
        });
    }

    fn print_name_map_inner(&mut self, node: &'a N, foreign: &'a N, name: &'a N) {
        let _ = node;
        let is_import = self
            .parent(0)
            .is_some_and(|p| matches!(p.data, Data::Import { .. }));
        let (fname, fquote) = sym_info(foreign);
        let (nname, nquote) = sym_info(name);
        // terser compares the local's mangled name with the foreign name.
        let shown = self.mapped_name(name, nname);
        let mut differ = fname != shown;
        if !differ && fname == "*" && fquote.is_some() != nquote.is_some() {
            differ = true;
        }
        let foreign_is_name = fquote.is_none();
        if differ {
            if is_import {
                self.print_mapped(fname, fquote, foreign_is_name);
            } else if nquote.is_none() {
                self.print_node(name, false);
            } else {
                self.print_string(nname, nquote, false);
            }
            self.space();
            self.print("as");
            self.space();
            if is_import {
                self.print_node(name, false);
            } else {
                self.print_mapped(fname, fquote, foreign_is_name);
            }
        } else if nquote.is_none() {
            self.print_node(name, false);
        } else {
            self.print_string(nname, nquote, false);
        }
    }

    fn print_mapped(&mut self, name: &str, quote: Option<char>, is_name: bool) {
        if is_name {
            self.print(name);
        } else {
            self.print_string(name, quote, false);
        }
    }

    fn print_template(&mut self, node: &'a N, segments: &'a [ast::Seg], _tagged_parent: bool) {
        // `output.parent() instanceof AST_PrefixedTemplateString`: the tag is a child of it too.
        let tagged = self
            .parent(0)
            .is_some_and(|p| matches!(&p.data, Data::TaggedTemplate { .. }));
        self.print("`");
        for seg in segments {
            match seg {
                ast::Seg::Cooked { value, raw, units } => {
                    if tagged {
                        self.print(raw);
                    } else {
                        self.print_template_chars(value, units.as_deref());
                    }
                }
                ast::Seg::Expr(e) => {
                    self.print("${");
                    self.print_node(e, false);
                    self.print("}");
                }
            }
        }
        self.print("`");
    }

    fn print_template_chars(&mut self, s: &str, units: Option<&[u16]>) {
        let encoded = match units {
            Some(units) => encode_string(&self.opts, units, Some('`')),
            None => encode_string(&self.opts, &s.encode_utf16().collect::<Vec<_>>(), Some('`')),
        };
        let encoded = encoded.replace("${", "\\${");
        // `encoded.substr(1, encoded.length - 2)`
        let inner = &encoded[1..encoded.len() - 1];
        self.print(inner);
    }

    fn print_regexp(&mut self, node: &'a N, source: &str, flags: &str) {
        static SLASH_SCRIPT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        static STARTS_SCRIPT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let source = regexp_source_fix(source);
        let flags = sort_flags(flags);
        // Avoid printing the end of a script tag (the first one only: no `g` flag). The
        // regexps are only made for a source or an output they can match.
        let source = if source.contains('<') {
            let slash =
                SLASH_SCRIPT.get_or_init(|| regex::Regex::new(r"(?i)(<\s*/\s*script)").unwrap());
            slash
                .replacen(&source, 1, |c: &regex::Captures| {
                    c[1].replacen('/', "\\/", 1)
                })
                .into_owned()
        } else {
            source
        };
        if self.last_str().ends_with('<') {
            let starts =
                STARTS_SCRIPT.get_or_init(|| regex::Regex::new(r"(?i)^\s*script").unwrap());
            if starts.is_match(&source) {
                self.print(" ");
            }
        }
        let text = to_utf8(&self.opts, &format!("/{source}/{flags}"), false, true);
        self.print(&text);
        if self.parent(0).is_some_and(|p| match &p.data {
            Data::Binary { op, left, .. } => {
                op.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && Rc::ptr_eq(left, node)
            }
            _ => false,
        }) {
            self.print(" ");
        }
    }

    /// `AST_SwitchBranch._do_print_body`.
    fn print_switch_body(&mut self, body: &'a [N]) {
        self.newline();
        for stmt in body {
            self.indent(false);
            self.print_node(stmt, false);
            self.newline();
        }
    }

    /// `print_braced(self, output, allow_directives)`: `node` is the scope or block whose
    /// `end` token holds the comments of an empty body.
    fn print_braced(&mut self, node: &'a N, body: &'a [N], allow_directives: bool) {
        if body.is_empty() {
            self.print_braced_empty(node);
            return;
        }
        self.with_block(|out| {
            out.display_body(body, false, allow_directives);
            out.queue_end_mapping(node);
        });
    }

    /// `print_braced_empty`.
    fn print_braced_empty(&mut self, node: &'a N) {
        self.print("{");
        let col = self.next_indent();
        self.with_indent(col, |out| out.append_comments_tail(node, true));
        self.queue_end_mapping(node);
        self.print("}");
    }

    /// `AST_Catch` and `AST_Finally` are blocks in terser; the port keeps the body as a
    /// block node, printed without a `print` of its own.
    fn print_braced_block(&mut self, node: &'a N, block: &'a N) {
        match &block.data {
            Data::Block { body } => {
                if body.is_empty() {
                    self.print_braced_empty(node);
                } else {
                    self.with_block(|out| {
                        out.display_body(body, false, false);
                        out.queue_end_mapping(node);
                    });
                }
            }
            _ => self.print_node(block, false),
        }
    }

    fn display_body(&mut self, body: &'a [N], toplevel: bool, allow_directives: bool) {
        let last = body.len().saturating_sub(1);
        self.in_directive = allow_directives;
        for (i, stmt) in body.iter().enumerate() {
            if self.in_directive
                && !matches!(stmt.data, Data::Directive { .. } | Data::Empty)
                && !matches!(&stmt.data, Data::Simple { body } if matches!(body.data, Data::String { .. }))
            {
                self.in_directive = false;
            }
            if !matches!(stmt.data, Data::Empty) {
                self.indent(false);
                self.print_node(stmt, false);
                if !(i == last && toplevel) {
                    self.newline();
                    if toplevel {
                        self.newline();
                    }
                }
            }
            if self.in_directive
                && matches!(&stmt.data, Data::Simple { body } if matches!(body.data, Data::String { .. }))
            {
                self.in_directive = false;
            }
        }
        self.in_directive = false;
    }

    fn print_body_stmt(&mut self, body: &'a N) {
        self.print_maybe_braced(body);
    }

    /// `print_maybe_braced_body`.
    fn print_maybe_braced(&mut self, stat: &'a N) {
        if self.opts.braces {
            self.make_block(stat);
        } else if matches!(stat.data, Data::Empty) {
            self.force_semicolon();
        } else if (is_defs(stat)
            && !matches!(
                stat.data,
                Data::Defs {
                    kind: DefKind::Var,
                    ..
                }
            ))
            || matches!(stat.data, Data::Class { stmt: true, .. })
        {
            self.make_block(stat);
        } else {
            self.print_node(stat, false);
        }
    }

    fn make_then(&mut self, body: &'a N) {
        if self.opts.braces || (self.opts.ie8 && matches!(body.data, Data::Do { .. })) {
            self.make_block(body);
            return;
        }
        let mut b = body;
        loop {
            if let Data::If { alt, .. } = &b.data {
                if alt.is_none() {
                    self.make_block(body);
                    return;
                }
                b = alt.as_ref().unwrap();
            } else if let Some(inner) = statement_body(b) {
                b = inner;
            } else {
                break;
            }
        }
        self.print_maybe_braced(body);
    }

    fn make_block(&mut self, stmt: &'a N) {
        if matches!(stmt.data, Data::Empty) {
            self.print("{}");
        } else if matches!(stmt.data, Data::Block { .. }) {
            self.print_node(stmt, false);
        } else {
            self.with_block(|out| {
                out.indent(false);
                out.print_node(stmt, false);
                out.newline();
            });
        }
    }

    /* -----[ OutputStream ]----- */

    #[inline]
    fn print(&mut self, s: &str) {
        if self.need_newline_indented
            || self.need_space
            || self.might_need_semicolon
            || self.might_need_space
        {
            self.print_pending(s);
        } else {
            self.newline_insert = None;
            self.put(s);
        }
    }

    /// `print` with a newline, space or semicolon pending.
    fn print_pending(&mut self, s: &str) {
        let ch = first_unit(s);
        if self.need_newline_indented && ch.is_some() {
            self.need_newline_indented = false;
            if ch != Some('\n') {
                self.print("\n");
                self.indent(false);
            }
        }
        if self.need_space && ch.is_some() {
            self.need_space = false;
            if !ch.is_some_and(|c| js_space(c) || c == ';' || c == '}' || c == ')') {
                self.space();
            }
        }
        self.newline_insert = None;
        if !self.might_need_semicolon && !self.might_need_space {
            self.put(s);
            return;
        }
        let prev = last_unit(self.last_str());
        if self.might_need_semicolon {
            self.might_need_semicolon = false;
            let need = (prev == Some(':') && ch == Some('}'))
                || (ch.map_or(true, |c| c != ';' && c != '}') && prev != Some(';'));
            if need {
                if self.opts.semicolons || ch.is_some_and(|c| "([+*/-,.`".contains(c)) {
                    self.append(";");
                    self.current_col += 1;
                } else {
                    self.ensure_line_len();
                    if self.current_col > 0 {
                        self.append("\n");
                        self.current_col = 0;
                    }
                    if !s.is_empty() && s.chars().all(js_space) {
                        // No semicolon printed: it may still be needed later.
                        self.might_need_semicolon = true;
                    }
                }
                if !self.opts.beautify {
                    self.might_need_space = false;
                }
            }
        }
        if self.might_need_space {
            if let (Some(p), Some(c)) = (prev, ch) {
                if (ident_unit(p) && (ident_char(c) || c == '\\'))
                    || (c == '/' && c == p)
                    || ((c == '+' || c == '-') && self.last.1 - self.last.0 == 1 && p == c)
                {
                    self.append(" ");
                    self.current_col += 1;
                }
            }
            self.might_need_space = false;
        }
        self.put(s);
    }

    /// The tail of `print`: append `s` and make it `last`.
    #[inline]
    fn put(&mut self, s: &str) {
        self.flush_mapping();
        let start = self.buf.len();
        self.buf.push_str(s);
        self.last = (start, self.buf.len());
        self.has_parens = s.as_bytes().last() == Some(&b'(');
        if self.track_col {
            self.advance_col(s);
        }
    }

    fn advance_col(&mut self, s: &str) {
        if !s.as_bytes().contains(&b'\n') {
            self.current_col += if s.is_ascii() { s.len() } else { utf16_len(s) };
            return;
        }
        // `str.split(/\r?\n/)`: the first piece extends the column, the last starts one.
        let mut pieces = s.split('\n');
        let first = pieces.next().unwrap_or("");
        let mut rest = None;
        for piece in pieces {
            rest = Some(piece);
        }
        let first = if rest.is_some() {
            first.strip_suffix('\r').unwrap_or(first)
        } else {
            first
        };
        self.current_col += utf16_len(first);
        if let Some(last_piece) = rest {
            self.ensure_line_len();
            self.current_col = utf16_len(last_piece);
        }
    }

    fn append(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    /// Insert a newline at `at`, a position recorded between two prints.
    fn insert_newline(&mut self, at: usize) {
        self.buf.insert(at, '\n');
        for mapping in self.recorded_mappings.iter_mut().rev() {
            if mapping.generated_offset < at {
                break;
            }
            mapping.generated_offset += 1;
        }
        if at <= self.last.0 {
            self.last.0 += 1;
            self.last.1 += 1;
        } else {
            debug_assert!(at >= self.last.1);
        }
    }

    /// `ensure_line_len`, a no-op without `max_line_len`.
    fn ensure_line_len(&mut self) {
        let Some(max) = self.opts.max_line_len else {
            return;
        };
        if self.current_col as f64 > max && self.might_add_newline > 0 {
            let at = self.might_add_newline;
            self.insert_newline(at);
            self.current_col = utf16_len(&self.buf[at + 1..]);
        }
        self.might_add_newline = 0;
    }

    fn get(&mut self) -> String {
        self.flush_mapping();
        if self.might_add_newline > 0 {
            self.ensure_line_len();
        }
        std::mem::take(&mut self.buf)
    }

    fn add_node_mapping(&mut self, node: &N) {
        if !self.collect_mappings {
            return;
        }
        let Some(token) = node.start.as_ref() else {
            return;
        };
        match &node.data {
            Data::Block { .. }
                if matches!(self.parent(0).map(|p| &p.data), Some(Data::Try { .. })) => {}
            Data::Symbol { kind, .. } => {
                let token = if matches!(kind, SymKind::Method | SymKind::Private) {
                    node.end.as_ref().unwrap_or(token)
                } else {
                    token
                };
                self.queue_mapping(token, token.source_name.as_deref());
            }
            Data::Prop { method, key, .. } => {
                let name = token
                    .source_name
                    .as_deref()
                    .or_else(|| key_source_name(key));
                self.queue_mapping(token, if method.is_none() { name } else { None });
            }
            Data::Field { key, .. } => {
                let name = token
                    .source_name
                    .as_deref()
                    .or_else(|| key_source_name(key));
                self.queue_mapping(token, name);
            }
            Data::This => self.queue_mapping(token, Some("this")),
            Data::Super => self.queue_mapping(token, Some("super")),
            Data::Call { is_new: true, .. } => {
                self.queue_mapping(token, token.source_name.as_deref());
            }
            Data::Array { .. }
            | Data::Block { .. }
            | Data::Catch { .. }
            | Data::Class { .. }
            | Data::Directive { .. }
            | Data::Debugger
            | Data::Defs { .. }
            | Data::Finally { .. }
            | Data::Return { .. }
            | Data::Throw { .. }
            | Data::Break { .. }
            | Data::Continue { .. }
            | Data::Func { .. }
            | Data::Object { .. }
            | Data::Switch { .. }
            | Data::Case { .. }
            | Data::Default { .. }
            | Data::Try { .. }
            | Data::Do { .. }
            | Data::While { .. }
            | Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::With { .. }
            | Data::If { .. }
            | Data::Null
            | Data::True
            | Data::False
            | Data::Infinity
            | Data::Number { .. }
            | Data::BigInt { .. }
            | Data::String { .. }
            | Data::RegExp { .. }
            | Data::Template { .. }
            | Data::Hole => self.queue_mapping(token, token.source_name.as_deref()),
            _ => {}
        }
    }

    fn queue_mapping(&mut self, token: &Tok, name: Option<&str>) {
        if !self.collect_mappings || token.file.is_empty() || token.omit_mapping {
            return;
        }
        let name = name
            .filter(|name| is_basic_identifier(name))
            .map(str::to_owned);
        let mapping = PendingMapping {
            source: token.file.clone(),
            original_line: token.line.saturating_sub(1),
            original_column: token.col,
            name,
        };
        if let Some(previous) = self.pending_mapping.last_mut() {
            *previous = mapping;
        } else {
            self.pending_mapping.push(mapping);
        }
    }

    fn queue_end_mapping(&mut self, node: &N) {
        if let Some(token) = node.end.as_ref() {
            self.queue_mapping(token, None);
        }
    }

    fn flush_mapping(&mut self) {
        for mapping in self.pending_mapping.drain(..) {
            self.recorded_mappings.push(RecordedMapping {
                generated_offset: self.buf.len(),
                source: mapping.source,
                original_line: mapping.original_line,
                original_column: mapping.original_column,
                name: mapping.name,
            });
        }
    }

    fn mappings(&self, code: &str) -> Vec<Mapping> {
        let (mut start, mut generated_line, mut generated_column) = (0, 0, 0);
        self.recorded_mappings
            .iter()
            .map(|mapping| {
                let offset = mapping.generated_offset.min(code.len());
                for ch in code[start..offset].chars() {
                    if ch == '\n' {
                        generated_line += 1;
                        generated_column = 0;
                    } else {
                        generated_column += ch.len_utf16() as u32;
                    }
                }
                start = offset;
                Mapping {
                    generated_line,
                    generated_column,
                    source: Some(mapping.source.clone()),
                    original_line: Some(mapping.original_line),
                    original_column: Some(mapping.original_column),
                    name: mapping.name.clone(),
                }
            })
            .collect()
    }

    fn space(&mut self) {
        if self.opts.beautify {
            self.print(" ");
        } else {
            self.might_need_space = true;
        }
    }

    fn make_indent(&self, back: f64) -> String {
        let n = self.opts.indent_start + self.indentation - back * self.opts.indent_level;
        " ".repeat(if n > 0.0 { n as usize } else { 0 })
    }

    fn indent(&mut self, half: bool) {
        if self.opts.beautify {
            let s = self.make_indent(if half { 0.5 } else { 0.0 });
            self.print(&s);
        }
    }

    fn next_indent(&self) -> f64 {
        self.indentation + self.opts.indent_level
    }

    fn with_indent<R>(&mut self, col: f64, cont: impl FnOnce(&mut Self) -> R) -> R {
        if !self.opts.beautify {
            return cont(self);
        }
        let save = self.indentation;
        self.indentation = col;
        let ret = cont(self);
        self.indentation = save;
        ret
    }

    fn newline(&mut self) {
        if self.opts.beautify {
            match self.newline_insert {
                None => self.print("\n"),
                Some(at) => {
                    if self.buf.as_bytes().get(at) != Some(&b'\n') {
                        self.insert_newline(at);
                    }
                    self.newline_insert = Some(at + 1);
                }
            }
        } else if self.opts.max_line_len.is_some() {
            self.ensure_line_len();
            self.might_add_newline = self.buf.len();
        }
    }

    fn with_block<R>(&mut self, cont: impl FnOnce(&mut Self) -> R) -> R {
        self.print("{");
        self.newline();
        let col = self.next_indent();
        let ret = self.with_indent(col, cont);
        self.indent(false);
        self.print("}");
        ret
    }

    fn should_break(&self) -> bool {
        self.opts.width != 0.0
            && !self.opts.width.is_nan()
            && (self.current_col as f64 - self.indentation) >= self.opts.width
    }

    fn semicolon(&mut self) {
        if self.opts.beautify {
            self.print(";");
        } else {
            self.might_need_semicolon = true;
        }
    }

    fn force_semicolon(&mut self) {
        self.might_need_semicolon = false;
        self.print(";");
    }

    fn comma(&mut self) {
        self.print(",");
        self.space();
    }

    fn colon(&mut self) {
        self.print(":");
        self.space();
    }

    fn print_name(&mut self, name: &str) {
        if !self.opts.ascii_only {
            // `make_name` is `to_utf8`, which only escapes lone surrogates (never in a `str`).
            self.print(name);
            return;
        }
        let name = make_name(&self.opts, name);
        self.print(&name);
    }

    fn print_string(&mut self, s: &str, quote: Option<char>, escape_directive: bool) {
        self.print_js(s, None, quote, escape_directive);
    }

    fn print_js(
        &mut self,
        s: &str,
        units: Option<&[u16]>,
        quote: Option<char>,
        escape_directive: bool,
    ) {
        let mut encoded = std::mem::take(&mut self.scratch);
        encoded.clear();
        match units {
            Some(units) => encoded.push_str(&encode_string(&self.opts, units, quote)),
            None if self.opts.ascii_only => encoded.push_str(&encode_string(
                &self.opts,
                &s.encode_utf16().collect::<Vec<_>>(),
                quote,
            )),
            None => encode_str(&self.opts, s, quote, &mut encoded),
        }
        if escape_directive && !encoded.contains('\\') {
            if !self.expect_directive() {
                self.force_semicolon();
            }
            self.force_semicolon();
        }
        self.print(&encoded);
        self.scratch = encoded;
    }

    fn expect_directive(&self) -> bool {
        let b = self.buf.as_bytes();
        if b.is_empty() {
            return true;
        }
        let mut n = b.len();
        while n > 0 {
            let c = b[n - 1];
            if c == b' ' || c == b'\n' {
                n -= 1;
                continue;
            }
            return c == b';' || c == b'{';
        }
        true
    }

    fn last_num_dot(&self) -> bool {
        self.last_str()
            .chars()
            .any(|c| matches!(c, 'x' | 'X' | 'a'..='f' | 'A'..='F' | '.' | ')'))
    }

    /// `comment_filter`, with the `preserve_annotations` wrapper.
    fn comment_filter(&self, node: &N, c: &Comment) -> bool {
        if self.opts.preserve_annotations && has_annotation(&c.value) {
            return true;
        }
        match &self.opts.comments {
            Comments::None => false,
            Comments::Some => ast::is_some_comment(c.ty, &c.value),
            Comments::All => true,
            Comments::Regex(re) => c.ty != "comment5" && re.find(&c.value).is_some(),
            Comments::NodeCallback(callback) => c.ty != "comment5" && callback(node, c),
            Comments::Callback(callback) => c.ty != "comment5" && callback(c),
        }
    }

    /// `filter_comment`.
    fn filter_comment(&self, value: &str) -> String {
        let value = if self.opts.preserve_annotations {
            value.to_string()
        } else {
            strip_annotation(value)
        };
        if value.chars().all(js_space) {
            return String::new();
        }
        if !value.contains('<') {
            return value;
        }
        static SCRIPT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = SCRIPT.get_or_init(|| regex::Regex::new(r"(?i)(<\s*/\s*)(script)").unwrap());
        re.replacen(&value, 1, "<\\/$2").into_owned()
    }

    fn prepend_comments(&mut self, node: &'a N) {
        if self.readonly {
            return;
        }
        if self.no_comments && !self.buf.is_empty() {
            // Nothing to print; `print_exit_value` deals with the lists not being marked.
            #[cfg(debug_assertions)]
            self.check_no_comments(node);
            return;
        }
        let Some(start) = node.start.as_ref() else {
            return;
        };
        let list_id = start.comments_id;
        // There cannot be a newline between return/yield and its value.
        let keyword_value = exit_value(node).or_else(|| await_or_yield_expr(node));
        if start.comments_before.is_empty() && keyword_value.is_none() && !self.buf.is_empty() {
            // Nothing to print or to hoist; the list still counts as printed.
            self.printed_lists.insert(list_id);
            return;
        }
        let mut comments = if self.printed_lists.contains(&list_id) {
            if keyword_value.is_none() {
                return;
            }
            // `start.comments_before = []`
            Vec::new()
        } else {
            self.printed_lists.insert(list_id);
            start.comments_before.to_vec()
        };
        if let Some(val) = keyword_value {
            hoist_comments(val, &mut comments, &mut self.printed_lists);
        }
        if self.buf.is_empty() {
            if self.opts.shebang
                && comments
                    .first()
                    .is_some_and(|c| c.ty == "comment5" && !self.printed_comments.contains(&c.id))
            {
                let shebang = comments.remove(0);
                self.tmpl_abort = true;
                self.print(&format!("#!{}\n", shebang.value));
                self.indent(false);
            }
            if let Some(preamble) = self.opts.preamble.clone() {
                self.tmpl_abort = true;
                self.print(&preamble_text(&preamble));
            }
        }
        comments.retain(|c| self.comment_filter(node, c) && !self.printed_comments.contains(&c.id));
        if comments.is_empty() {
            return;
        }
        self.tmpl_abort = true;
        let mut last_nlb = has_nlb(&self.buf);
        for (i, c) in comments.iter().enumerate() {
            self.printed_comments.insert(c.id);
            if !last_nlb {
                if c.nlb {
                    self.print("\n");
                    self.indent(false);
                    last_nlb = true;
                } else if i > 0 {
                    self.space();
                }
            }
            if matches!(c.ty, "comment1" | "comment3" | "comment4") {
                let value = self.filter_comment(&c.value);
                if !value.is_empty() {
                    self.print(&format!("//{value}\n"));
                    self.indent(false);
                }
                last_nlb = true;
            } else if c.ty == "comment2" {
                let value = self.filter_comment(&c.value);
                if !value.is_empty() {
                    self.print(&format!("/*{value}*/"));
                }
                last_nlb = false;
            }
        }
        if !last_nlb {
            if start.nlb {
                self.print("\n");
                self.indent(false);
            } else {
                self.space();
            }
        }
    }

    /// [`with_comment_counts`] holds for `node`.
    #[cfg(debug_assertions)]
    fn check_no_comments(&self, node: &N) {
        for t in [&node.start, &node.end].into_iter().flatten() {
            let kept = t
                .comments_before
                .iter()
                .chain(t.comments_after.iter())
                .any(|c| self.comment_filter(node, c));
            assert!(
                !kept,
                "with_comment_counts: a token holds a comment that the print keeps"
            );
        }
    }

    fn append_comments(&mut self, node: &'a N) {
        self.append_comments_tail(node, false);
    }

    fn append_comments_tail(&mut self, node: &'a N, tail: bool) {
        if self.readonly
            || (matches!(self.opts.comments, Comments::None) && !self.opts.preserve_annotations)
        {
            return;
        }
        if self.no_comments {
            #[cfg(debug_assertions)]
            self.check_no_comments(node);
            return;
        }
        let Some(token) = node.end.as_ref() else {
            return;
        };
        let (list_id, comments) = if tail {
            (token.comments_id, &token.comments_before)
        } else {
            (token.comments_after_id, &token.comments_after)
        };
        if comments.is_empty() {
            self.printed_lists.insert(list_id);
            return;
        }
        if self.printed_lists.contains(&list_id) {
            return;
        }
        if !is_ast_statement(node)
            && comments
                .iter()
                .any(|c| matches!(c.ty, "comment1" | "comment3" | "comment4"))
        {
            return;
        }
        self.printed_lists.insert(list_id);
        let insert = self.buf.len();
        let kept: Vec<_> = comments
            .iter()
            .filter(|c| self.comment_filter(node, c))
            .cloned()
            .collect();
        for (i, c) in kept.iter().enumerate() {
            if self.printed_comments.contains(&c.id) {
                continue;
            }
            self.printed_comments.insert(c.id);
            self.tmpl_abort = true;
            self.need_space = false;
            if self.need_newline_indented {
                self.print("\n");
                self.indent(false);
                self.need_newline_indented = false;
            } else if c.nlb && (i > 0 || !has_nlb(&self.buf)) {
                self.print("\n");
                self.indent(false);
            } else if i > 0 || !tail {
                self.space();
            }
            if matches!(c.ty, "comment1" | "comment3" | "comment4") {
                let value = self.filter_comment(&c.value);
                if !value.is_empty() {
                    self.print(&format!("//{value}"));
                }
                self.need_newline_indented = true;
            } else if c.ty == "comment2" {
                let value = self.filter_comment(&c.value);
                if !value.is_empty() {
                    self.print(&format!("/*{value}*/"));
                }
                self.need_space = true;
            }
        }
        if self.buf.len() > insert {
            self.newline_insert = Some(insert);
        }
    }
}

fn sym_info(n: &N) -> (&str, Option<char>) {
    match &n.data {
        Data::Symbol { name, quote, .. } => (name.as_str(), *quote),
        _ => ("", None),
    }
}

fn is_star_name(n: &N, import: bool) -> bool {
    let Data::NameMap { foreign, name } = &n.data else {
        return false;
    };
    let (node, other) = if import {
        (foreign, name)
    } else {
        (name, foreign)
    };
    let _ = other;
    matches!(&node.data, Data::Symbol { name, quote: None, .. } if name == "*")
}

fn is_defs(n: &N) -> bool {
    matches!(n.data, Data::Defs { .. })
}

fn statement_body(n: &N) -> Option<&N> {
    match &n.data {
        Data::Labeled { body, .. }
        | Data::Do { body, .. }
        | Data::While { body, .. }
        | Data::For { body, .. }
        | Data::ForIn { body, .. }
        | Data::ForOf { body, .. }
        | Data::With { body, .. } => Some(body),
        _ => None,
    }
}

fn exit_value(n: &N) -> Option<&N> {
    match &n.data {
        Data::Return { value: Some(v) } | Data::Throw { value: v } => Some(v),
        _ => None,
    }
}

fn await_or_yield_expr(n: &N) -> Option<&N> {
    match &n.data {
        Data::Await { expr }
        | Data::Yield {
            expr: Some(expr), ..
        } => Some(expr),
        _ => None,
    }
}

/// The `TreeWalker` in `prepend_comments` for a keyword with a value: the comments
/// before each node on the value's leftmost path move before the keyword.
fn hoist_comments(node: &N, into: &mut Vec<Comment>, lists: &mut IdBits) {
    let mut cur = node;
    loop {
        if let Some(start) = cur.start.as_ref() {
            if !lists.contains(&start.comments_id) {
                lists.insert(start.comments_id);
                into.extend(start.comments_before.iter().cloned());
            }
        }
        let next = match &cur.data {
            Data::Binary { left, .. }
            | Data::Assign { left, .. }
            | Data::DefaultAssign { left, .. }
            | Data::Dot {
                expr: left,
                private: false,
                ..
            }
            | Data::Sub { expr: left, .. }
            | Data::Unary {
                expr: left,
                prefix: false,
                ..
            }
            | Data::Await { expr: left }
            | Data::Yield {
                expr: Some(left), ..
            } => left,
            Data::Call {
                expr,
                is_new: false,
                ..
            } => expr,
            Data::Cond { cond, .. } => cond,
            Data::Seq { exprs } => match exprs.first() {
                Some(e) => e,
                None => break,
            },
            _ => break,
        };
        cur = next;
    }
}

fn annotation_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"[@#]__(PURE|INLINE|NOINLINE)__").unwrap())
}

/// `r_annotation.test(value)`.
fn has_annotation(value: &str) -> bool {
    value.contains("__") && annotation_re().is_match(value)
}

/// `value.replace(r_annotation, " ")`: the first annotation only.
fn strip_annotation(value: &str) -> String {
    if !value.contains("__") {
        return value.to_string();
    }
    annotation_re().replacen(value, 1, " ").into_owned()
}

/// `preamble.replace(/\r\n?|[\n  ]|\s*$/g, "\n")`.
fn preamble_text(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    // Start of the trailing whitespace run that `\s*$` matches.
    let mut tail = chars.len();
    while tail > 0 && js_space(chars[tail - 1]) {
        tail -= 1;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\r' {
            out.push('\n');
            i += if chars.get(i + 1) == Some(&'\n') {
                2
            } else {
                1
            };
        } else if c == '\n' || c == '\u{2028}' || c == '\u{2029}' {
            out.push('\n');
            i += 1;
        } else if i >= tail {
            // `\s*$` takes the rest of the string.
            out.push('\n');
            i = chars.len();
        } else {
            out.push(c);
            i += 1;
        }
    }
    // The empty `\s*$` match at the end.
    out.push('\n');
    out
}

/// `/\s/` in JavaScript.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `node instanceof AST_Statement`: statements, blocks and every scope.
fn is_ast_statement(n: &N) -> bool {
    is_statement(n)
        || matches!(
            n.data,
            Data::Toplevel { .. }
                | Data::Func { .. }
                | Data::Class { .. }
                | Data::StaticBlock { .. }
                | Data::Case { .. }
                | Data::Default { .. }
                | Data::Catch { .. }
                | Data::Finally { .. }
        )
}

fn has_nlb(buf: &str) -> bool {
    let b = buf.as_bytes();
    let mut n = b.len();
    while n > 0 {
        let c = b[n - 1];
        if c == b'\n' {
            return true;
        }
        if c != b' ' {
            return false;
        }
        n -= 1;
    }
    true
}

fn first_unit(s: &str) -> Option<char> {
    s.chars().next()
}

fn last_unit(s: &str) -> Option<char> {
    s.chars().last()
}

/// `is_identifier_char(prev)`, `prev` being the last UTF-16 unit of the text printed before:
/// the low surrogate of a character outside the BMP is not one.
fn ident_unit(c: char) -> bool {
    (c as u32) <= 0xffff && ast::unicode::is_identifier_char(c)
}

/// `is_identifier_char(ch)`, `ch` being `get_full_char(str, 0)` of the text to print.
fn ident_char(c: char) -> bool {
    ast::unicode::is_identifier_char(c)
}

fn is_reserved(w: &str) -> bool {
    matches!(
        w,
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
    )
}

fn tag_needs_paren(tag: &N) -> bool {
    match &tag.data {
        Data::Func { .. }
        | Data::Binary { .. }
        | Data::Assign { .. }
        | Data::DefaultAssign { .. }
        | Data::Cond { .. }
        | Data::Seq { .. }
        | Data::Unary { .. } => true,
        Data::Dot { expr, .. } => matches!(expr.data, Data::Object { .. }),
        _ => false,
    }
}

fn left_is_object(node: &N) -> bool {
    match &node.data {
        Data::Object { .. } => true,
        Data::Seq { exprs } => exprs.first().is_some_and(left_is_object),
        // `node.TYPE === "Call"`: an `AST_New` is of TYPE "New".
        Data::Call {
            expr,
            is_new: false,
            ..
        }
        | Data::TaggedTemplate { tag: expr, .. }
        | Data::Dot { expr, .. }
        | Data::Sub { expr, .. }
        | Data::Chain { expr }
        | Data::Unary {
            expr,
            prefix: false,
            ..
        } => left_is_object(expr),
        Data::Cond { cond, .. } => left_is_object(cond),
        Data::Binary { left, .. }
        | Data::Assign { left, .. }
        | Data::DefaultAssign { left, .. } => left_is_object(left),
        _ => false,
    }
}

fn contains_in(node: &N) -> bool {
    match &node.data {
        Data::Func {
            kind: FuncKind::Arrow,
            body,
            ..
        } => body.iter().any(contains_in),
        Data::Func { .. } | Data::Class { .. } | Data::StaticBlock { .. } => false,
        Data::Binary { op, left, right } if op == "in" => {
            true || contains_in(left) || contains_in(right)
        }
        Data::Binary { op, .. } if op == "in" => true,
        Data::PrivateIn { .. } => true,
        Data::Binary { left, right, .. }
        | Data::Assign { left, right, .. }
        | Data::DefaultAssign { left, right } => contains_in(left) || contains_in(right),
        Data::Cond { cond, cons, alt } => {
            contains_in(cond) || contains_in(cons) || contains_in(alt)
        }
        Data::Unary { expr, .. }
        | Data::Await { expr }
        | Data::Spread { expr }
        | Data::Chain { expr } => contains_in(expr),
        Data::Yield { expr, .. } => expr.as_ref().is_some_and(|e| contains_in(e)),
        Data::Return { value } => value.as_ref().is_some_and(|e| contains_in(e)),
        Data::Simple { body } | Data::Throw { value: body } => contains_in(body),
        Data::Return { value } => value.as_ref().is_some_and(|e| contains_in(e)),
        Data::Throw { value } => contains_in(value),
        Data::Seq { exprs } | Data::Array { elements: exprs } => exprs.iter().any(contains_in),
        Data::Object { props } => props.iter().any(contains_in),
        Data::Call { expr, args, .. } => contains_in(expr) || args.iter().any(contains_in),
        Data::Dot { expr, .. } | Data::Sub { expr, .. } => {
            contains_in(expr) || matches!(&node.data, Data::Sub { prop, .. } if contains_in(prop))
        }
        Data::Template { segments } => segments
            .iter()
            .any(|s| matches!(s, ast::Seg::Expr(e) if contains_in(e))),
        _ => false,
    }
}

fn needs_parens(out: &Out<'_>, node: &N) -> bool {
    let Some(p) = out.parent(0) else { return false };
    match &node.data {
        Data::Func {
            kind: FuncKind::Expr,
            ..
        } => {
            if !out.has_parens && first_in_statement(out) {
                return true;
            }
            if out.opts.webkit
                && matches!(&p.data, Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node))
            {
                return true;
            }
            if out.opts.wrap_iife
                && matches!(&p.data, Data::Call { expr, .. } if Rc::ptr_eq(expr, node))
            {
                return true;
            }
            if out.opts.wrap_func_args && is_call_arg(p, node) {
                return true;
            }
            false
        }
        Data::Func {
            kind: FuncKind::Arrow,
            ..
        } => {
            if out.opts.wrap_func_args && is_call_arg(p, node) {
                return true;
            }
            match &p.data {
                Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node) => true,
                Data::Cond { cond, .. } if Rc::ptr_eq(cond, node) => true,
                _ => false,
            }
        }
        Data::Object { .. } => !out.has_parens && first_in_statement(out),
        Data::Class { stmt: false, .. } => first_in_statement(out),
        Data::Number { value, .. }
            if *value < 0.0 || (*value == 0.0 && value.is_sign_negative()) =>
        {
            match &p.data {
                Data::Binary { op, left, .. } if op == "**" && Rc::ptr_eq(left, node) => true,
                _ => false,
            }
        }
        Data::Unary { op, prefix, .. } => match &p.data {
            Data::Dot { expr, .. } | Data::Sub { expr, .. } | Data::Call { expr, .. }
                if Rc::ptr_eq(expr, node) =>
            {
                true
            }
            Data::Binary { op: pop, left, .. }
                if pop == "**" && *prefix && Rc::ptr_eq(left, node) && op != "++" && op != "--" =>
            {
                true
            }
            _ => false,
        },
        Data::Await { .. } => match &p.data {
            Data::Dot { expr, .. } | Data::Sub { expr, .. } | Data::Call { expr, .. }
                if Rc::ptr_eq(expr, node) =>
            {
                true
            }
            Data::Binary { op, left, .. } if op == "**" && Rc::ptr_eq(left, node) => true,
            Data::Unary { prefix: true, .. } => out.opts.safari10,
            _ => false,
        },
        Data::Seq { .. } => {
            matches!(
                p.data,
                Data::Call { .. }
                    | Data::Unary { .. }
                    | Data::Binary { .. }
                    | Data::Assign { .. }
                    | Data::VarDef { .. }
                    | Data::Array { .. }
                    | Data::Prop { .. }
                    | Data::Field { .. }
                    | Data::Cond { .. }
                    | Data::Func {
                        kind: FuncKind::Arrow,
                        ..
                    }
                    | Data::DefaultAssign { .. }
                    | Data::Spread { .. }
                    | Data::Yield { .. }
                    | Data::Export { .. }
                    | Data::Field { .. }
            ) || matches!(&p.data, Data::Dot { expr, .. } | Data::Sub { expr, .. } if !Rc::ptr_eq(expr, node).then_some(false).unwrap_or(true) && !is_prop_property(p, node))
                || matches!(&p.data, Data::ForOf { object, .. } if Rc::ptr_eq(object, node))
        }
        Data::Binary { op, .. } => binary_needs_parens(p, node, op),
        Data::DefaultAssign { .. } => binary_needs_parens(p, node, "="),
        Data::PrivateIn { .. } => private_in_parens(p, node),
        Data::Yield { .. } => match &p.data {
            // `AST_Assign` is an `AST_Binary`: `a += (yield)`, `a = yield`.
            Data::Binary { op, .. } | Data::Assign { op, .. } if op != "=" => true,
            Data::Call { expr, .. } if Rc::ptr_eq(expr, node) => true,
            Data::Cond { cond, .. } if Rc::ptr_eq(cond, node) => true,
            Data::Unary { .. } => true,
            Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node) => true,
            _ => false,
        },
        Data::Chain { .. } => match &p.data {
            Data::Call { expr, .. } | Data::Dot { expr, .. } | Data::Sub { expr, .. }
                if Rc::ptr_eq(expr, node) =>
            {
                true
            }
            _ => false,
        },
        Data::Dot { .. } | Data::Sub { .. } => {
            if let Data::Call {
                expr, is_new: true, ..
            } = &p.data
            {
                if Rc::ptr_eq(expr, node) && contains_call(node) {
                    return true;
                }
            }
            false
        }
        Data::Call {
            expr, args, is_new, ..
        } => {
            if !*is_new {
                if let Data::Func { .. } = &expr.data {
                    if let Some(p1) = out.parent(1) {
                        if matches!(&p.data, Data::Dot { expr: dexpr, .. } | Data::Sub { expr: dexpr, .. } if Rc::ptr_eq(dexpr, node))
                            && matches!(&p1.data, Data::Assign { left, .. } if Rc::ptr_eq(left, p))
                        {
                            return true;
                        }
                    }
                }
            }
            if *is_new {
                if args.is_empty() {
                    // `p instanceof AST_PropAccess` holds whichever side of it `this` is on:
                    // `a[(new b)]`.
                    return match &p.data {
                        Data::Dot { .. } | Data::Sub { .. } => true,
                        Data::Call { expr: pexpr, .. }
                        | Data::TaggedTemplate { tag: pexpr, .. }
                            if Rc::ptr_eq(pexpr, node) =>
                        {
                            true
                        }
                        _ => false,
                    };
                }
                return false;
            }
            match &p.data {
                Data::Call { expr: pexpr, is_new: true, .. } if Rc::ptr_eq(pexpr, node) => true,
                Data::Export { is_default: true, .. } if matches!(expr.data, Data::Func { .. }) => true,
                Data::Dot { expr: pexpr, .. } | Data::Sub { expr: pexpr, .. }
                    if Rc::ptr_eq(pexpr, node)
                        && matches!(expr.data, Data::Func { kind: FuncKind::Expr, .. })
                        && out.parent(1).is_some_and(|p1| {
                            matches!(&p1.data, Data::Assign { left, .. } if Rc::ptr_eq(left, p))
                        }) =>
                {
                    true
                }
                _ => false,
            }
        }
        Data::Assign { left, .. } => {
            assign_parens(p, node) || matches!(left.data, Data::Destructuring { array: false, .. })
        }
        Data::Cond { .. } => assign_parens(p, node),
        Data::Number { value, .. } => {
            if let Data::Dot { expr, .. } | Data::Sub { expr, .. } = &p.data {
                if Rc::ptr_eq(expr, node) && (*value < 0.0 || make_num(*value).starts_with('0')) {
                    return true;
                }
            }
            false
        }
        Data::BigInt { value } => {
            if let Data::Dot { expr, .. } | Data::Sub { expr, .. } = &p.data {
                if Rc::ptr_eq(expr, node) && value.starts_with('-') {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// `p instanceof AST_Call && p.args.includes(node)`.
fn is_call_arg(p: &N, node: &N) -> bool {
    matches!(&p.data, Data::Call { args, .. } if args.iter().any(|a| Rc::ptr_eq(a, node)))
}

fn is_prop_property(p: &N, node: &N) -> bool {
    match &p.data {
        Data::Sub { prop, .. } => Rc::ptr_eq(prop, node),
        _ => false,
    }
}

fn first_in_statement(out: &Out<'_>) -> bool {
    let Some(mut node) = out.stack.last().copied() else {
        return false;
    };
    let mut i = 0;
    while let Some(p) = out.parent(i) {
        if is_statement(p) && statement_points_at(p, node) {
            return true;
        }
        if walks_through(p, node) {
            node = p;
            i += 1;
        } else {
            return false;
        }
    }
    false
}

fn is_statement(n: &N) -> bool {
    matches!(
        n.data,
        Data::Simple { .. }
            | Data::Empty
            | Data::Block { .. }
            | Data::Labeled { .. }
            | Data::Debugger
            | Data::Do { .. }
            | Data::While { .. }
            | Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
            | Data::With { .. }
            | Data::If { .. }
            | Data::Switch { .. }
            | Data::Try { .. }
            | Data::Return { .. }
            | Data::Throw { .. }
            | Data::Break { .. }
            | Data::Continue { .. }
            | Data::Defs { .. }
            | Data::Func {
                kind: FuncKind::Decl,
                ..
            }
            | Data::Class { stmt: true, .. }
            | Data::Import { .. }
            | Data::Export { .. }
            | Data::Directive { .. }
    )
}

fn statement_points_at(stmt: &N, node: &N) -> bool {
    match &stmt.data {
        Data::Simple { body }
        | Data::Labeled { body, .. }
        | Data::While { body, .. }
        | Data::With { body, .. } => Rc::ptr_eq(body, node),
        Data::Do { body, .. }
        | Data::For { body, .. }
        | Data::ForIn { body, .. }
        | Data::ForOf { body, .. } => Rc::ptr_eq(body, node),
        Data::If { body, .. } => Rc::ptr_eq(body, node),
        _ => false,
    }
}

fn walks_through(p: &N, node: &N) -> bool {
    match &p.data {
        Data::Seq { exprs } => exprs.first().is_some_and(|e| Rc::ptr_eq(e, node)),
        Data::Call {
            expr,
            is_new: false,
            ..
        }
        | Data::TaggedTemplate { tag: expr, .. }
        | Data::Dot { expr, .. }
        | Data::Sub { expr, .. }
        | Data::Chain { expr } => Rc::ptr_eq(expr, node),
        Data::Cond { cond, .. } => Rc::ptr_eq(cond, node),
        Data::Binary { left, .. }
        | Data::Assign { left, .. }
        | Data::DefaultAssign { left, .. } => Rc::ptr_eq(left, node),
        Data::Unary {
            expr,
            prefix: false,
            ..
        } => Rc::ptr_eq(expr, node),
        _ => false,
    }
}

fn binary_needs_parens(p: &N, node: &N, op: &str) -> bool {
    match &p.data {
        Data::Call { expr, .. } if Rc::ptr_eq(expr, node) => true,
        Data::Unary { .. } => true,
        Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node) => true,
        Data::Binary { op: pop, right, .. } | Data::Assign { op: pop, right, .. } => {
            if (op == "??" && (pop == "||" || pop == "&&"))
                || (pop == "??" && (op == "||" || op == "&&"))
            {
                return true;
            }
            let pp = precedence(pop).unwrap_or(0);
            let sp = precedence(op).unwrap_or(0);
            pp > sp || (pp == sp && (Rc::ptr_eq(right, node) || pop == "**"))
        }
        Data::PrivateIn { value, .. } => {
            let pp = precedence("in").unwrap_or(0);
            let sp = precedence(op).unwrap_or(0);
            pp > sp || (pp == sp && Rc::ptr_eq(value, node))
        }
        _ => false,
    }
}

fn private_in_parens(p: &N, node: &N) -> bool {
    match &p.data {
        Data::Call { expr, .. } if Rc::ptr_eq(expr, node) => true,
        Data::Unary { .. } => true,
        Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node) => true,
        Data::Binary { op, right, .. } => {
            let pp = precedence(op).unwrap_or(0);
            let sp = precedence("in").unwrap_or(0);
            pp > sp || (pp == sp && (Rc::ptr_eq(right, node) || op == "**"))
        }
        Data::PrivateIn { value, .. } if Rc::ptr_eq(value, node) => true,
        _ => false,
    }
}

fn assign_parens(p: &N, node: &N) -> bool {
    match &p.data {
        Data::Unary { .. } => true,
        // `p instanceof AST_Binary && !(p instanceof AST_Assign)`: `AST_DefaultAssign` is one.
        Data::Binary { .. } | Data::DefaultAssign { .. } => true,
        Data::Call { expr, .. } if Rc::ptr_eq(expr, node) => true,
        Data::Cond { cond, .. } if Rc::ptr_eq(cond, node) => true,
        Data::Dot { expr, .. } | Data::Sub { expr, .. } if Rc::ptr_eq(expr, node) => true,
        _ => false,
    }
}

fn precedence(op: &str) -> Option<i32> {
    Some(match op {
        "||" => 1,
        "??" => 2,
        "&&" => 3,
        "|" => 4,
        "^" => 5,
        "&" => 6,
        "==" | "===" | "!=" | "!==" => 7,
        "<" | ">" | "<=" | ">=" | "in" | "instanceof" => 8,
        ">>" | "<<" | ">>>" => 9,
        "+" | "-" => 10,
        "*" | "/" | "%" => 11,
        "**" => 12,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | ">>>=" | "&=" | "^=" | "|="
        | "**=" | "||=" | "&&=" | "??=" => 0,
        _ => return None,
    })
}

/// `walk(this, node => { if (node instanceof AST_Scope) return true; if (node instanceof
/// AST_Call) return walk_abort })` of the `PARENS(AST_PropAccess)` rule: whether a call (a `new`
/// is an `AST_Call` too) is among the descendants, outside the functions, classes and static
/// blocks, which are scopes.
fn contains_call(node: &N) -> bool {
    let mut found = false;
    ast::walk(node, &mut |n| {
        if found {
            return true;
        }
        match &n.data {
            Data::Func { .. }
            | Data::Class { .. }
            | Data::StaticBlock { .. }
            | Data::Toplevel { .. } => true,
            Data::Call { .. } => {
                found = true;
                true
            }
            _ => false,
        }
    });
    found
}

fn numeric_key(key: &str) -> Option<f64> {
    if key.is_empty() {
        return None;
    }
    let n: f64 = key.parse().ok()?;
    if n < 0.0 || n.is_nan() {
        return None;
    }
    let again = js_number_string(n).replace("e+", "e");
    let key_norm = key.replace("e+", "e");
    if again == key_norm {
        Some(n)
    } else {
        None
    }
}

fn js_number_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity".into()
        } else {
            "Infinity".into()
        };
    }
    let mut buf = ryu::Buffer::new();
    let s = buf.format_finite(n).to_string();
    // ryu prints whole numbers as `6.0`. JavaScript's toString drops that suffix.
    if let Some(head) = s.strip_suffix(".0") {
        if !head.is_empty() && !head.contains('.') && !head.contains('e') {
            return head.to_string();
        }
    }
    if let Some(i) = s.find('e') {
        if s.as_bytes().get(i + 1) != Some(&b'+') && s.as_bytes().get(i + 1) != Some(&b'-') {
            let mut t = s;
            t.insert(i + 1, '+');
            return t.replace("e+", "e");
        }
    }
    s
}

pub fn js_number(num: f64) -> String {
    make_num(num)
}

fn make_num(num: f64) -> String {
    if num.is_nan() {
        return "NaN".into();
    }
    if num.is_infinite() {
        return if num.is_sign_negative() {
            "-Infinity".into()
        } else {
            "Infinity".into()
        };
    }
    let mut strv = js_number_string(num).replace("e+", "e");
    if strv.starts_with("0.") {
        strv.replace_range(0..1, "");
    }
    let mut candidates = vec![strv.clone()];
    if num.floor() == num && num.is_finite() {
        if num < 0.0 {
            candidates.push(format!("-0x{:x}", (-num) as u64));
        } else if num <= u64::MAX as f64 {
            candidates.push(format!("0x{:x}", num as u64));
        }
    }
    if let Some(rest) = strv.strip_prefix('.') {
        if let Some(digits) = rest
            .strip_prefix(|c: char| c == '0')
            .map(|_| rest.trim_start_matches('0'))
        {
            if rest.starts_with('0')
                && !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit())
            {
                let len = rest.len() - digits.len();
                candidates.push(format!("{digits}e-{}", digits.len() + len));
            }
        }
    }
    if let Some(zeros) = trailing_zeros(&strv) {
        if zeros > 0 && !strv.contains('e') && !strv.contains('.') {
            let head = &strv[..strv.len() - zeros];
            if !head.is_empty() {
                candidates.push(format!("{head}e{zeros}"));
            }
        }
    } else if let Some(rest) = strv.strip_prefix(|c: char| c.is_ascii_digit()) {
        // `^(\d)\.(\d+)e(-?\d+)$` after `e+` has already been rewritten to `e`.
        if rest.starts_with('.') {
            if let Some((frac, exp)) = rest[1..].split_once('e') {
                if !frac.is_empty() && frac.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(e) = exp.parse::<i32>() {
                        let shift = e - frac.len() as i32;
                        let lead = &strv[..1];
                        candidates.push(format!("{lead}{frac}e{shift}"));
                    }
                }
            }
        }
    }
    best_of(candidates)
}

fn trailing_zeros(s: &str) -> Option<usize> {
    if s.contains('e') || s.contains('.') || s.starts_with('-') {
        return None;
    }
    let n = s.chars().rev().take_while(|c| *c == '0').count();
    if n > 0 {
        Some(n)
    } else {
        None
    }
}

fn best_of(cands: Vec<String>) -> String {
    cands
        .into_iter()
        .min_by_key(|s| s.len())
        .unwrap_or_else(|| "0".into())
}

fn is_high(u: u16) -> bool {
    (0xD800..=0xDBFF).contains(&u)
}

fn is_low(u: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&u)
}

fn push_ascii(out: &mut Vec<u16>, s: &str) {
    out.extend(s.bytes().map(u16::from));
}

/// `to_utf8(str, identifier, regexp)` on UTF-16 units. The result has no lone surrogates.
fn to_utf8_units(opts: &OutputOptions, units: &[u16], identifier: bool, regexp: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    if opts.ascii_only {
        let braces = opts.ecma >= 2015.0 && !opts.safari10 && !regexp;
        while i < units.len() {
            let u = units[i];
            if braces && is_high(u) && i + 1 < units.len() && is_low(units[i + 1]) {
                let cp =
                    0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(units[i + 1]) - 0xDC00);
                push_ascii(&mut out, &format!("\\u{{{cp:x}}}"));
                i += 2;
                continue;
            }
            if u <= 0x1f || u >= 0x7f {
                let hex = format!("{u:x}");
                if hex.len() <= 2 && !identifier {
                    push_ascii(&mut out, &format!("\\x{u:02x}"));
                } else {
                    push_ascii(&mut out, &format!("\\u{u:04x}"));
                }
            } else {
                out.push(u);
            }
            i += 1;
        }
        return out;
    }
    while i < units.len() {
        let u = units[i];
        if is_high(u) && i + 1 < units.len() && is_low(units[i + 1]) {
            out.push(u);
            out.push(units[i + 1]);
            i += 2;
            continue;
        }
        if is_high(u) || is_low(u) {
            push_ascii(&mut out, &format!("\\u{u:x}"));
        } else {
            out.push(u);
        }
        i += 1;
    }
    out
}

fn to_utf8(opts: &OutputOptions, s: &str, identifier: bool, regexp: bool) -> String {
    if !opts.ascii_only {
        return s.to_string();
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    String::from_utf16_lossy(&to_utf8_units(opts, &units, identifier, regexp))
}

/// `make_string(str, quote)`.
fn make_string(opts: &OutputOptions, units: &[u16], quote: Option<char>) -> String {
    let mut dq = 0i32;
    let mut sq = 0i32;
    let mut body: Vec<u16> = Vec::with_capacity(units.len() + 2);
    for (i, &u) in units.iter().enumerate() {
        match u {
            0x22 => {
                dq += 1;
                body.push(u);
            }
            0x27 => {
                sq += 1;
                body.push(u);
            }
            0x5c => push_ascii(&mut body, "\\\\"),
            0x0a => push_ascii(&mut body, "\\n"),
            0x0d => push_ascii(&mut body, "\\r"),
            0x09 => push_ascii(&mut body, "\\t"),
            0x08 => push_ascii(&mut body, "\\b"),
            0x0c => push_ascii(&mut body, "\\f"),
            0x0b => push_ascii(&mut body, if opts.ie8 { "\\x0B" } else { "\\v" }),
            0x2028 => push_ascii(&mut body, "\\u2028"),
            0x2029 => push_ascii(&mut body, "\\u2029"),
            0xfeff => push_ascii(&mut body, "\\ufeff"),
            0 => {
                let digit = units.get(i + 1).is_some_and(|n| (0x30..=0x39).contains(n));
                push_ascii(&mut body, if digit { "\\x00" } else { "\\0" });
            }
            _ => body.push(u),
        }
    }
    let body = String::from_utf16_lossy(&to_utf8_units(opts, &body, false, false));
    let single = || format!("'{}'", body.replace('\'', "\\'"));
    let double = || format!("\"{}\"", body.replace('"', "\\\""));
    if quote == Some('`') {
        return format!("`{}`", body.replace('`', "\\`"));
    }
    match opts.quote_style {
        1 => single(),
        2 => double(),
        3 => {
            if quote == Some('\'') {
                single()
            } else {
                double()
            }
        }
        _ => {
            if dq > sq {
                single()
            } else {
                double()
            }
        }
    }
}

/// `encode_string(str, quote)`.
fn encode_string(opts: &OutputOptions, units: &[u16], quote: Option<char>) -> String {
    let ret = make_string(opts, units, quote);
    if !opts.inline_script {
        return ret;
    }
    inline_script_escape(&ret)
}

/// Whether [`inline_script_escape`] could change a string with this content: it holds
/// `<!--`, `-->`, or `</` before what may start `script` (an `s` in either case, or a
/// non-ASCII character the case-insensitive match may fold to one).
fn needs_inline_script_escape(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut at = 0;
    while let Some(i) = s[at..].find('<') {
        let i = at + i;
        match bytes.get(i + 1) {
            Some(b'/') => {
                if bytes
                    .get(i + 2)
                    .is_some_and(|&b| b == b's' || b == b'S' || b >= 0x80)
                {
                    return true;
                }
            }
            Some(b'!') => {
                if bytes.get(i + 2) == Some(&b'-') && bytes.get(i + 3) == Some(&b'-') {
                    return true;
                }
            }
            _ => {}
        }
        at = i + 1;
    }
    s.contains("-->")
}

/// The `inline_script` rewrites of `encode_string`.
fn inline_script_escape(ret: &str) -> String {
    static SCRIPT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = SCRIPT.get_or_init(|| regex::Regex::new(r"(?i)</(script)([>/\t\n\x0c\r ])").unwrap());
    let ret = re.replace_all(ret, "<\\/$1$2");
    ret.replace("<!--", "\\x3c!--").replace("-->", "--\\x3e")
}

/// `encode_string(str, quote)` appended to `out`, for a string without lone surrogates
/// and without `ascii_only` (`to_utf8` then changes nothing).
fn encode_str(opts: &OutputOptions, s: &str, quote: Option<char>, out: &mut String) {
    let bytes = s.as_bytes();
    // Per byte: 1 a double quote, 2 a single quote, 4 a byte that may need an escape
    // (U+2028 / U+2029 start with E2, U+FEFF with EF), 8 an angle bracket (every text that
    // `inline_script` rewrites has one).
    static CLASS: [u8; 256] = {
        let mut t = [0u8; 256];
        t[b'"' as usize] = 1;
        t[b'\'' as usize] = 2;
        t[b'\\' as usize] = 4;
        t[b'`' as usize] = 4;
        t[0] = 4;
        let mut c = 0x08;
        while c <= 0x0d {
            t[c] = 4;
            c += 1;
        }
        t[0xe2] = 4;
        t[0xef] = 4;
        t[b'<' as usize] = 8;
        t[b'>' as usize] = 8;
        t
    };
    // Which classes the string holds; the quotes are only counted when it has any.
    let mut seen = 0u8;
    for &b in bytes {
        seen |= CLASS[b as usize];
    }
    let (mut dq, mut sq) = (0usize, 0usize);
    if seen & 3 != 0 {
        for &b in bytes {
            let c = CLASS[b as usize];
            dq += (c & 1) as usize;
            sq += ((c >> 1) & 1) as usize;
        }
    }
    // Whether a byte other than a quote may need an escape.
    let special = seen & 4 != 0;
    let q = if quote == Some('`') {
        b'`'
    } else {
        match opts.quote_style {
            1 => b'\'',
            2 => b'"',
            3 => {
                if quote == Some('\'') {
                    b'\''
                } else {
                    b'"'
                }
            }
            _ => {
                if dq > sq {
                    b'\''
                } else {
                    b'"'
                }
            }
        }
    };
    let begin = out.len();
    out.reserve(bytes.len() + 2);
    out.push(q as char);
    let quoted = match q {
        b'"' => dq > 0,
        b'\'' => sq > 0,
        _ => true,
    };
    if !special && !quoted {
        out.push_str(s);
    } else {
        let mut run = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if CLASS[b as usize] & 7 == 0 {
                continue;
            }
            let esc: &str = match b {
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                0x08 => "\\b",
                0x0c => "\\f",
                0x0b => {
                    if opts.ie8 {
                        "\\x0B"
                    } else {
                        "\\v"
                    }
                }
                0x00 => {
                    if bytes.get(i + 1).is_some_and(|n| n.is_ascii_digit()) {
                        "\\x00"
                    } else {
                        "\\0"
                    }
                }
                0xe2 if bytes.get(i + 1) == Some(&0x80)
                    && matches!(bytes.get(i + 2), Some(&0xa8) | Some(&0xa9)) =>
                {
                    out.push_str(&s[run..i]);
                    out.push_str(if bytes[i + 2] == 0xa8 {
                        "\\u2028"
                    } else {
                        "\\u2029"
                    });
                    run = i + 3;
                    continue;
                }
                0xef if bytes.get(i + 1) == Some(&0xbb) && bytes.get(i + 2) == Some(&0xbf) => {
                    out.push_str(&s[run..i]);
                    out.push_str("\\ufeff");
                    run = i + 3;
                    continue;
                }
                _ if b == q => match q {
                    b'"' => "\\\"",
                    b'\'' => "\\'",
                    _ => "\\`",
                },
                _ => continue,
            };
            // A continuation byte of a character escaped above is skipped with it.
            if i < run {
                continue;
            }
            out.push_str(&s[run..i]);
            out.push_str(esc);
            run = i + 1;
        }
        out.push_str(&s[run..]);
    }
    out.push(q as char);
    if opts.inline_script && seen & 8 != 0 && needs_inline_script_escape(s) {
        let fixed = inline_script_escape(&out[begin..]);
        out.truncate(begin);
        out.push_str(&fixed);
    }
}

/// `make_name(name)`: `to_utf8(name, true)`. A name is printed as it is, with the identifier
/// characters of later Unicode versions too.
fn make_name(opts: &OutputOptions, name: &str) -> String {
    to_utf8(opts, name, true, false)
}

/// `is_identifier_string(str, allow_surrogates)`.
fn is_identifier_string(s: &str, allow_surrogates: bool) -> bool {
    if is_basic_identifier(s) {
        return true;
    }
    if !allow_surrogates && s.chars().any(|c| (c as u32) > 0xFFFF) {
        return false;
    }
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    ast::unicode::is_identifier_start(first) && chars.all(ast::unicode::is_identifier_char)
}

fn regexp_source_fix(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().copied().enumerate() {
        let esc = matches!(c, '\0' | '\n' | '\r' | '\u{2028}' | '\u{2029}');
        if !esc {
            out.push(c);
            continue;
        }
        let escaped = i > 0 && chars[i - 1] == '\\' && !even_backslashes(&chars, i);
        if !escaped {
            out.push('\\');
        }
        match c {
            '\0' => out.push('0'),
            '\n' => out.push('n'),
            '\r' => out.push('r'),
            '\u{2028}' => out.push_str("u2028"),
            '\u{2029}' => out.push_str("u2029"),
            _ => {}
        }
    }
    out
}

fn even_backslashes(chars: &[char], i: usize) -> bool {
    // true when the slash before i is itself escaped (even count of slashes before the char? )
    // JS: source[offset-1]=='\\' && (source[offset-2] != '\\' || /(?:^|[^\\])(?:\\{2})*$/.test(slice before offset-1))
    // Simplified: count consecutive backslashes immediately before i. Odd means the char is escaped.
    let mut n = 0;
    let mut k = i;
    while k > 0 && chars[k - 1] == '\\' {
        n += 1;
        k -= 1;
    }
    n % 2 == 0
}

fn sort_flags(flags: &str) -> String {
    // `new Set(flags.split(""))`: a flag that is repeated is kept once, the unknown ones in
    // the order they first appear.
    let order = ['d', 'g', 'i', 'm', 's', 'u', 'y', 'v'];
    let mut out = String::new();
    let mut rest: Vec<char> = Vec::new();
    for c in flags.chars() {
        if !rest.contains(&c) {
            rest.push(c);
        }
    }
    for f in order {
        if let Some(i) = rest.iter().position(|c| *c == f) {
            out.push(f);
            rest.remove(i);
        }
    }
    for c in rest {
        out.push(c);
    }
    out
}

#[allow(dead_code)]
fn _symkind_touch(k: SymKind) -> bool {
    matches!(k, SymKind::Ref)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ast::Node;

    /// `function f(){return /*c*/x}` with the `return` replaced by one without tokens, as
    /// the compressor makes them: the comment list of `x` is then never marked as printed,
    /// and the value is parenthesized.
    fn tokenless_return() -> N {
        let top = parser::parse("function f(){return /*c*/x}").ok().unwrap();
        let Data::Toplevel { body } = &top.data else {
            panic!()
        };
        let func = &body[0];
        let Data::Func {
            kind,
            name,
            args,
            body: stmts,
            async_,
            generator,
        } = &func.data
        else {
            panic!()
        };
        let Data::Return { value } = &stmts[0].data else {
            panic!()
        };
        let ret = Node::new(Data::Return {
            value: value.clone(),
        });
        let func = func.rebuild(Data::Func {
            kind: *kind,
            name: name.clone(),
            args: args.clone(),
            body: vec![ret],
            async_: *async_,
            generator: *generator,
        });
        top.rebuild(Data::Toplevel { body: vec![func] })
    }

    /// A print that leaves the comment lists alone gives what the print with them gives,
    /// also where the lists decide the output.
    #[test]
    fn comment_counts() {
        let top = tokenless_return();
        let opts = OutputOptions::default();
        let with_lists = print_with(&top, &opts);
        assert_eq!(with_lists, "function f(){return(x)}");
        // One comment, which `comments: "some"` does not keep.
        assert_eq!(
            with_comment_counts(1, 0, || print_with(&top, &opts)),
            with_lists
        );
        let defs = FxMap::default();
        let template = with_comment_counts(1, 0, || print_template(&top, &opts, &defs)).unwrap();
        assert_eq!(template.text(), with_lists);
        // A comment that is kept is printed either way.
        let kept = parser::parse("/*! a */f(/* b */);").ok().unwrap();
        let printed = print_with(&kept, &opts);
        assert_eq!(printed, "/*! a */f();");
        assert_eq!(
            with_comment_counts(2, 1, || print_with(&kept, &opts)),
            printed
        );
        // `comments: false` keeps none, whatever the counts.
        let none = OutputOptions {
            comments: Comments::None,
            ..OutputOptions::default()
        };
        assert_eq!(
            with_comment_counts(2, 1, || print_with(&kept, &none)),
            print_with(&kept, &none)
        );
        assert_eq!(print_with(&kept, &none), "f();");
    }
}
