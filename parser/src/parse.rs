//! Recursive descent parser. Token positions come from `token::Tokenizer`.

use crate::token::{PErr, PtrMap, PtrSet, Tokenizer, TT};
use ast::{Data, DefKind, FuncKind, Key, MethodKind, Node, SymKind, N};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The `name` of a `JS_Parse_Error`.
pub const SYNTAX: &str = "SyntaxError";

#[derive(Debug)]
pub struct ParseError {
    /// `SyntaxError`, or the name of the JavaScript error terser's own code throws on the input
    /// (`TypeError` for a regexp with flags outside `\w`).
    pub name: &'static str,
    pub message: String,
    pub line: u32,
    pub col: u32,
    /// Offset in UTF-16 code units, as `JS_Parse_Error.pos`.
    pub pos: u32,
}

/// Parser settings shared by program and expression entry points.
#[derive(Clone, Debug)]
pub struct ParseOptions {
    pub bare_returns: bool,
    /// Source file key used for AST tokens and source maps.
    pub filename: Option<String>,
    /// Input object's source-map key. Kept separate from the parser's error filename.
    pub source_file: Option<String>,
    pub html5_comments: bool,
    pub module: bool,
    pub shebang: bool,
    /// No automatic semicolon insertion, and no trailing comma in an array or an object.
    pub strict: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            bare_returns: false,
            filename: None,
            source_file: None,
            html5_comments: true,
            module: false,
            shebang: true,
            strict: false,
        }
    }
}

fn truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

impl ParseOptions {
    /// `defaults(options, {...})` on a parse options object.
    pub fn from_json(value: &serde_json::Value) -> Self {
        let mut o = Self::default();
        let Some(map) = value.as_object() else {
            return o;
        };
        let flag = |k: &str, d: bool| map.get(k).map_or(d, truthy);
        o.bare_returns = flag("bare_returns", o.bare_returns);
        o.filename = map
            .get("filename")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        o.html5_comments = flag("html5_comments", o.html5_comments);
        o.module = flag("module", o.module);
        o.shebang = flag("shebang", o.shebang);
        o.strict = flag("strict", o.strict);
        o
    }

    /// The parse options `minify` builds: `parse`, then `set_shorthand("module")`.
    pub fn from_minify(options: &serde_json::Value) -> Self {
        let mut parse = match options.get("parse") {
            Some(serde_json::Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(v) = options.get("module").filter(|v| truthy(v)) {
            parse
                .entry("module".to_string())
                .or_insert_with(|| v.clone());
        }
        Self::from_json(&serde_json::Value::Object(parse))
    }
}

pub fn parse(src: &str) -> Result<N, ParseError> {
    parse_with(src, &ParseOptions::default())
}

pub fn parse_with(src: &str, opts: &ParseOptions) -> Result<N, ParseError> {
    let mut p = Parser::new(src, opts);
    let top = p.parse_toplevel()?;
    if p.deferred.is_none() && !p.num_templates.is_empty() {
        p.deferred = Some(thrown("TypeError", "str.replace is not a function"));
    }
    if let Some(err) = p.deferred.take() {
        return Err(err);
    }
    Ok(p.finish(top))
}

/// terser `parse(src, { expression: true })`: one expression (commas allowed); what
/// follows it is not read.
pub fn parse_expression(src: &str) -> Result<N, ParseError> {
    parse_expression_with(src, &ParseOptions::default())
}

/// Parse one expression with the same input settings and source key as a program.
pub fn parse_expression_with(src: &str, opts: &ParseOptions) -> Result<N, ParseError> {
    let mut p = Parser::new(src, opts);
    p.bump()?;
    let expr = p.expression(true, false)?;
    Ok(p.finish(expr))
}

struct Parser<'a> {
    tz: Tokenizer<'a>,
    token: usize,
    /// The type of `token`: most of the questions asked about it end there.
    cur: TT,
    /// The value of `token` when it is one of the fixed spellings (punctuation, an operator,
    /// a keyword, an atom).
    cur_static: Option<&'static str>,
    prev: Option<usize>,
    peeked: Option<usize>,
    started: bool,
    in_function: i32,
    in_async: i32,
    in_generator: i32,
    in_directives: bool,
    in_loop: i32,
    in_class: bool,
    /// The first token of the toplevel statement being read: an `import` or `export` elsewhere
    /// is an error of the scope pass.
    top_stmt: usize,
    /// An error terser throws after the parse, when it prints (or reads) what the parse made:
    /// it is the result of the parse unless the parse fails.
    deferred: Option<ParseError>,
    /// Templates with a segment that is a number (`${a 1 2}`): the print of one that is no tag
    /// or tagged template throws. The address of each node, until it is tagged.
    num_templates: PtrSet,
    /// The next `statement` is the body of `do`, `while` or `with`: terser calls the function
    /// without its token wrapper there (the name `statement` inside its own body is the inner
    /// function), so an `export` there keeps the start `export_statement` gave it.
    body_unwrapped: bool,
    /// How many labels were open where the innermost class static block starts, or `usize::MAX`
    /// outside one: a `break` or `continue` to an older label is an error of the scope pass.
    static_labels: usize,
    arrows_ok: bool,
    labels: Vec<LabelFrame>,
    /// `outer_comments_before_counts`, by the position of a `(` token.
    outer_counts: ast::fx::FxMap<u32, usize>,
    /// A parenthesized expression moved comments between tokens after nodes
    /// copied them: `parse` refreshes every node's tokens.
    comments_moved: bool,
    module: bool,
    bare_returns: bool,
    strict: bool,
}

#[derive(Clone)]
struct LabelFrame {
    name: String,
    continues: Vec<usize>,
}

/// What terser's `as_property_name` gives back.
enum PName {
    /// `[expr]`
    Computed(N),
    /// `*`, which terser returns as `null`.
    Star,
    /// A name; `ty` is the type of the token it came from (terser's `prev().type`).
    Name {
        name: String,
        ty: TT,
        quote: Option<char>,
    },
}

struct Tracker {
    names: HashSet<String>,
    duplicate: Option<usize>,
    default_assign: bool,
    spread: bool,
    strict: bool,
    is_param: bool,
    duplicates_ok: bool,
}

impl Tracker {
    fn new(is_param: bool, strict: bool, duplicates_ok: bool) -> Self {
        Self {
            names: HashSet::new(),
            duplicate: None,
            default_assign: false,
            spread: false,
            strict,
            is_param,
            duplicates_ok,
        }
    }
    fn is_strict(&self) -> bool {
        self.default_assign || self.spread || self.strict
    }
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, opts: &ParseOptions) -> Self {
        Self {
            tz: Tokenizer::new_with_filename(
                src,
                opts.html5_comments,
                opts.shebang,
                opts.source_file
                    .as_deref()
                    .or(opts.filename.as_deref())
                    .unwrap_or("0"),
            ),
            module: opts.module,
            bare_returns: opts.bare_returns,
            strict: opts.strict,
            token: 0,
            cur: TT::Eof,
            cur_static: None,
            prev: None,
            peeked: None,
            started: false,
            in_function: 0,
            in_async: -1,
            in_generator: -1,
            in_directives: true,
            in_loop: 0,
            in_class: false,
            top_stmt: usize::MAX,
            deferred: None,
            num_templates: PtrSet::default(),
            body_unwrapped: false,
            static_labels: usize::MAX,
            arrows_ok: true,
            labels: Vec::new(),
            outer_counts: Default::default(),
            comments_moved: false,
        }
    }

    fn parse_toplevel(&mut self) -> Result<N, ParseError> {
        self.bump()?;
        let start = self.token;
        self.tz.push_directives_stack();
        if self.module {
            self.tz.add_directive("use strict");
        }
        let mut body = Vec::new();
        while !self.is(TT::Eof, None) {
            let before = self.token;
            self.top_stmt = before;
            body.push(self.statement(false, false, false)?);
            if self.token == before {
                return Err(self.unexpected(self.token));
            }
        }
        self.tz.pop_directives_stack();
        let end = self.prev.unwrap_or(start);
        Ok(self.mk(Data::Toplevel { body }, start, end))
    }

    fn bump(&mut self) -> Result<(), ParseError> {
        if self.started {
            self.prev = Some(self.token);
        }
        if self.peeked.is_none() {
            let t = self.tz.next_token_plain().map_err(|e| self.perr(e))?;
            self.peeked = Some(t);
        }
        self.token = self.peeked.take().unwrap();
        self.cur = self.tz.kind(self.token);
        self.cur_static = self.tz.static_val(self.token);
        if self.in_directives {
            self.in_directives = self.cur == TT::Str || self.is(TT::Punc, Some(";"));
        }
        self.started = true;
        Ok(())
    }

    fn peek_tok(&mut self) -> Result<usize, ParseError> {
        if self.peeked.is_none() {
            let t = self.tz.next_token_plain().map_err(|e| self.perr(e))?;
            self.peeked = Some(t);
        }
        Ok(self.peeked.unwrap())
    }

    fn ty(&self) -> &'static str {
        self.tz.ty(self.token)
    }
    fn kind(&self) -> TT {
        self.cur
    }
    fn sval(&self) -> String {
        self.tz.val_str(self.token)
    }
    /// The token's value when it is text (not a number, not `eof`), else "": for comparing
    /// with a spelling.
    fn tv(&self) -> &str {
        match self.cur_static {
            Some(s) => s,
            None => self.tz.str_val(self.token).unwrap_or(""),
        }
    }
    #[inline(always)]
    fn is(&self, ty: TT, val: Option<&str>) -> bool {
        if self.cur != ty {
            return false;
        }
        match (val, self.cur_static) {
            (None, _) => true,
            (Some(v), Some(s)) => s == v,
            (Some(v), None) => self.tz.val_is(self.token, v),
        }
    }
    #[inline(always)]
    fn is_at(&self, idx: usize, ty: TT, val: Option<&str>) -> bool {
        if self.tz.kind(idx) != ty {
            return false;
        }
        match val {
            None => true,
            Some(v) => self.tz.val_is(idx, v),
        }
    }
    fn perr(&self, e: PErr) -> ParseError {
        ParseError {
            name: SYNTAX,
            message: e.message,
            line: e.line,
            col: e.col,
            pos: e.pos,
        }
    }
    fn at(&self, msg: impl Into<String>, idx: usize) -> ParseError {
        let (line, col) = self.tz.line_col(idx);
        ParseError {
            name: SYNTAX,
            message: msg.into(),
            line,
            col,
            pos: self.tz.tokpos(),
        }
    }
    /// `croak(msg, token.line, token.col, token.pos)`: the position is the token's own.
    fn at_own(&self, msg: impl Into<String>, idx: usize) -> ParseError {
        let (line, col) = self.tz.line_col(idx);
        ParseError {
            name: SYNTAX,
            message: msg.into(),
            line,
            col,
            pos: self.tz.tok_pos(idx),
        }
    }
    /// terser `croak(msg)`: at the token the tokenizer read last, which is the peeked one
    /// while a peek is held.
    fn croak(&self, msg: impl Into<String>) -> ParseError {
        let (line, col, pos) = self.tz.last_tok();
        ParseError {
            name: SYNTAX,
            message: msg.into(),
            line,
            col,
            pos,
        }
    }
    fn unexpected(&self, idx: usize) -> ParseError {
        let ty = self.tz.ty(idx);
        let val = self.tz.val_str(idx);
        self.at(format!("Unexpected token: {ty} ({val})"), idx)
    }
    fn unexpected_tok(&self, tok: &Rc<ast::Tok>) -> ParseError {
        match self.tz.index_of_tok(tok) {
            Some(idx) => self.unexpected(idx),
            None => ParseError {
                name: SYNTAX,
                message: "Unexpected token".into(),
                line: tok.line,
                col: tok.col,
                pos: self.tz.tokpos(),
            },
        }
    }
    fn expect(&mut self, ty: TT, val: &str) -> Result<(), ParseError> {
        if self.is(ty, Some(val)) {
            self.bump()?;
            Ok(())
        } else {
            let got_ty = self.ty();
            let got = self.sval();
            let ty = ty.name();
            Err(self.at(
                format!("Unexpected token {got_ty} «{got}», expected {ty} «{val}»"),
                self.token,
            ))
        }
    }
    fn expect_punc(&mut self, p: &str) -> Result<(), ParseError> {
        self.expect(TT::Punc, p)
    }

    fn mk(&mut self, data: Data, start: usize, end: usize) -> N {
        let s = self.tz.tok_rc(start);
        let e = if end == start {
            Rc::clone(&s)
        } else {
            self.tz.tok_rc(end)
        };
        Node::spanned(Some(s), Some(e), data)
    }

    fn can_asi(&self) -> bool {
        !self.strict
            && (self.is(TT::Eof, None)
                || self.is(TT::Punc, Some("}"))
                || self.tz.has_newline_before(self.token))
    }
    fn semicolon(&mut self, optional: bool) -> Result<(), ParseError> {
        if self.is(TT::Punc, Some(";")) {
            self.bump()?;
        } else if !optional && !self.can_asi() {
            return Err(self.unexpected(self.token));
        }
        Ok(())
    }
    fn in_generator(&self) -> bool {
        self.in_generator == self.in_function
    }
    fn can_await(&self) -> bool {
        self.in_async == self.in_function
            || (self.in_function == 0 && self.tz.has_directive("use strict"))
    }

    fn handle_regexp(&mut self) -> Result<(), ParseError> {
        if self.is(TT::Operator, Some("/")) || self.is(TT::Operator, Some("/=")) {
            let v = self.sval();
            let rest = if v.len() > 1 {
                v[1..].to_string()
            } else {
                String::new()
            };
            self.peeked = None;
            self.token = self.tz.next_token(Some(rest)).map_err(|e| self.perr(e))?;
            self.cur = self.tz.kind(self.token);
            self.cur_static = self.tz.static_val(self.token);
        }
        Ok(())
    }

    fn statement(
        &mut self,
        export_default: bool,
        for_body: bool,
        if_body: bool,
    ) -> Result<N, ParseError> {
        let start = self.token;
        let unwrapped = std::mem::replace(&mut self.body_unwrapped, false);
        self.handle_regexp()?;
        let node = self.statement_inner(export_default, for_body, if_body)?;
        if unwrapped && matches!(node.data, Data::Export { .. }) {
            return Ok(node);
        }
        let end = self.prev.unwrap_or(start);
        let mut node = self.restamp(node, start, end);
        // The inner statement parser is called directly for do/while/with bodies.
        // Keep the token for diagnostics and comments, but omit its mapping.
        if unwrapped
            && matches!(
                node.data,
                Data::Do { .. }
                    | Data::While { .. }
                    | Data::Break { .. }
                    | Data::Continue { .. }
                    | Data::If { .. }
                    | Data::Throw { .. }
                    | Data::Return { .. }
                    | Data::Debugger
            )
        {
            if let Some(token) = Rc::get_mut(&mut node).and_then(|node| node.start.as_mut()) {
                Rc::make_mut(token).omit_mapping = true;
            }
        }
        Ok(node)
    }

    fn stamp_start(&mut self, node: N, start: usize) -> N {
        let mut node = node;
        if let Some(n) = Rc::get_mut(&mut node) {
            n.start = Some(self.tz.tok_rc(start));
        }
        node
    }

    /// `annotate(node, before_token)` with `outer_comments_before_counts` and the
    /// token's comments as they are now.
    fn annotate(&self, node: &N, before: Option<&ast::Tok>) {
        let Some(tok) = before else { return };
        let comments = match self.tz.index_of_pos(tok.pos) {
            Some(idx) => self.tz.comments_before(idx),
            None => &tok.comments_before[..],
        };
        if comments.is_empty() {
            return;
        }
        let outer = self.outer_counts.get(&tok.pos).copied();
        annotate(node, comments, outer)
    }

    /// The comment moves of a parenthesized expression in terser's `expr_atom`:
    /// the comments before `(` go in front of the expression's own (one shared
    /// list), the first comment takes the `(`'s newline, and the comments after
    /// `)` go after the expression's last token. `inner_start` / `inner_end` are
    /// the expression's tokens before `ex.start = start` / `ex.end = end`.
    fn move_paren_comments(
        &mut self,
        paren: usize,
        inner_start: Option<usize>,
        end: usize,
        inner_end: Option<usize>,
    ) {
        if let Some(s) = inner_start {
            let outer = self.tz.comments_before_len(paren);
            self.outer_counts.insert(self.tz.pos_of(paren), outer);
            if outer > 0
                || self.tz.comments_before_len(s) > 0
                || self.tz.comments_after_len(s) > 0
                || s == paren
            {
                self.comments_moved = true;
            }
            self.tz.merge_comments_before(paren, s);
            if outer == 0
                && self.tz.comments_before_len(paren) > 0
                && self.tz.first_comment_nlb(paren) == Some(false)
            {
                let nlb = self.tz.nlb(paren);
                self.tz.set_first_comment_nlb(paren, nlb);
                self.tz.set_nlb(paren, false);
            }
            self.tz.alias_comments_after(paren, s);
        }
        if let Some(e) = inner_end {
            if self.tz.comments_before_len(e) > 0
                || self.tz.comments_after_len(end) > 0
                || self.tz.comments_before_len(end) > 0
            {
                self.comments_moved = true;
            }
            self.tz.alias_comments_before(end, e);
            self.tz.merge_comments_after(end, e);
        }
    }

    /// Every node's tokens as the token table holds them at the end of the parse:
    /// terser's nodes share mutable token objects, the port's copy them. Only after a
    /// parenthesized expression moved comments, and only the nodes whose copies are out of
    /// date (or under which one is) are rebuilt.
    fn finish(&mut self, top: N) -> N {
        if !self.comments_moved {
            return top;
        }
        let (stale, at) = self.tz.stale_snaps();
        if stale.is_empty() {
            return top;
        }
        let mut dirty = PtrSet::default();
        Self::mark_dirty(&top, &stale, Some(&at), &mut dirty);
        #[cfg(debug_assertions)]
        {
            let mut all = PtrSet::default();
            Self::mark_dirty(&top, &stale, None, &mut all);
            assert!(
                all == dirty,
                "finish: the pruned search missed a node that holds an out-of-date token"
            );
        }
        if dirty.is_empty() {
            return top;
        }
        self.refresh_tokens(&top, &stale, &dirty, &mut PtrMap::default())
    }

    fn stale_tok(tok: &Option<Rc<ast::Tok>>, stale: &PtrMap<usize>) -> Option<usize> {
        stale.get(&(Rc::as_ptr(tok.as_ref()?) as usize)).copied()
    }

    /// The nodes that hold an out-of-date token, and their ancestors. `at` (the positions of
    /// the tokens in question) limits the search in lists; `None` searches everything.
    fn mark_dirty(n: &N, stale: &PtrMap<usize>, at: Option<&[u32]>, dirty: &mut PtrSet) -> bool {
        let key = Rc::as_ptr(n) as usize;
        if dirty.contains(&key) {
            return true;
        }
        let mut any =
            Self::stale_tok(&n.start, stale).is_some() || Self::stale_tok(&n.end, stale).is_some();
        let Some(at) = at else {
            ast::transform_children(n, &mut |c| any |= Self::mark_dirty(c, stale, None, dirty));
            if any {
                dirty.insert(key);
            }
            return any;
        };
        let mut one = |c: &N, dirty: &mut PtrSet| Self::mark_dirty(c, stale, Some(at), dirty);
        match &n.data {
            Data::Toplevel { body }
            | Data::Block { body }
            | Data::Default { body }
            | Data::StaticBlock { body } => {
                any |= Self::mark_list(body, stale, at, dirty);
            }
            Data::Func {
                kind: _,
                name,
                args,
                body,
                async_: _,
                generator: _,
            } => {
                if let Some(name) = name {
                    any |= one(name, dirty);
                }
                for a in args {
                    any |= one(a, dirty);
                }
                any |= Self::mark_list(body, stale, at, dirty);
            }
            Data::Case { expr, body } | Data::Switch { expr, body } => {
                any |= one(expr, dirty);
                any |= Self::mark_list(body, stale, at, dirty);
            }
            Data::Array { elements: list }
            | Data::Object { props: list }
            | Data::Seq { exprs: list } => {
                any |= Self::mark_list(list, stale, at, dirty);
            }
            Data::Call {
                expr,
                args,
                optional: _,
                is_new: _,
            } => {
                any |= one(expr, dirty);
                any |= Self::mark_list(args, stale, at, dirty);
            }
            Data::Class {
                stmt: _,
                name,
                extends,
                props,
            } => {
                for c in [name, extends].into_iter().flatten() {
                    any |= one(c, dirty);
                }
                any |= Self::mark_list(props, stale, at, dirty);
            }
            _ => ast::transform_children(n, &mut |c| {
                any |= Self::mark_dirty(c, stale, Some(at), dirty)
            }),
        }
        if any {
            dirty.insert(key);
        }
        any
    }

    /// [`Parser::mark_dirty`] on the elements of a list that was parsed in order (statements,
    /// arguments, elements, properties). The nodes of an element are made of its own tokens,
    /// the last token before it and the first after it, so with the elements' start positions
    /// in order, an element can only hold a token that lies between the start of the element
    /// before it and the start of the second element after it.
    fn mark_list(list: &[N], stale: &PtrMap<usize>, at: &[u32], dirty: &mut PtrSet) -> bool {
        let start = |c: &N| c.start.as_ref().map(|t| t.pos);
        let in_order = list.iter().all(|c| c.start.is_some())
            && list.windows(2).all(|w| start(&w[0]) < start(&w[1]));
        let mut any = false;
        for (j, c) in list.iter().enumerate() {
            let visit = !in_order || {
                let lo = if j == 0 {
                    0
                } else {
                    start(&list[j - 1]).unwrap_or(0)
                };
                let hi = list.get(j + 2).and_then(start);
                let i = at.partition_point(|&p| p < lo);
                i < at.len() && hi.is_none_or(|h| at[i] < h)
            };
            if visit {
                any |= Self::mark_dirty(c, stale, Some(at), dirty);
            }
        }
        any
    }

    fn refresh_tokens(
        &mut self,
        n: &N,
        stale: &PtrMap<usize>,
        dirty: &PtrSet,
        memo: &mut PtrMap<N>,
    ) -> N {
        let key = Rc::as_ptr(n) as usize;
        if !dirty.contains(&key) {
            return Rc::clone(n);
        }
        if let Some(done) = memo.get(&key) {
            return done.clone();
        }
        let mut out = ast::map_children(n, &mut |c| self.refresh_tokens(c, stale, dirty, memo));
        if let Some(node) = Rc::get_mut(&mut out) {
            if let Some(idx) = Self::stale_tok(&node.start, stale) {
                node.start = Some(self.tz.tok_rc(idx));
            }
            if let Some(idx) = Self::stale_tok(&node.end, stale) {
                node.end = Some(self.tz.tok_rc(idx));
            }
        }
        memo.insert(key, out.clone());
        out
    }

    fn restamp(&mut self, node: N, start: usize, end: usize) -> N {
        let mut node = node;
        if let Some(n) = Rc::get_mut(&mut node) {
            n.start = Some(self.tz.tok_rc(start));
            n.end = Some(self.tz.tok_rc(end));
        }
        node
    }

    fn statement_inner(
        &mut self,
        export_default: bool,
        for_body: bool,
        if_body: bool,
    ) -> Result<N, ParseError> {
        match self.kind() {
            TT::Str => {
                if self.in_directives {
                    let pk = self.peek_tok()?;
                    // Peek can overwrite LATEST_RAW; terser checks after the peek.
                    let raw_has_backslash = self.tz.latest_raw_has_backslash();
                    let ends = self.is_at(pk, TT::Punc, Some(";"))
                        || self.is_at(pk, TT::Punc, Some("}"))
                        || self.tz.has_newline_before(pk)
                        || self.is_at(pk, TT::Eof, None);
                    if !raw_has_backslash && ends {
                        let dir = self.sval();
                        self.tz.add_directive(&dir);
                    } else {
                        self.in_directives = false;
                    }
                }
                let dir = self.in_directives;
                let stat = self.simple_statement()?;
                if dir {
                    if let Data::Simple { body } = &stat.data {
                        if let Data::String {
                            value,
                            quote,
                            units,
                        } = &body.data
                        {
                            return Ok(self.mk(
                                Data::Directive {
                                    value: value.clone(),
                                    quote: *quote,
                                    units: units.clone(),
                                },
                                body.start
                                    .as_ref()
                                    .map(|_| self.prev.unwrap_or(self.token))
                                    .unwrap_or(self.token),
                                self.prev.unwrap_or(self.token),
                            ));
                        }
                    }
                }
                Ok(stat)
            }
            TT::Num | TT::BigInt | TT::Regexp | TT::Operator | TT::Atom | TT::TemplateHead => {
                self.simple_statement()
            }
            TT::Name => {
                let v = self.sval();
                let pk = self.peek_tok()?;
                if v == "async" && self.is_at(pk, TT::Keyword, Some("function")) {
                    self.bump()?;
                    self.bump()?;
                    if for_body {
                        return Err(self.croak("functions are not allowed as the body of a loop"));
                    }
                    return self.function(FuncKind::Decl, false, true, export_default);
                }
                if v == "import"
                    && !self.is_at(pk, TT::Punc, Some("("))
                    && !self.is_at(pk, TT::Punc, Some("."))
                {
                    if self.token != self.top_stmt {
                        // Not a toplevel statement: the scope pass throws if its scope is no toplevel.
                        ast::note_early_check();
                    }
                    self.bump()?;
                    let node = self.import_statement()?;
                    self.semicolon(false)?;
                    return Ok(node);
                }
                if v == "using" && self.is_at(pk, TT::Name, None) && !self.tz.has_newline_before(pk)
                {
                    self.bump()?;
                    let node = self.using_decl(false)?;
                    self.semicolon(false)?;
                    return Ok(node);
                }
                if v == "await"
                    && self.can_await()
                    && self.is_at(pk, TT::Name, Some("using"))
                    && !self.tz.has_newline_before(pk)
                {
                    let (ch, pos) = self.tz.peek_next_token_start_or_newline();
                    if self.tz.ch_starts_binding_identifier(ch.as_deref(), pos) {
                        self.bump()?;
                        let node = self.await_using(false)?;
                        self.semicolon(false)?;
                        return Ok(node);
                    }
                }
                if self.is_at(pk, TT::Punc, Some(":")) {
                    self.labeled()
                } else {
                    self.simple_statement()
                }
            }
            TT::PrivateName => {
                if !self.in_class {
                    return Err(self.croak("Private field must be used in an enclosing class"));
                }
                self.simple_statement()
            }
            TT::Punc => match self.tv() {
                "{" => {
                    let start = self.token;
                    let body = self.block()?;
                    let end = self.prev.unwrap_or(start);
                    Ok(self.mk(Data::Block { body }, start, end))
                }
                "[" | "(" => self.simple_statement(),
                ";" => {
                    self.in_directives = false;
                    let t = self.token;
                    self.bump()?;
                    Ok(self.mk(Data::Empty, t, t))
                }
                _ => Err(self.unexpected(self.token)),
            },
            TT::Keyword => match self.tv() {
                "break" => {
                    self.bump()?;
                    self.break_cont(true)
                }
                "continue" => {
                    self.bump()?;
                    self.break_cont(false)
                }
                "debugger" => {
                    let t = self.token;
                    self.bump()?;
                    self.semicolon(false)?;
                    Ok(self.mk(Data::Debugger, t, self.prev.unwrap_or(t)))
                }
                "do" => {
                    self.bump()?;
                    self.in_loop += 1;
                    self.body_unwrapped = true;
                    let body = self.statement(false, false, false)?;
                    self.in_loop -= 1;
                    self.expect(TT::Keyword, "while")?;
                    self.expect_punc("(")?;
                    let cond = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    self.semicolon(true)?;
                    Ok(self.mk(
                        Data::Do { body, cond },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "while" => {
                    self.bump()?;
                    self.expect_punc("(")?;
                    let cond = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    self.in_loop += 1;
                    self.body_unwrapped = true;
                    let body = self.statement(false, true, false)?;
                    self.in_loop -= 1;
                    Ok(self.mk(
                        Data::While { cond, body },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "for" => {
                    self.bump()?;
                    self.for_stmt()
                }
                "class" => {
                    self.bump()?;
                    if for_body {
                        return Err(self.croak("classes are not allowed as the body of a loop"));
                    }
                    if if_body {
                        return Err(self.croak("classes are not allowed as the body of an if"));
                    }
                    self.class_decl(true, export_default)
                }
                "function" => {
                    self.bump()?;
                    if for_body {
                        return Err(self.croak("functions are not allowed as the body of a loop"));
                    }
                    if if_body {
                        // The scope pass binds it in the scope of the `if`; the compressor's own
                        // scopes differ for this (rare) form.
                        ast::note_early_check();
                    }
                    self.function(FuncKind::Decl, false, false, export_default)
                }
                "if" => {
                    self.bump()?;
                    self.if_stmt()
                }
                "return" => {
                    if self.in_function == 0 && !self.bare_returns {
                        return Err(self.croak("'return' outside of function"));
                    }
                    self.bump()?;
                    let value = if self.is(TT::Punc, Some(";")) {
                        self.bump()?;
                        None
                    } else if !self.can_asi() {
                        let v = self.expression(true, false)?;
                        self.semicolon(false)?;
                        Some(v)
                    } else {
                        None
                    };
                    Ok(self.mk(
                        Data::Return { value },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "switch" => {
                    self.bump()?;
                    self.expect_punc("(")?;
                    let expr = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    let body = self.switch_body()?;
                    Ok(self.mk(
                        Data::Switch { expr, body },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "throw" => {
                    self.bump()?;
                    if self.tz.has_newline_before(self.token) {
                        return Err(self.croak("Illegal newline after 'throw'"));
                    }
                    let value = self.expression(true, false)?;
                    self.semicolon(false)?;
                    Ok(self.mk(
                        Data::Throw { value },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "try" => {
                    self.bump()?;
                    self.try_stmt()
                }
                "var" => {
                    self.bump()?;
                    let node = self.var_decl(DefKind::Var, false, false)?;
                    self.semicolon(false)?;
                    Ok(node)
                }
                "let" => {
                    self.bump()?;
                    let node = self.var_decl(DefKind::Let, false, false)?;
                    self.semicolon(false)?;
                    Ok(node)
                }
                "const" => {
                    self.bump()?;
                    let node = self.var_decl(DefKind::Const, false, false)?;
                    self.semicolon(false)?;
                    Ok(node)
                }
                "with" => {
                    if self.tz.has_directive("use strict") {
                        return Err(self.croak("Strict mode may not include a with statement"));
                    }
                    self.bump()?;
                    self.expect_punc("(")?;
                    let expr = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    self.body_unwrapped = true;
                    let body = self.statement(false, false, false)?;
                    Ok(self.mk(
                        Data::With { expr, body },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                }
                "export" => {
                    let pk = self.peek_tok()?;
                    if !self.is_at(pk, TT::Punc, Some("(")) {
                        if self.token != self.top_stmt {
                            ast::note_early_check();
                        }
                        self.bump()?;
                        let node = self.export_statement()?;
                        if self.is(TT::Punc, Some(";")) {
                            self.semicolon(false)?;
                        }
                        return Ok(node);
                    }
                    Err(self.unexpected(self.token))
                }
                _ => Err(self.unexpected(self.token)),
            },
            _ => Err(self.unexpected(self.token)),
        }
    }

    fn simple_statement(&mut self) -> Result<N, ParseError> {
        let body = self.expression(true, false)?;
        self.semicolon(false)?;
        Ok(self.mk(
            Data::Simple { body },
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn labeled(&mut self) -> Result<N, ParseError> {
        let label = self.symbol(SymKind::Label)?;
        let name = match &label.data {
            Data::Symbol { name, .. } => name.clone(),
            Data::This => "this".to_string(),
            Data::Super => "super".to_string(),
            _ => String::new(),
        };
        if name == "await" && self.in_async == self.in_function && self.in_function != 0 {
            return Err(self.at(
                "await cannot be used as label inside async function",
                self.prev.unwrap_or(self.token),
            ));
        }
        if self.labels.iter().any(|l| l.name == name) {
            return Err(self.croak(format!("Label {name} defined twice")));
        }
        self.expect_punc(":")?;
        self.labels.push(LabelFrame {
            name: name.clone(),
            continues: Vec::new(),
        });
        let body = self.statement(false, false, false)?;
        let frame = self.labels.pop().unwrap();
        if !is_iteration(&body) && matches!(label.data, Data::This | Data::Super) {
            // `label.references.forEach`: `AST_This` and `AST_Super` have no `references`.
            return Err(thrown(
                "TypeError",
                "Cannot read properties of undefined (reading 'forEach')",
            ));
        }
        if !is_iteration(&body) {
            if let Some(tok) = frame.continues.first().copied() {
                return Err(self.at_own(
                    format!("Continue label `{name}` refers to non-IterationStatement."),
                    tok,
                ));
            }
        }
        Ok(self.mk(
            Data::Labeled { label, body },
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn break_cont(&mut self, is_break: bool) -> Result<N, ParseError> {
        let label = if !self.can_asi() && self.is(TT::Name, None) {
            let idx = self.token;
            let node = self.symbol(SymKind::LabelRef)?;
            let lname = match &node.data {
                Data::Symbol { name, .. } => name.clone(),
                Data::This => "this".to_string(),
                Data::Super => "super".to_string(),
                _ => String::new(),
            };
            if let Some(at) = self.labels.iter().rposition(|l| l.name == lname) {
                if at < self.static_labels {
                    // The label is outside the class static block this is in: the scope pass
                    // starts its labels again there, and throws.
                    ast::note_early_check();
                }
                if !is_break {
                    self.labels[at].continues.push(idx);
                }
            } else {
                return Err(self.croak(format!("Undefined label {lname}")));
            }
            Some(node)
        } else {
            None
        };
        if label.is_none() && self.in_loop == 0 {
            let word = if is_break { "Break" } else { "Continue" };
            return Err(self.croak(format!("{word} not inside a loop or switch")));
        }
        self.semicolon(false)?;
        let data = if is_break {
            Data::Break { label }
        } else {
            Data::Continue { label }
        };
        Ok(self.mk(
            data,
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn switch_like(&self) -> bool {
        false
    }

    fn block(&mut self) -> Result<Vec<N>, ParseError> {
        self.expect_punc("{")?;
        let mut body = Vec::new();
        while !self.is(TT::Punc, Some("}")) {
            if self.is(TT::Eof, None) {
                return Err(self.unexpected(self.token));
            }
            let before = self.token;
            body.push(self.statement(false, false, false)?);
            if self.token == before {
                return Err(self.unexpected(self.token));
            }
        }
        self.bump()?;
        Ok(body)
    }

    fn if_stmt(&mut self) -> Result<N, ParseError> {
        self.expect_punc("(")?;
        let cond = self.expression(true, false)?;
        self.expect_punc(")")?;
        let body = self.statement(false, false, true)?;
        let alt = if self.is(TT::Keyword, Some("else")) {
            self.bump()?;
            Some(self.statement(false, false, true)?)
        } else {
            None
        };
        Ok(self.mk(
            Data::If { cond, body, alt },
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn switch_body(&mut self) -> Result<Vec<N>, ParseError> {
        self.expect_punc("{")?;
        let mut body = Vec::new();
        self.in_loop += 1;
        while !self.is(TT::Punc, Some("}")) {
            if self.is(TT::Eof, None) {
                return Err(self.unexpected(self.token));
            }
            if self.is(TT::Keyword, Some("case")) {
                let start = self.token;
                self.bump()?;
                let expr = self.expression(true, false)?;
                self.expect_punc(":")?;
                let stmts = self.switch_stmts()?;
                body.push(self.mk(
                    Data::Case { expr, body: stmts },
                    start,
                    self.prev.unwrap_or(start),
                ));
            } else if self.is(TT::Keyword, Some("default")) {
                let start = self.token;
                self.bump()?;
                self.expect_punc(":")?;
                let stmts = self.switch_stmts()?;
                body.push(self.mk(
                    Data::Default { body: stmts },
                    start,
                    self.prev.unwrap_or(start),
                ));
            } else {
                return Err(self.unexpected(self.token));
            }
        }
        self.in_loop -= 1;
        self.expect_punc("}")?;
        Ok(body)
    }

    fn switch_stmts(&mut self) -> Result<Vec<N>, ParseError> {
        let mut stmts = Vec::new();
        while !self.is(TT::Punc, Some("}"))
            && !self.is(TT::Keyword, Some("case"))
            && !self.is(TT::Keyword, Some("default"))
        {
            let before = self.token;
            stmts.push(self.statement(false, false, false)?);
            if self.token == before {
                return Err(self.unexpected(self.token));
            }
        }
        Ok(stmts)
    }

    fn try_stmt(&mut self) -> Result<N, ParseError> {
        let body_stmts = self.block()?;
        let start_body = self.prev.unwrap_or(self.token);
        let body = self.mk(Data::Block { body: body_stmts }, start_body, start_body);
        let catch = if self.is(TT::Keyword, Some("catch")) {
            let start = self.token;
            self.bump()?;
            let arg = if self.is(TT::Punc, Some("{")) {
                None
            } else {
                self.expect_punc("(")?;
                let mut tr = Tracker::new(true, self.tz.has_directive("use strict"), false);
                let a = self.parameter(&mut tr, SymKind::Catch)?;
                self.expect_punc(")")?;
                Some(a)
            };
            let stmts = self.block()?;
            let bstart = self.prev.unwrap_or(start);
            let b = self.mk(Data::Block { body: stmts }, bstart, bstart);
            Some(self.mk(
                Data::Catch { arg, body: b },
                start,
                self.prev.unwrap_or(start),
            ))
        } else {
            None
        };
        let finally = if self.is(TT::Keyword, Some("finally")) {
            let start = self.token;
            self.bump()?;
            let stmts = self.block()?;
            let block = self.mk(
                Data::Block { body: stmts },
                start,
                self.prev.unwrap_or(start),
            );
            Some(self.mk(
                Data::Finally { body: block },
                start,
                self.prev.unwrap_or(start),
            ))
        } else {
            None
        };
        if catch.is_none() && finally.is_none() {
            return Err(self.croak("Missing catch/finally blocks"));
        }
        Ok(self.mk(
            Data::Try {
                body,
                catch,
                finally,
            },
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn for_stmt(&mut self) -> Result<N, ParseError> {
        let mut await_tok = None;
        if self.is(TT::Name, Some("await")) {
            if !self.can_await() {
                return Err(self.at("`for await` invalid in this context", self.token));
            }
            await_tok = Some(self.token);
            self.bump()?;
        }
        self.expect_punc("(")?;
        let mut init = None;
        if !self.is(TT::Punc, Some(";")) {
            if self.is(TT::Keyword, Some("var")) {
                self.bump()?;
                init = Some(self.var_decl(DefKind::Var, true, false)?);
            } else if self.is(TT::Keyword, Some("let")) {
                self.bump()?;
                init = Some(self.var_decl(DefKind::Let, true, false)?);
            } else if self.is(TT::Keyword, Some("const")) {
                self.bump()?;
                init = Some(self.var_decl(DefKind::Const, true, false)?);
            } else if self.is(TT::Name, Some("using")) {
                let pk = self.peek_tok()?;
                let take = self.is_at(pk, TT::Name, None)
                    && (self.tz.str_val(pk) != Some("of") || {
                        let (ch, _) = self.tz.peek_next_token_start_or_newline();
                        ch.as_deref() == Some("=")
                    });
                if take {
                    self.bump()?;
                    init = Some(self.using_decl(true)?);
                } else {
                    init = Some(self.expression(true, true)?);
                }
            } else if self.is(TT::Name, Some("await")) && self.can_await() && {
                let pk = self.peek_tok()?;
                self.is_at(pk, TT::Name, Some("using"))
            } {
                self.bump()?;
                init = Some(self.await_using(true)?);
            } else {
                init = Some(self.expression(true, true)?);
            }
            let is_in = self.is(TT::Operator, Some("in"));
            let is_of = self.is(TT::Name, Some("of"));
            if let (Some(tok), false) = (await_tok, is_of) {
                return Err(self.at("`for await` invalid in this context", tok));
            }
            if is_in || is_of {
                if let Some(init_node) = &init {
                    if let Data::Defs { defs, kind, .. } = &init_node.data {
                        if defs.len() > 1 {
                            return Err(self.at_node(
                                init_node,
                                "Only one variable declaration allowed in for..in loop",
                            ));
                        }
                        if is_in && *kind == DefKind::Using {
                            return Err(self
                                .at_node(init_node, "Invalid using declaration in for..in loop"));
                        }
                    } else if !is_assignable(init_node) {
                        let d = self.to_destructuring(init_node.clone())?;
                        if !matches!(d.data, Data::Destructuring { .. }) {
                            return Err(self.at_node(&d, "Invalid left-hand side in for..in loop"));
                        }
                        init = Some(d);
                    }
                }
                self.bump()?;
                let init =
                    init.ok_or_else(|| self.croak("Invalid left-hand side in for..in loop"))?;
                let object = self.expression(true, false)?;
                self.expect_punc(")")?;
                self.in_loop += 1;
                let body = self.statement(false, true, false)?;
                self.in_loop -= 1;
                return if is_in {
                    Ok(self.mk(
                        Data::ForIn { init, object, body },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                } else {
                    Ok(self.mk(
                        Data::ForOf {
                            init,
                            object,
                            body,
                            await_: await_tok.is_some(),
                        },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                };
            }
        } else if let Some(tok) = await_tok {
            return Err(self.at("`for await` invalid in this context", tok));
        }
        self.expect_punc(";")?;
        let cond = if self.is(TT::Punc, Some(";")) {
            None
        } else {
            Some(self.expression(true, false)?)
        };
        self.expect_punc(";")?;
        let step = if self.is(TT::Punc, Some(")")) {
            None
        } else {
            Some(self.expression(true, false)?)
        };
        self.expect_punc(")")?;
        self.in_loop += 1;
        let body = self.statement(false, true, false)?;
        self.in_loop -= 1;
        Ok(self.mk(
            Data::For {
                init,
                cond,
                step,
                body,
            },
            self.prev.unwrap_or(self.token),
            self.prev.unwrap_or(self.token),
        ))
    }

    fn var_decl(&mut self, kind: DefKind, no_in: bool, await_: bool) -> Result<N, ParseError> {
        let sym = match kind {
            DefKind::Var => SymKind::Var,
            DefKind::Let => SymKind::Let,
            DefKind::Const => SymKind::Const,
            DefKind::Using => SymKind::Using,
        };
        let start = self.prev.unwrap_or(self.token);
        let defs = self.vardefs(no_in, kind, sym, false)?;
        Ok(self.mk(
            Data::Defs { kind, defs, await_ },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn using_decl(&mut self, no_in: bool) -> Result<N, ParseError> {
        // The compressor binds a `using` name as a `var`: its redeclarations are not seen there.
        ast::note_early_check();
        self.var_decl(DefKind::Using, no_in, false)
    }

    fn await_using(&mut self, no_in: bool) -> Result<N, ParseError> {
        // Caller already consumed `await`. The declaration starts there.
        ast::note_early_check();
        let start = self.prev.unwrap_or(self.token);
        self.bump()?;
        let defs = self.vardefs(no_in, DefKind::Using, SymKind::Using, true)?;
        Ok(self.mk(
            Data::Defs {
                kind: DefKind::Using,
                defs,
                await_: true,
            },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn vardefs(
        &mut self,
        no_in: bool,
        kind: DefKind,
        sym: SymKind,
        await_: bool,
    ) -> Result<Vec<N>, ParseError> {
        let mut defs = Vec::new();
        loop {
            let start = self.token;
            if self.is(TT::Punc, Some("{")) || self.is(TT::Punc, Some("[")) {
                // `var { a } = b`: no check of the name, none of the initializer.
                let name = self.binding(
                    sym,
                    &mut Tracker::new(
                        false,
                        self.tz.has_directive("use strict"),
                        kind == DefKind::Var,
                    ),
                )?;
                let value = if self.is(TT::Operator, Some("=")) {
                    self.bump()?;
                    Some(self.expression(false, no_in)?)
                } else {
                    None
                };
                defs.push(self.mk(
                    Data::VarDef { name, value },
                    start,
                    self.prev.unwrap_or(start),
                ));
            } else {
                let name = self.symbol(sym)?;
                let value = if self.is(TT::Operator, Some("=")) {
                    self.bump()?;
                    Some(self.expression(false, no_in)?)
                } else if !no_in && matches!(kind, DefKind::Const | DefKind::Using) {
                    let label = match kind {
                        DefKind::Using if await_ => "await using",
                        DefKind::Using => "using",
                        _ => "const",
                    };
                    return Err(self.croak(format!("Missing initializer in {label} declaration")));
                } else {
                    None
                };
                let def = self.mk(
                    Data::VarDef { name, value },
                    start,
                    self.prev.unwrap_or(start),
                );
                // Checked once the definition is built, after its value.
                if matches!(&def.data, Data::VarDef { name, .. } if matches!(&name.data, Data::Symbol { name, .. } if name == "import"))
                {
                    return Err(self.croak("Unexpected token: import"));
                }
                defs.push(def);
            }
            if !self.is(TT::Punc, Some(",")) {
                break;
            }
            self.bump()?;
        }
        Ok(defs)
    }

    fn function(
        &mut self,
        kind: FuncKind,
        generator: bool,
        async_: bool,
        export_default: bool,
    ) -> Result<N, ParseError> {
        let mut generator = generator;
        let mut kind = kind;
        if self.is(TT::Operator, Some("*")) {
            generator = true;
            self.bump()?;
        }
        let in_stmt = kind == FuncKind::Decl;
        let name = if self.is(TT::Name, None) {
            let name = self.symbol(if in_stmt {
                SymKind::Defun
            } else {
                SymKind::Lambda
            })?;
            // `!(name instanceof AST_SymbolDeclaration)`: `this` and `super` make other nodes.
            if matches!(name.data, Data::This | Data::Super) {
                return Err(self.unexpected(self.prev.unwrap_or(self.token)));
            }
            Some(name)
        } else {
            None
        };
        if in_stmt && name.is_none() {
            if export_default {
                kind = FuncKind::Expr;
            } else {
                return Err(self.unexpected(self.token));
            }
        }
        let start = self.token;
        let (args, body) = self.function_body(true, generator, async_, true, name.as_ref())?;
        Ok(self.mk(
            Data::Func {
                kind,
                name,
                args,
                body,
                async_,
                generator,
            },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn function_body(
        &mut self,
        block: bool,
        generator: bool,
        async_: bool,
        parse_params: bool,
        name: Option<&N>,
    ) -> Result<(Vec<N>, Vec<N>), ParseError> {
        let loop_ = self.in_loop;
        let labels = self.labels.clone();
        let static_labels = std::mem::replace(&mut self.static_labels, usize::MAX);
        let gen = self.in_generator;
        let asy = self.in_async;
        self.in_function += 1;
        if generator {
            self.in_generator = self.in_function;
        }
        if async_ {
            self.in_async = self.in_function;
        }
        let args = if parse_params {
            self.parameters()?
        } else {
            Vec::new()
        };
        if block {
            self.in_directives = true;
        }
        self.in_loop = 0;
        self.labels.clear();
        let body = if block {
            self.tz.push_directives_stack();
            let b = self.block()?;
            // The names are checked once the body is read, in its own context: a generator's
            // `yield`, a `"use strict"` of its own directives.
            if let Some(name) = name {
                self.verify_node(name)?;
            }
            for arg in &args {
                self.verify_node(arg)?;
            }
            self.tz.pop_directives_stack();
            b
        } else {
            let start = self.token;
            let value = self.expression(false, false)?;
            vec![self.mk(
                Data::Return { value: Some(value) },
                start,
                self.prev.unwrap_or(start),
            )]
        };
        self.in_function -= 1;
        self.in_loop = loop_;
        self.labels = labels;
        self.static_labels = static_labels;
        self.in_generator = gen;
        self.in_async = asy;
        Ok((args, body))
    }

    fn parameters(&mut self) -> Result<Vec<N>, ParseError> {
        let mut tr = Tracker::new(true, self.tz.has_directive("use strict"), false);
        self.expect_punc("(")?;
        let mut params = Vec::new();
        while !self.is(TT::Punc, Some(")")) {
            params.push(self.parameter(&mut tr, SymKind::Funarg)?);
            if !self.is(TT::Punc, Some(")")) {
                self.expect_punc(",")?;
            }
            if matches!(params.last().map(|p| &p.data), Some(Data::Spread { .. })) {
                break;
            }
        }
        self.bump()?;
        Ok(params)
    }

    /// terser `parameter(used_parameters, symbol_type)`: a function parameter or a catch
    /// parameter (`sym` `Catch`), with its default and rest forms.
    fn parameter(&mut self, tr: &mut Tracker, sym: SymKind) -> Result<N, ParseError> {
        let mut expand = None;
        if self.is(TT::Expand, None) {
            expand = Some(self.token);
            tr.spread = true;
            self.bump()?;
        }
        let mut param = self.binding(sym, tr)?;
        if self.is(TT::Operator, Some("=")) && expand.is_none() {
            tr.default_assign = true;
            let start = self.token_index_of(&param).unwrap_or(self.token);
            self.bump()?;
            let right = self.expression(false, false)?;
            param = self.mk(
                Data::DefaultAssign { left: param, right },
                start,
                self.prev.unwrap_or(self.token),
            );
        }
        if let Some(exp) = expand {
            if !self.is(TT::Punc, Some(")")) {
                return Err(self.unexpected(self.token));
            }
            param = self.mk(Data::Spread { expr: param }, exp, exp);
        }
        self.check_strict(tr)?;
        Ok(param)
    }

    fn check_strict(&self, tr: &Tracker) -> Result<(), ParseError> {
        if tr.is_strict() {
            if let Some(dup) = tr.duplicate {
                if !tr.duplicates_ok {
                    let name = self.tz.val_str(dup);
                    return Err(self.at(format!("Parameter {name} was used already"), dup));
                }
            }
        }
        Ok(())
    }

    /// `UsedParametersTracker.add_parameter(token)` for the token `tok`, which is the current one.
    fn add_parameter(&self, tr: &mut Tracker, tok: usize) -> Result<(), ParseError> {
        let name = self.tz.val_str(tok);
        if tr.names.contains(&name) {
            if tr.duplicate.is_none() {
                tr.duplicate = Some(tok);
            }
            return self.check_strict(tr);
        }
        if tr.is_param {
            match name.as_str() {
                "arguments" | "eval" | "yield" => {
                    if tr.strict {
                        return Err(self.at(
                            format!("Unexpected {name} identifier as parameter inside strict mode"),
                            tok,
                        ));
                    }
                }
                // The names `RESERVED_WORDS` holds that are not tokens of their own.
                "enum" | "import" | "super" | "this" => return Err(self.unexpected(self.token)),
                _ => {}
            }
        }
        tr.names.insert(name);
        Ok(())
    }

    /// terser `binding_element(used_parameters, symbol_type)`: a name, or an array or object
    /// pattern. The quirks are terser's: `is_expand` stays set once a `...` was read, so the
    /// elements after it are held to the rest rules too.
    fn binding(&mut self, sym: SymKind, tr: &mut Tracker) -> Result<N, ParseError> {
        let first_token = self.token;
        if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let mut names: Vec<N> = Vec::new();
            let mut first = true;
            let mut is_expand = false;
            let mut expand_token = first_token;
            while !self.is(TT::Punc, Some("]")) {
                if first {
                    first = false;
                } else {
                    self.expect_punc(",")?;
                }
                if self.is(TT::Expand, None) {
                    is_expand = true;
                    expand_token = self.token;
                    tr.spread = true;
                    self.bump()?;
                }
                if self.is(TT::Punc, None) {
                    match self.tv() {
                        "," => {
                            names.push(self.mk(Data::Hole, self.token, self.token));
                            continue;
                        }
                        "]" => {}
                        "[" | "{" => {
                            let b = self.binding(sym, tr)?;
                            names.push(b);
                        }
                        _ => return Err(self.unexpected(self.token)),
                    }
                } else if self.is(TT::Name, None) {
                    self.add_parameter(tr, self.token)?;
                    let s = self.symbol(sym)?;
                    names.push(s);
                } else {
                    return Err(self.croak("Invalid function parameter"));
                }
                if self.is(TT::Operator, Some("=")) && !is_expand {
                    tr.default_assign = true;
                    self.bump()?;
                    let right = self.expression(false, false)?;
                    if let Some(left) = names.pop() {
                        let start = self.token_index_of(&left).unwrap_or(first_token);
                        names.push(self.mk(
                            Data::DefaultAssign { left, right },
                            start,
                            self.prev.unwrap_or(start),
                        ));
                    }
                }
                if is_expand {
                    if !self.is(TT::Punc, Some("]")) {
                        return Err(self.croak("Rest element must be last element"));
                    }
                    // `elements[elements.length - 1] = ...` on an empty list sets a property
                    // that is no element.
                    if let Some(last) = names.pop() {
                        names.push(self.mk(
                            Data::Spread { expr: last },
                            expand_token,
                            expand_token,
                        ));
                    }
                }
            }
            self.expect_punc("]")?;
            self.check_strict(tr)?;
            return Ok(self.mk(
                Data::Destructuring { array: true, names },
                first_token,
                self.prev.unwrap_or(first_token),
            ));
        }
        if self.is(TT::Punc, Some("{")) {
            self.bump()?;
            let mut names: Vec<N> = Vec::new();
            let mut first = true;
            let mut is_expand = false;
            let mut expand_token = first_token;
            while !self.is(TT::Punc, Some("}")) {
                if first {
                    first = false;
                } else {
                    self.expect_punc(",")?;
                }
                if self.is(TT::Expand, None) {
                    is_expand = true;
                    expand_token = self.token;
                    tr.spread = true;
                    self.bump()?;
                }
                if self.is(TT::Name, None) && self.peek_is_key_end()? {
                    self.add_parameter(tr, self.token)?;
                    let start = self.prev.unwrap_or(self.token);
                    let value = self.symbol(sym)?;
                    let end = self.prev.unwrap_or(start);
                    if is_expand {
                        names.push(self.mk(Data::Spread { expr: value }, expand_token, end));
                    } else {
                        let key_name = match &value.data {
                            Data::Symbol { name, .. } => name.clone(),
                            Data::This => "this".to_string(),
                            Data::Super => "super".to_string(),
                            _ => String::new(),
                        };
                        names.push(self.mk(
                            Data::Prop {
                                method: None,
                                key: Key::Static {
                                    name: key_name,
                                    quote: None,
                                },
                                value,
                                static_: false,
                                private: false,
                                generator: false,
                                async_: false,
                            },
                            start,
                            end,
                        ));
                    }
                } else if self.is(TT::Punc, Some("}")) {
                    continue;
                } else {
                    let property_token = self.token;
                    let property = self.as_property_name()?;
                    let prev = self.prev.unwrap_or(property_token);
                    match property {
                        PName::Star => return Err(self.unexpected(prev)),
                        PName::Name {
                            name, ty: TT::Name, ..
                        } if !self.is(TT::Punc, Some(":")) => {
                            let value = self.mk(
                                Data::Symbol {
                                    name: name.clone(),
                                    kind: sym,
                                    quote: None,
                                },
                                prev,
                                prev,
                            );
                            names.push(self.mk(
                                Data::Prop {
                                    method: None,
                                    key: Key::Static { name, quote: None },
                                    value,
                                    static_: false,
                                    private: false,
                                    generator: false,
                                    async_: false,
                                },
                                prev,
                                prev,
                            ));
                        }
                        property => {
                            self.expect_punc(":")?;
                            let key = match property {
                                PName::Computed(expr) => Key::Computed(expr),
                                PName::Name { name, quote, .. } => Key::Static { name, quote },
                                PName::Star => unreachable!(),
                            };
                            let value = self.binding(sym, tr)?;
                            names.push(self.mk(
                                Data::Prop {
                                    method: None,
                                    key,
                                    value,
                                    static_: false,
                                    private: false,
                                    generator: false,
                                    async_: false,
                                },
                                property_token,
                                self.prev.unwrap_or(property_token),
                            ));
                        }
                    }
                }
                if is_expand {
                    if !self.is(TT::Punc, Some("}")) {
                        return Err(self.croak("Rest element must be last element"));
                    }
                } else if self.is(TT::Operator, Some("=")) {
                    tr.default_assign = true;
                    self.bump()?;
                    let right = self.expression(false, false)?;
                    if let Some(last) = names.pop() {
                        let last = match &last.data {
                            Data::Prop {
                                method,
                                key,
                                value,
                                static_,
                                private,
                                generator,
                                async_,
                            } => {
                                let start = self.token_index_of(value).unwrap_or(first_token);
                                let value = self.mk(
                                    Data::DefaultAssign {
                                        left: value.clone(),
                                        right,
                                    },
                                    start,
                                    self.prev.unwrap_or(start),
                                );
                                Node::make(
                                    &last,
                                    Data::Prop {
                                        method: *method,
                                        key: key.clone(),
                                        value,
                                        static_: *static_,
                                        private: *private,
                                        generator: *generator,
                                        async_: *async_,
                                    },
                                )
                            }
                            _ => last,
                        };
                        names.push(last);
                    }
                }
            }
            self.expect_punc("}")?;
            self.check_strict(tr)?;
            return Ok(self.mk(
                Data::Destructuring {
                    array: false,
                    names,
                },
                first_token,
                self.prev.unwrap_or(first_token),
            ));
        }
        if self.is(TT::Name, None) {
            self.add_parameter(tr, self.token)?;
            return self.symbol(sym);
        }
        Err(self.croak("Invalid function parameter"))
    }

    /// `is_token(peek(), "punc") || is_token(peek(), "operator")` with a value in `[",", "}", "="]`.
    fn peek_is_key_end(&mut self) -> Result<bool, ParseError> {
        let pk = self.peek_tok()?;
        let ty = self.tz.kind(pk);
        if ty != TT::Punc && ty != TT::Operator {
            return Ok(false);
        }
        Ok(matches!(self.tz.static_val(pk), Some("," | "}" | "=")))
    }

    /// terser `as_property_name()`: a key of an object literal, class, pattern or import /
    /// export list, with the token's type and quote that the callers look at.
    fn as_property_name(&mut self) -> Result<PName, ParseError> {
        let tok = self.token;
        let ty = self.kind();
        match ty {
            TT::Punc => {
                if self.tv() == "[" {
                    self.bump()?;
                    let ex = self.expression(false, false)?;
                    self.expect_punc("]")?;
                    Ok(PName::Computed(ex))
                } else {
                    Err(self.unexpected(tok))
                }
            }
            TT::Operator => {
                if self.tv() == "*" {
                    self.bump()?;
                    return Ok(PName::Star);
                }
                if !matches!(
                    self.tv(),
                    "delete" | "in" | "instanceof" | "new" | "typeof" | "void"
                ) {
                    return Err(self.unexpected(tok));
                }
                let name = self.sval();
                self.bump()?;
                Ok(PName::Name {
                    name,
                    ty,
                    quote: None,
                })
            }
            TT::Name | TT::PrivateName | TT::Str | TT::Keyword | TT::Atom => {
                let name = self.sval();
                let quote = self.tz.quote(tok);
                self.bump()?;
                Ok(PName::Name { name, ty, quote })
            }
            TT::Num | TT::BigInt => {
                let name = if ty == TT::Num {
                    self.tz
                        .num_val(tok)
                        .map(crate::token::js_num_to_string)
                        .unwrap_or_else(|| self.sval())
                } else {
                    self.sval()
                };
                self.bump()?;
                Ok(PName::Name {
                    name,
                    ty,
                    quote: None,
                })
            }
            _ => Err(self.unexpected(tok)),
        }
    }

    fn symbol(&mut self, kind: SymKind) -> Result<N, ParseError> {
        if !self.is(TT::Name, None) {
            return Err(self.croak("Name expected"));
        }
        let name = self.sval();
        let start = self.token;
        let quote = self.tz.quote(start);
        self.verify_symbol(&name, kind, start)?;
        if name == "arguments" && matches!(kind, SymKind::Let | SymKind::Const | SymKind::Using) {
            // A function's scope has `arguments` as a parameter: the scope pass throws on this.
            ast::note_early_check();
        }
        self.bump()?;
        let data = if name == "this" {
            Data::This
        } else if name == "super" {
            Data::Super
        } else {
            Data::Symbol { name, kind, quote }
        };
        Ok(self.mk(data, start, start))
    }

    fn verify_symbol(&self, name: &str, kind: SymKind, tok: usize) -> Result<(), ParseError> {
        let (line, col) = self.tz.line_col(tok);
        self.verify_symbol_at(name, kind, line, col)
    }

    /// terser `_verify_symbol(sym)`; `line` and `col` are those of `sym.start`.
    fn verify_symbol_at(
        &self,
        name: &str,
        kind: SymKind,
        line: u32,
        col: u32,
    ) -> Result<(), ParseError> {
        let err = |msg: String| ParseError {
            name: SYNTAX,
            message: msg,
            line,
            col,
            pos: self.tz.tokpos(),
        };
        if self.in_generator() && name == "yield" {
            return Err(err(
                "Yield cannot be used as identifier inside generators".into()
            ));
        }
        if self.tz.has_directive("use strict") {
            if name == "yield" {
                return Err(err("Unexpected yield identifier inside strict mode".into()));
            }
            // `sym instanceof AST_SymbolDeclaration`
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
            if decl && (name == "arguments" || name == "eval") {
                return Err(err(format!("Unexpected {name} in strict mode")));
            }
        }
        Ok(())
    }

    /// `_verify_symbol(node)` on a parameter or a function's name: only a plain symbol has a name.
    fn verify_node(&self, node: &N) -> Result<(), ParseError> {
        if let (Data::Symbol { name, kind, .. }, Some(t)) = (&node.data, &node.start) {
            return self.verify_symbol_at(name, *kind, t.line, t.col);
        }
        Ok(())
    }

    fn expression(&mut self, commas: bool, no_in: bool) -> Result<N, ParseError> {
        let saved = self.arrows_ok;
        self.arrows_ok = true;
        let start = self.token;
        let first = self.maybe_assign(no_in)?;
        let node = if commas && self.is(TT::Punc, Some(",")) {
            let mut exprs = vec![first];
            while self.is(TT::Punc, Some(",")) {
                self.bump()?;
                exprs.push(self.maybe_assign(no_in)?);
            }
            // `new AST_Sequence({ start, expressions, end: peek() })`: reads the next token.
            self.peek_tok()?;
            self.mk(Data::Seq { exprs }, start, self.prev.unwrap_or(start))
        } else {
            first
        };
        self.arrows_ok = saved;
        Ok(node)
    }

    fn maybe_assign(&mut self, no_in: bool) -> Result<N, ParseError> {
        self.handle_regexp()?;
        let start = self.token;
        if self.is(TT::Name, Some("yield")) {
            if self.in_generator() {
                self.bump()?;
                return self.yield_expr();
            } else if self.tz.has_directive("use strict") {
                return Err(self.at("Unexpected yield identifier inside strict mode", self.token));
            }
        }
        let left = self.maybe_conditional(no_in)?;
        if self.is(TT::Operator, None) && is_assign_op(self.tv()) {
            let op = self.sval();
            let logical = matches!(op.as_str(), "||=" | "&&=" | "??=");
            let mut left = left;
            if !is_assignable(&left) {
                left = self.to_destructuring(left)?;
                if !matches!(left.data, Data::Destructuring { .. }) {
                    return Err(self.croak("Invalid assignment"));
                }
            }
            self.bump()?;
            let right = self.maybe_assign(no_in)?;
            return Ok(self.mk(
                Data::Assign {
                    op,
                    left,
                    right,
                    logical,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        Ok(left)
    }

    fn maybe_conditional(&mut self, no_in: bool) -> Result<N, ParseError> {
        let start = self.token;
        let expr = self.expr_ops(no_in, 0, true)?;
        if self.is(TT::Operator, Some("?")) {
            self.bump()?;
            let cons = self.expression(false, false)?;
            self.expect_punc(":")?;
            let alt = self.expression(false, no_in)?;
            return Ok(self.mk(
                Data::Cond {
                    cond: expr,
                    cons,
                    alt,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        Ok(expr)
    }

    fn expr_ops(
        &mut self,
        no_in: bool,
        min_prec: i32,
        allow_arrows: bool,
    ) -> Result<N, ParseError> {
        if !no_in && min_prec < prec("in") && self.is(TT::PrivateName, None) {
            if !self.in_class {
                return Err(self.croak("Private field must be used in an enclosing class"));
            }
            let start = self.token;
            let key = self.mk(
                Data::Symbol {
                    name: self.sval(),
                    kind: SymKind::Private,
                    quote: None,
                },
                start,
                start,
            );
            self.bump()?;
            self.expect(TT::Operator, "in")?;
            let value = self.expr_ops(no_in, prec("in"), false)?;
            let node = self.mk(
                Data::PrivateIn { key, value },
                start,
                self.prev.unwrap_or(start),
            );
            return self.expr_op(node, 0, no_in);
        }
        let left = self.maybe_unary(allow_arrows)?;
        self.expr_op(left, min_prec, no_in)
    }

    fn expr_op(&mut self, left: N, min_prec: i32, no_in: bool) -> Result<N, ParseError> {
        let mut left = left;
        loop {
            if !self.is(TT::Operator, None) {
                break;
            }
            // The operator's spelling is only copied for a node.
            let op: std::borrow::Cow<'static, str> = match self.tz.static_val(self.token) {
                Some(op) => op.into(),
                None => self.sval().into(),
            };
            if op == "in" && no_in {
                break;
            }
            let Some(p) = prec_opt(&op) else { break };
            if !(p > min_prec || (op == "**" && min_prec == p)) {
                break;
            }
            if op == "**" {
                if let Data::Unary {
                    op: uop,
                    prefix: true,
                    ..
                } = &left.data
                {
                    if uop != "++" && uop != "--" {
                        let is_paren = left
                            .start
                            .as_ref()
                            .and_then(|t| self.tz.index_of_tok(t))
                            .is_some_and(|i| self.is_at(i, TT::Punc, Some("(")));
                        if !is_paren {
                            if let Some(t) = left.start.clone() {
                                return Err(self.unexpected_tok(&t));
                            }
                            return Err(self.unexpected(self.token));
                        }
                    }
                }
            }
            self.bump()?;
            let saved = self.arrows_ok;
            self.arrows_ok = false;
            let right = self.expr_ops(no_in, p, false)?;
            self.arrows_ok = saved;
            let start = left.start.as_ref().map(|t| t.pos as usize).unwrap_or(0);
            let _ = start;
            let end = self.prev.unwrap_or(self.token);
            let span_start = self.token_index_of(&left).unwrap_or(end);
            left = self.mk(
                Data::Binary {
                    op: op.into_owned(),
                    left,
                    right,
                },
                span_start,
                end,
            );
        }
        Ok(left)
    }

    fn token_index_of(&self, node: &N) -> Option<usize> {
        self.tz.index_of_pos(node.start.as_ref()?.pos)
    }

    fn maybe_unary(&mut self, allow_arrows: bool) -> Result<N, ParseError> {
        let saved_arrows = self.arrows_ok;
        self.arrows_ok = allow_arrows;
        let result = self.maybe_unary_inner();
        self.arrows_ok = saved_arrows;
        result
    }

    fn maybe_unary_inner(&mut self) -> Result<N, ParseError> {
        if self.is(TT::Name, Some("await")) && self.can_await() {
            let start = self.token;
            self.bump()?;
            let expr = self.maybe_unary(false)?;
            return Ok(self.mk(Data::Await { expr }, start, self.prev.unwrap_or(start)));
        }
        if self.is(TT::Operator, None) && is_unary_prefix(self.tv()) {
            let start = self.token;
            let op = self.sval();
            self.bump()?;
            self.handle_regexp()?;
            let expr = self.maybe_unary(false)?;
            if matches!(op.as_str(), "++" | "--") && !is_assignable(&expr) {
                return Err(self.at_own(format!("Invalid use of {op} operator"), start));
            }
            if op == "delete" {
                if let Data::Symbol {
                    kind: SymKind::Ref, ..
                } = &expr.data
                {
                    if self.tz.has_directive("use strict") {
                        let line = expr.start.as_ref().map(|t| t.line).unwrap_or(0);
                        let col = expr.start.as_ref().map(|t| t.col).unwrap_or(0);
                        let pos = expr.start.as_ref().map(|t| t.pos).unwrap_or(0);
                        return Err(ParseError {
                            name: SYNTAX,
                            message: "Calling delete on expression not allowed in strict mode"
                                .into(),
                            line,
                            col,
                            pos,
                        });
                    }
                }
            }
            return Ok(self.mk(
                Data::Unary {
                    op,
                    expr,
                    prefix: true,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let start = self.token;
        let mut val = self.expr_atom(true)?;
        while self.is(TT::Operator, None)
            && is_unary_postfix(self.tv())
            && !self.tz.has_newline_before(self.token)
        {
            if matches!(
                val.data,
                Data::Func {
                    kind: FuncKind::Arrow,
                    ..
                }
            ) {
                return Err(self.unexpected(self.token));
            }
            let op = self.sval();
            if !is_assignable(&val) {
                return Err(self.at_own(format!("Invalid use of {op} operator"), self.token));
            }
            let end = self.token;
            self.bump()?;
            val = self.mk(
                Data::Unary {
                    op,
                    expr: val,
                    prefix: false,
                },
                start,
                end,
            );
        }
        Ok(val)
    }

    fn expr_atom(&mut self, allow_calls: bool) -> Result<N, ParseError> {
        if self.is(TT::Operator, Some("new")) {
            return self.new_expr(allow_calls);
        }
        if self.is(TT::Name, Some("import")) && self.peek_is_dot()? {
            return self.import_meta(allow_calls);
        }
        let start = self.token;
        let mut async_node = None;
        if self.is(TT::Name, Some("async")) {
            let pk = self.peek_tok()?;
            let pv = self.tz.str_val(pk).unwrap_or("");
            if pv != "[" && self.tz.kind(pk) != TT::Arrow {
                async_node = Some(self.atom_node()?);
            }
        }
        if self.is(TT::Punc, None) {
            match self.tv() {
                "(" if async_node.is_none() || allow_calls => {
                    let paren = self.token;
                    let exprs = self.params_or_seq(self.arrows_ok, async_node.is_none())?;
                    if self.arrows_ok && self.is(TT::Arrow, Some("=>")) {
                        let args = self.to_fun_args_list(exprs)?;
                        return self.arrow(start, args, async_node.is_some());
                    }
                    let end = self.prev.unwrap_or(start);
                    let ex = if let Some(callee) = async_node {
                        // `new AST_Call({ expression: async, args })` has no tokens yet.
                        let ex = self.mk(
                            Data::Call {
                                expr: callee,
                                args: exprs,
                                optional: false,
                                is_new: false,
                            },
                            start,
                            end,
                        );
                        self.annotate(&ex, ex.start.as_deref());
                        ex
                    } else if exprs.len() == 1 {
                        let ex = exprs.into_iter().next().unwrap();
                        let inner_start =
                            ex.start.as_ref().and_then(|t| self.tz.index_of_pos(t.pos));
                        let inner_end = ex.end.as_ref().and_then(|t| self.tz.index_of_pos(t.pos));
                        self.move_paren_comments(paren, inner_start, end, inner_end);
                        let ex = self.restamp(ex, paren, end);
                        // `if (ex instanceof AST_Call) annotate(ex)`: the comments
                        // outside the parentheses.
                        if matches!(ex.data, Data::Call { .. }) {
                            self.annotate(&ex, ex.start.as_deref());
                        }
                        ex
                    } else if exprs.is_empty() {
                        return Err(self.croak("Invalid parenthesized expression"));
                    } else {
                        // `new AST_Sequence({ start, expressions, end: peek() })`
                        let seq_end = self.peek_tok()?;
                        self.move_paren_comments(paren, Some(paren), end, Some(seq_end));
                        self.mk(Data::Seq { exprs }, start, end)
                    };
                    return self.subscripts(ex, allow_calls);
                }
                "[" => {
                    let arr = self.array_lit()?;
                    return self.subscripts(arr, allow_calls);
                }
                "{" => {
                    let obj = self.object_lit()?;
                    return self.subscripts(obj, allow_calls);
                }
                _ => {
                    if async_node.is_none() {
                        return Err(self.unexpected(self.token));
                    }
                }
            }
        }
        if self.arrows_ok && self.is(TT::Name, None) {
            let pk = self.peek_tok()?;
            if self.tz.kind(pk) == TT::Arrow {
                let name = self.sval();
                let param = self.mk(
                    Data::Symbol {
                        name,
                        kind: SymKind::Funarg,
                        quote: None,
                    },
                    start,
                    start,
                );
                self.bump()?;
                return self.arrow(start, vec![param], async_node.is_some());
            }
        }
        if self.is(TT::Keyword, Some("function")) {
            self.bump()?;
            let func = self.function(FuncKind::Expr, false, async_node.is_some(), false)?;
            // terser `func.start = start; func.end = prev()`: the `function` (or `async`)
            // token, whose `comments_before` a parenthesis around the function shares.
            let end = self.prev.unwrap_or(start);
            let func = self.restamp(func, start, end);
            return self.subscripts(func, allow_calls);
        }
        if let Some(node) = async_node {
            return self.subscripts(node, allow_calls);
        }
        if self.is(TT::Keyword, Some("class")) {
            self.bump()?;
            let cls = self.class_decl(false, false)?;
            return self.subscripts(cls, allow_calls);
        }
        if self.is(TT::TemplateHead, None) {
            let t = self.template_string()?;
            return self.subscripts(t, allow_calls);
        }
        if matches!(
            self.kind(),
            TT::Name | TT::Num | TT::BigInt | TT::Str | TT::Regexp | TT::Atom
        ) {
            let node = self.atom_node()?;
            return self.subscripts(node, allow_calls);
        }
        Err(self.unexpected(self.token))
    }

    fn atom_node(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        let ty = self.kind();
        let node = match ty {
            TT::Name | TT::PrivateName => {
                let name = self.sval();
                let quote = self.tz.quote(start);
                if name == "this" {
                    Data::This
                } else if name == "super" {
                    Data::Super
                } else {
                    Data::Symbol {
                        name,
                        kind: SymKind::Ref,
                        quote,
                    }
                }
            }
            TT::Num => {
                let n = self.tz.num_val(start).unwrap_or(f64::NAN);
                if n.is_infinite() {
                    Data::Infinity
                } else {
                    Data::Number {
                        value: n,
                        raw: self.tz.latest_raw(),
                    }
                }
            }
            TT::BigInt => Data::BigInt { value: self.sval() },
            TT::Str => Data::String {
                value: self.sval(),
                quote: self.tz.quote(start).unwrap_or('"'),
                units: self.tz.units_of(start),
            },
            TT::Regexp => {
                let raw = self.sval();
                // The match is null for flags with a character outside [A-Za-z0-9_], and the
                // destructuring of null throws.
                let Some((source, flags)) = split_regexp(&raw) else {
                    return Err(ParseError {
                        name: "TypeError",
                        message: "object null is not iterable (cannot read property Symbol(Symbol.iterator))".into(),
                        line: 0,
                        col: 0,
                        pos: 0,
                    });
                };
                Data::RegExp { source, flags }
            }
            TT::Atom => match self.tv() {
                "false" => Data::False,
                "true" => Data::True,
                "null" => Data::Null,
                _ => return Err(self.unexpected(start)),
            },
            _ => return Err(self.unexpected(start)),
        };
        self.bump()?;
        let is_string = matches!(node, Data::String { .. });
        let node = self.mk(node, start, start);
        // terser `as_atom_node`: `annotate(ret)` for a string.
        if is_string {
            self.annotate(&node, node.start.as_deref());
        }
        Ok(node)
    }

    fn new_expr(&mut self, allow_calls: bool) -> Result<N, ParseError> {
        let start = self.token;
        self.expect(TT::Operator, "new")?;
        if self.is(TT::Punc, Some(".")) {
            self.bump()?;
            self.expect(TT::Name, "target")?;
            let node = self.mk(Data::NewTarget, start, self.prev.unwrap_or(start));
            return self.subscripts(node, allow_calls);
        }
        let saved = self.arrows_ok;
        self.arrows_ok = false;
        let expr = self.expr_atom(false);
        self.arrows_ok = saved;
        let expr = expr?;
        let args = if self.is(TT::Punc, Some("(")) {
            self.bump()?;
            self.expr_list(")", true, false)?
        } else {
            Vec::new()
        };
        let node = self.mk(
            Data::Call {
                expr,
                args,
                optional: false,
                is_new: true,
            },
            start,
            self.prev.unwrap_or(start),
        );
        self.annotate(&node, node.start.as_deref());
        self.subscripts(node, allow_calls)
    }

    fn subscripts(&mut self, expr: N, allow_calls: bool) -> Result<N, ParseError> {
        self.subscripts_chain(expr, allow_calls, false)
    }

    fn subscripts_chain(
        &mut self,
        expr: N,
        allow_calls: bool,
        is_chain: bool,
    ) -> Result<N, ParseError> {
        let head = expr.start.clone();
        self.subscripts_from(expr, allow_calls, is_chain, head)
    }

    /// terser `subscripts`: every node of the chain gets `start = expr.start`,
    /// the chain's first token (`head`), and `annotate` reads that token. The
    /// port's nodes start at their own operator token.
    fn subscripts_from(
        &mut self,
        expr: N,
        allow_calls: bool,
        is_chain: bool,
        head: Option<Rc<ast::Tok>>,
    ) -> Result<N, ParseError> {
        let mut expr = expr;
        // terser `annotate(subscripts(new AST_Dot / AST_Sub ...))`: the last node of a
        // chain with a member access gets the head token's annotation.
        let mut member = false;
        loop {
            member |= self.is(TT::Punc, Some(".")) || self.is(TT::Punc, Some("["));
            if self.is(TT::Punc, Some("."))
                || self.is(TT::Punc, Some("["))
                || (allow_calls && self.is(TT::Punc, Some("(")))
                || self.is(TT::Punc, Some("?."))
                || self.is(TT::TemplateHead, None)
            {
                if self.is(TT::TemplateHead, None) {
                    if is_chain {
                        return Err(self.unexpected(self.token));
                    }
                    let expr_start = expr.start.clone();
                    let template = self.template_string()?;
                    let start = self.prev.unwrap_or(self.token);
                    if !self.num_templates.is_empty() {
                        self.num_templates.remove(&(Rc::as_ptr(&expr) as usize));
                        self.num_templates.remove(&(Rc::as_ptr(&template) as usize));
                    }
                    let node = self.mk(
                        Data::TaggedTemplate {
                            tag: expr,
                            template,
                        },
                        start,
                        self.prev.unwrap_or(start),
                    );
                    expr = self.with_start(node, expr_start);
                    continue;
                }
                if self.is(TT::Punc, Some("?.")) {
                    expr = self.optional_chain(expr, allow_calls, head.clone())?;
                    break;
                }
                expr = self.one_subscript(expr, allow_calls, head.as_deref())?;
            } else {
                break;
            }
        }
        if member {
            self.annotate(&expr, head.as_deref());
        }
        Ok(expr)
    }

    fn one_subscript(
        &mut self,
        expr: N,
        allow_calls: bool,
        head: Option<&ast::Tok>,
    ) -> Result<N, ParseError> {
        let start = self.token;
        // `start: expr.start`
        let expr_start = expr.start.clone();
        if self.is(TT::Punc, Some(".")) {
            self.bump()?;
            if self.is(TT::PrivateName, None) && !self.in_class {
                return Err(self.croak("Private field must be used in an enclosing class"));
            }
            let private = self.is(TT::PrivateName, None);
            let prop = if self.is(TT::Name, None) || self.is(TT::PrivateName, None) {
                let n = self.sval();
                self.bump()?;
                n
            } else {
                return Err(self.unexpected(self.token));
            };
            let node = self.mk(
                Data::Dot {
                    expr,
                    prop,
                    optional: false,
                    quote: None,
                    private,
                },
                start,
                self.prev.unwrap_or(start),
            );
            return Ok(self.with_start(node, expr_start));
        }
        if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let prop = self.expression(true, false)?;
            self.expect_punc("]")?;
            let node = self.mk(
                Data::Sub {
                    expr,
                    prop,
                    optional: false,
                },
                start,
                self.prev.unwrap_or(start),
            );
            return Ok(self.with_start(node, expr_start));
        }
        if allow_calls && self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let args = self.call_args()?;
            let call = self.mk(
                Data::Call {
                    expr,
                    args,
                    optional: false,
                    is_new: false,
                },
                start,
                self.prev.unwrap_or(start),
            );
            let call = self.with_start(call, expr_start);
            self.annotate(&call, head);
            return Ok(call);
        }
        Ok(expr)
    }

    fn optional_chain(
        &mut self,
        expr: N,
        allow_calls: bool,
        ann_head: Option<Rc<ast::Tok>>,
    ) -> Result<N, ParseError> {
        let head = expr.start.clone();
        let start = self.token;
        self.bump()?;
        let inner = if allow_calls && self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let args = self.call_args()?;
            let call = self.mk(
                Data::Call {
                    expr,
                    args,
                    optional: true,
                    is_new: false,
                },
                start,
                self.prev.unwrap_or(start),
            );
            let call = self.with_start(call, head.clone());
            self.annotate(&call, ann_head.as_deref());
            call
        } else if self.is(TT::Name, None) || self.is(TT::PrivateName, None) {
            if self.is(TT::PrivateName, None) && !self.in_class {
                return Err(self.croak("Private field must be used in an enclosing class"));
            }
            let private = self.is(TT::PrivateName, None);
            let prop = self.sval();
            self.bump()?;
            let node = self.mk(
                Data::Dot {
                    expr,
                    prop,
                    optional: true,
                    quote: None,
                    private,
                },
                start,
                self.prev.unwrap_or(start),
            );
            self.with_start(node, head.clone())
        } else if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let prop = self.expression(true, false)?;
            self.expect_punc("]")?;
            let node = self.mk(
                Data::Sub {
                    expr,
                    prop,
                    optional: true,
                },
                start,
                self.prev.unwrap_or(start),
            );
            self.with_start(node, head.clone())
        } else {
            return Err(self.unexpected(self.token));
        };
        let continued = self.subscripts_from(inner, allow_calls, true, ann_head)?;
        if matches!(continued.data, Data::Chain { .. }) {
            return Ok(self.with_start(continued, head));
        }
        let chain = self.mk(
            Data::Chain { expr: continued },
            start,
            self.prev.unwrap_or(start),
        );
        Ok(self.with_start(chain, head))
    }

    fn with_start(&self, mut node: N, start: Option<Rc<ast::Tok>>) -> N {
        if let Some(s) = start {
            if let Some(n) = Rc::get_mut(&mut node) {
                n.start = Some(s);
            }
        }
        node
    }

    fn call_args(&mut self) -> Result<Vec<N>, ParseError> {
        let mut args = Vec::new();
        while !self.is(TT::Punc, Some(")")) {
            if self.tv() == "..." {
                let start = self.token;
                self.bump()?;
                let expr = self.expression(false, false)?;
                args.push(self.mk(Data::Spread { expr }, start, self.prev.unwrap_or(start)));
            } else {
                args.push(self.expression(false, false)?);
            }
            if !self.is(TT::Punc, Some(")")) {
                self.expect_punc(",")?;
            }
        }
        self.bump()?;
        Ok(args)
    }

    fn expr_list(
        &mut self,
        closing: &str,
        trailing: bool,
        holes: bool,
    ) -> Result<Vec<N>, ParseError> {
        let mut a = Vec::new();
        let mut first = true;
        while !self.is(TT::Punc, Some(closing)) {
            if first {
                first = false;
            } else {
                self.expect_punc(",")?;
            }
            if trailing && self.is(TT::Punc, Some(closing)) {
                break;
            }
            if holes && self.is(TT::Punc, Some(",")) {
                a.push(self.mk(Data::Hole, self.token, self.token));
            } else if self.tv() == "..." {
                let start = self.token;
                self.bump()?;
                let expr = self.expression(false, false)?;
                a.push(self.mk(Data::Spread { expr }, start, self.prev.unwrap_or(start)));
            } else {
                a.push(self.expression(false, false)?);
            }
        }
        self.bump()?;
        Ok(a)
    }

    fn array_lit(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        self.expect_punc("[")?;
        let elements = self.expr_list("]", !self.strict, true)?;
        Ok(self.mk(Data::Array { elements }, start, self.prev.unwrap_or(start)))
    }

    /// terser `object_or_destructuring_`.
    fn object_lit(&mut self) -> Result<N, ParseError> {
        let first_start = self.token;
        self.expect_punc("{")?;
        let mut props = Vec::new();
        let mut first = true;
        while !self.is(TT::Punc, Some("}")) {
            if first {
                first = false;
            } else {
                self.expect_punc(",")?;
            }
            if !self.strict && self.is(TT::Punc, Some("}")) {
                // allow trailing comma
                break;
            }
            let start = self.token;
            if self.is(TT::Expand, None) {
                self.bump()?;
                let expr = self.expression(false, false)?;
                props.push(self.mk(Data::Spread { expr }, start, self.prev.unwrap_or(start)));
                continue;
            }
            if self.is(TT::PrivateName, None) {
                return Err(self.croak("private fields are not allowed in an object"));
            }
            let name = self.as_property_name()?;
            let value;
            let prop_name;
            if !self.is(TT::Punc, Some(":")) {
                // A name that is no key of a method: a shorthand property, the name of which
                // stays a name (`{[a]}` has the string of the computed key node as its name).
                let (concise, name) = self.object_or_class_property(name, start, false)?;
                if let Some(concise) = concise {
                    props.push(concise);
                    continue;
                }
                let prev = self.prev.unwrap_or(start);
                let sym = match &name {
                    PName::Name { name, .. } => name.clone(),
                    PName::Computed(_) => "[object Object]".to_string(),
                    PName::Star => "null".to_string(),
                };
                value = self.mk(
                    Data::Symbol {
                        name: sym,
                        kind: SymKind::Ref,
                        quote: None,
                    },
                    prev,
                    prev,
                );
                prop_name = name;
            } else if let PName::Star = name {
                return Err(self.unexpected(self.prev.unwrap_or(start)));
            } else {
                self.bump()?;
                value = self.expression(false, false)?;
                prop_name = name;
            }
            let mut value = value;
            if self.is(TT::Operator, Some("=")) {
                self.bump()?;
                let right = self.expression(false, false)?;
                let left_start = self.token_index_of(&value).unwrap_or(start);
                value = self.mk(
                    Data::DefaultAssign { left: value, right },
                    left_start,
                    self.prev.unwrap_or(start),
                );
            }
            let (key, _) = match prop_name {
                PName::Name { name, quote, .. } => (Key::Static { name, quote }, ()),
                PName::Computed(expr) => (Key::Computed(expr), ()),
                // A `null` key (`{*a}`): printing it throws.
                PName::Star => {
                    self.defer_null_name();
                    (
                        Key::Static {
                            name: "null".into(),
                            quote: None,
                        },
                        (),
                    )
                }
            };
            let prop = self.mk(
                Data::Prop {
                    method: None,
                    key,
                    value,
                    static_: false,
                    private: false,
                    generator: false,
                    async_: false,
                },
                start,
                self.prev.unwrap_or(start),
            );
            self.annotate(&prop, prop.start.as_deref());
            props.push(prop);
        }
        self.bump()?;
        Ok(self.mk(
            Data::Object { props },
            first_start,
            self.prev.unwrap_or(first_start),
        ))
    }

    /// `is_not_method_start()` of terser's `object_or_class_property`.
    fn not_method_start(&self, is_private: bool) -> bool {
        !self.is(TT::Punc, Some("("))
            && !self.is(TT::Punc, Some(","))
            && !self.is(TT::Punc, Some("}"))
            && !self.is(TT::Punc, Some(";"))
            && !self.is(TT::Operator, Some("="))
            && !is_private
    }

    /// terser `get_symbol_ast(name, ..)` as a key: a string is a name, a computed key is its
    /// node, `null` (a `*` read as a name) is an unexpected token.
    fn symbol_key(&self, name: PName, is_private: bool) -> Result<Key, ParseError> {
        match name {
            PName::Name { name, quote, .. } => Ok(if is_private {
                Key::Private(name)
            } else {
                Key::Static { name, quote }
            }),
            PName::Computed(expr) => Ok(Key::Computed(expr)),
            PName::Star => Err(self.unexpected(self.token)),
        }
    }

    /// terser `object_or_class_property(name, start, is_class)`, called after the first token of
    /// the key was read as `name`: the modifiers (`static`, `async`, `*`, `get`, `set`), the
    /// accessor, method or class field. Without any it returns the (possibly renewed) name back
    /// for a shorthand property.
    fn object_or_class_property(
        &mut self,
        name: PName,
        start: usize,
        is_class: bool,
    ) -> Result<(Option<N>, PName), ParseError> {
        let name_is = |n: &PName, s: &str| matches!(n, PName::Name { name, .. } if name == s);
        let mut name = name;
        // The name the caller read: a shorthand property keeps it, not the name of a later token.
        let mut first_name: Option<PName> = None;
        let mut is_private = self
            .prev
            .is_some_and(|p| self.tz.kind(p) == TT::PrivateName);
        let mut is_async = false;
        let mut is_static = false;
        let mut is_generator = false;
        let mut accessor: Option<MethodKind> = None;

        if is_class && name_is(&name, "static") && self.not_method_start(is_private) {
            if self.is(TT::Punc, Some("{")) {
                let block_start = self.token;
                self.bump()?;
                let mut body = Vec::new();
                let static_labels = std::mem::replace(&mut self.static_labels, self.labels.len());
                while !self.is(TT::Punc, Some("}")) {
                    body.push(self.statement(false, false, false)?);
                }
                self.static_labels = static_labels;
                self.bump()?;
                let end = self.prev.unwrap_or(block_start);
                return Ok((
                    Some(self.mk(Data::StaticBlock { body }, block_start, end)),
                    name,
                ));
            }
            is_static = true;
            let next = self.as_property_name()?;
            first_name.get_or_insert(std::mem::replace(&mut name, next));
        }
        if name_is(&name, "async") && self.not_method_start(is_private) {
            is_async = true;
            let next = self.as_property_name()?;
            first_name.get_or_insert(std::mem::replace(&mut name, next));
        }
        if self
            .prev
            .is_some_and(|p| self.tz.kind(p) == TT::Operator && self.tz.val_is(p, "*"))
        {
            is_generator = true;
            let next = self.as_property_name()?;
            first_name.get_or_insert(std::mem::replace(&mut name, next));
        }
        if (name_is(&name, "get") || name_is(&name, "set")) && self.not_method_start(is_private) {
            accessor = Some(if name_is(&name, "get") {
                MethodKind::Get
            } else {
                MethodKind::Set
            });
            let next = self.as_property_name()?;
            first_name.get_or_insert(std::mem::replace(&mut name, next));
        }
        if !is_private
            && self
                .prev
                .is_some_and(|p| self.tz.kind(p) == TT::PrivateName)
        {
            is_private = true;
        }

        if accessor.is_some() || self.is(TT::Punc, Some("(")) {
            let method = accessor.or(Some(MethodKind::Method));
            let key_tok = self.token;
            let property_token = match &name {
                PName::Computed(_) => None,
                _ => Some(self.tz.tok_rc(self.prev.unwrap_or(start))),
            };
            let key = self.symbol_key(name, is_private)?;
            let (mut generator, async_) = if accessor.is_some() {
                (false, false)
            } else {
                (is_generator, is_async)
            };
            // `create_accessor()` is `function_(AST_Accessor)`, which reads a `*` and a name.
            let mut fname = None;
            if accessor.is_some() {
                if self.is(TT::Operator, Some("*")) {
                    generator = true;
                    is_generator = true;
                    self.bump()?;
                }
                if self.is(TT::Name, None) {
                    fname = Some(self.symbol(SymKind::Lambda)?);
                }
            }
            let (args, body) = self.function_body(true, generator, async_, true, fname.as_ref())?;
            let value = self.mk(
                Data::Func {
                    kind: if accessor.is_some() {
                        FuncKind::Accessor
                    } else {
                        FuncKind::Expr
                    },
                    name: fname,
                    args,
                    body,
                    async_,
                    generator,
                },
                key_tok,
                self.prev.unwrap_or(key_tok),
            );
            let mut node = self.mk(
                Data::Prop {
                    method,
                    key,
                    value,
                    static_: is_static,
                    private: is_private,
                    generator: is_generator,
                    async_: is_async && accessor.is_none(),
                },
                start,
                self.prev.unwrap_or(start),
            );
            if let Some(token) = Rc::get_mut(&mut node).and_then(|prop| prop.start.as_mut()) {
                Rc::make_mut(token).method_key = property_token;
            }
            self.annotate(&node, node.start.as_deref());
            return Ok((Some(node), PName::Star));
        }

        if is_class {
            let key = self.symbol_key(name, is_private)?;
            if self.is(TT::Operator, Some("=")) {
                self.bump()?;
                let value = self.expression(false, false)?;
                let node = self.mk(
                    Data::Field {
                        key,
                        value: Some(value),
                        static_: is_static,
                        private: is_private,
                    },
                    start,
                    self.prev.unwrap_or(start),
                );
                self.annotate(&node, node.start.as_deref());
                return Ok((Some(node), PName::Star));
            } else if self.is(TT::Name, None)
                || self.is(TT::PrivateName, None)
                || self.is(TT::Punc, Some("["))
                || self.is(TT::Operator, Some("*"))
                || self.is(TT::Punc, Some(";"))
                || self.is(TT::Punc, Some("}"))
                || self.is(TT::Str, None)
                || self.is(TT::Num, None)
                || self.is(TT::BigInt, None)
            {
                let node = self.mk(
                    Data::Field {
                        key,
                        value: None,
                        static_: is_static,
                        private: is_private,
                    },
                    start,
                    self.prev.unwrap_or(start),
                );
                self.annotate(&node, node.start.as_deref());
                return Ok((Some(node), PName::Star));
            }
            return Ok((None, PName::Star));
        }
        Ok((None, first_name.unwrap_or(name)))
    }

    /// terser `class_`, after the `class` keyword.
    fn class_decl(&mut self, stmt: bool, export_default: bool) -> Result<N, ParseError> {
        let start = self.prev.unwrap_or(self.token);
        self.tz.push_directives_stack();
        self.tz.add_directive("use strict");
        let mut name = None;
        if self.is(TT::Name, None) && self.tv() != "extends" {
            name = Some(self.symbol(if stmt {
                SymKind::DefClass
            } else {
                SymKind::Class
            })?);
        }
        let mut stmt = stmt;
        if stmt && name.is_none() {
            if export_default {
                stmt = false;
            } else {
                return Err(self.unexpected(self.token));
            }
        }
        let extends = if self.tv() == "extends" {
            self.bump()?;
            Some(self.expression(true, false)?)
        } else {
            None
        };
        self.expect_punc("{")?;
        let save = self.in_class;
        self.in_class = true;
        while self.is(TT::Punc, Some(";")) {
            self.bump()?;
        }
        let mut props = Vec::new();
        while !self.is(TT::Punc, Some("}")) {
            let prop_start = self.token;
            let name = self.as_property_name()?;
            let (method, _) = self.object_or_class_property(name, prop_start, true)?;
            let Some(prop) = method else {
                return Err(self.unexpected(self.token));
            };
            props.push(prop);
            while self.is(TT::Punc, Some(";")) {
                self.bump()?;
            }
        }
        self.in_class = save;
        self.tz.pop_directives_stack();
        self.bump()?;
        Ok(self.mk(
            Data::Class {
                stmt,
                name,
                extends,
                props,
            },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn arrow(&mut self, start: usize, args: Vec<N>, async_: bool) -> Result<N, ParseError> {
        if self.tz.has_newline_before(self.token) {
            return Err(self.croak("Unexpected newline before arrow (=>)"));
        }
        self.expect(TT::Arrow, "=>")?;
        let block = self.is(TT::Punc, Some("{"));
        let (_empty, body) = self.function_body(block, false, async_, false, None)?;
        // terser sets end to the statement array's `.end`, which is undefined.
        let mut node = self.mk(
            Data::Func {
                kind: FuncKind::Arrow,
                name: None,
                args,
                body,
                async_,
                generator: false,
            },
            start,
            self.prev.unwrap_or(start),
        );
        if let Some(n) = Rc::get_mut(&mut node) {
            n.end = None;
        }
        Ok(node)
    }

    fn params_or_seq(&mut self, allow_arrows: bool, maybe_seq: bool) -> Result<Vec<N>, ParseError> {
        self.expect_punc("(")?;
        let mut a = Vec::new();
        let mut spread_tok: Option<usize> = None;
        let mut trailing: Option<usize> = None;
        let mut invalid: Option<usize> = None;
        while !self.is(TT::Punc, Some(")")) {
            if let Some(tok) = spread_tok {
                return Err(self.unexpected(tok));
            }
            if self.is(TT::Expand, None) {
                spread_tok = Some(self.token);
                if maybe_seq {
                    invalid = Some(self.token);
                }
                let st = self.token;
                self.bump()?;
                let expr = self.expression(false, false)?;
                a.push(self.mk(Data::Spread { expr }, st, self.prev.unwrap_or(st)));
            } else {
                a.push(self.expression(false, false)?);
            }
            if !self.is(TT::Punc, Some(")")) {
                self.expect_punc(",")?;
                if self.is(TT::Punc, Some(")")) {
                    trailing = self.prev;
                    if maybe_seq {
                        invalid = self.prev;
                    }
                    break;
                }
            }
        }
        self.expect_punc(")")?;
        if allow_arrows && self.is(TT::Arrow, Some("=>")) {
            if spread_tok.is_some() {
                if let Some(tok) = trailing {
                    return Err(self.unexpected(tok));
                }
            }
        } else if let Some(tok) = invalid {
            return Err(self.unexpected(tok));
        }
        Ok(a)
    }

    fn at_node(&self, node: &N, msg: &str) -> ParseError {
        if let Some(t) = &node.start {
            ParseError {
                name: SYNTAX,
                message: msg.into(),
                line: t.line,
                col: t.col,
                pos: self.tz.tokpos(),
            }
        } else {
            self.croak(msg)
        }
    }

    fn to_fun_args_list(&mut self, exprs: Vec<N>) -> Result<Vec<N>, ParseError> {
        exprs
            .into_iter()
            .map(|e| self.to_fun_arg(e, None))
            .collect()
    }

    /// terser's `insert_default` of `to_fun_args`.
    fn insert_default(&self, ex: N, default_value: Option<N>) -> N {
        match default_value {
            Some(right) => Node::spanned(
                ex.start.clone(),
                right.end.clone(),
                Data::DefaultAssign { left: ex, right },
            ),
            None => ex,
        }
    }

    /// terser `to_fun_args(ex, default_seen_above)`: what an arrow's parenthesized list becomes as
    /// parameters. Only names, patterns, defaults and rest elements are parameters; the first node
    /// that is none of them is "Invalid function parameter".
    fn to_fun_arg(&mut self, ex: N, default_seen_above: Option<N>) -> Result<N, ParseError> {
        match &ex.data {
            Data::Object { props } => {
                let names = props
                    .iter()
                    .map(|p| self.to_fun_arg(p.clone(), None))
                    .collect::<Result<Vec<_>, _>>()?;
                let node = Node::spanned(
                    ex.start.clone(),
                    ex.end.clone(),
                    Data::Destructuring {
                        array: false,
                        names,
                    },
                );
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Prop {
                method: None,
                key,
                value,
                static_,
                private,
                generator,
                async_,
            } => {
                let value = self.to_fun_arg(value.clone(), None)?;
                let node = Node::copy(
                    &ex,
                    Data::Prop {
                        method: None,
                        key: key.clone(),
                        value,
                        static_: *static_,
                        private: *private,
                        generator: *generator,
                        async_: *async_,
                    },
                );
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Hole => Ok(ex),
            Data::Destructuring { array, names } => {
                let names = names
                    .iter()
                    .map(|n| self.to_fun_arg(n.clone(), None))
                    .collect::<Result<Vec<_>, _>>()?;
                let node = Node::copy(
                    &ex,
                    Data::Destructuring {
                        array: *array,
                        names,
                    },
                );
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Symbol {
                name,
                kind: SymKind::Ref,
                ..
            } => {
                let node = Node::spanned(
                    ex.start.clone(),
                    ex.end.clone(),
                    Data::Symbol {
                        name: name.clone(),
                        kind: SymKind::Funarg,
                        quote: None,
                    },
                );
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Spread { expr } => {
                let expr = self.to_fun_arg(expr.clone(), None)?;
                let node = Node::copy(&ex, Data::Spread { expr });
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Array { elements } => {
                let names = elements
                    .iter()
                    .map(|e| self.to_fun_arg(e.clone(), None))
                    .collect::<Result<Vec<_>, _>>()?;
                let node = Node::spanned(
                    ex.start.clone(),
                    ex.end.clone(),
                    Data::Destructuring { array: true, names },
                );
                Ok(self.insert_default(node, default_seen_above))
            }
            Data::Assign { left, right, .. } => {
                let inner = self.to_fun_arg(left.clone(), Some(right.clone()))?;
                Ok(self.insert_default(inner, default_seen_above))
            }
            Data::DefaultAssign { left, right } => {
                let left = self.to_fun_arg(left.clone(), None)?;
                Ok(Node::copy(
                    &ex,
                    Data::DefaultAssign {
                        left,
                        right: right.clone(),
                    },
                ))
            }
            // `croak("Invalid function parameter", ex.start.line, ex.start.col)`
            _ => Err(self.at_node(&ex, "Invalid function parameter")),
        }
    }

    /// terser `to_destructuring(node)`: an object or array literal on the left of `=` (or of `of` /
    /// `in`) becomes a pattern. Nothing is checked of the elements except that a rest element is
    /// last in an array; a spread in an object literal is left as it is.
    fn to_destructuring(&mut self, node: N) -> Result<N, ParseError> {
        match &node.data {
            Data::Object { props } => {
                let names = props
                    .iter()
                    .map(|p| self.to_destructuring(p.clone()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Node::spanned(
                    node.start.clone(),
                    node.end.clone(),
                    Data::Destructuring {
                        array: false,
                        names,
                    },
                ))
            }
            Data::Array { elements } => {
                let len = elements.len();
                let mut names = Vec::with_capacity(len);
                for (i, el) in elements.iter().enumerate() {
                    let mut el = el.clone();
                    if let Data::Spread { expr } = &el.data {
                        if i + 1 != len {
                            return Err(self.at_node(
                                &el,
                                "Spread must the be last element in destructuring array",
                            ));
                        }
                        let expr = self.to_destructuring(expr.clone())?;
                        el = Node::copy(&el, Data::Spread { expr });
                    }
                    names.push(self.to_destructuring(el)?);
                }
                Ok(Node::spanned(
                    node.start.clone(),
                    node.end.clone(),
                    Data::Destructuring { array: true, names },
                ))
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
                let value = self.to_destructuring(value.clone())?;
                Ok(Node::copy(
                    &node,
                    Data::Prop {
                        method: *method,
                        key: key.clone(),
                        value,
                        static_: *static_,
                        private: *private,
                        generator: *generator,
                        async_: *async_,
                    },
                ))
            }
            Data::Assign { left, right, .. } => Ok(Node::spanned(
                node.start.clone(),
                node.end.clone(),
                Data::DefaultAssign {
                    left: left.clone(),
                    right: right.clone(),
                },
            )),
            _ => Ok(node),
        }
    }

    /// terser `_yield_expression`, called after `yield` was read: `start` is the token after it.
    fn yield_expr(&mut self) -> Result<N, ParseError> {
        // terser's `_yield_expression` reads its start after `yield` is consumed, so the node starts
        // at the token after the keyword and a comment before `yield` belongs to no node.
        let start = self.token;
        let mut star = false;
        let expr = if self.can_asi()
            || (self.is(TT::Punc, None) && matches!(self.tv(), ";" | ")" | "]" | "," | ":"))
            || self.is(TT::TemplateCont, None)
        {
            None
        } else {
            if self.is(TT::Operator, Some("*")) {
                star = true;
                self.bump()?;
            }
            Some(self.maybe_assign(false)?)
        };
        Ok(self.mk(
            Data::Yield { expr, star },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    /// terser `template_string`: the token after an expression is taken as the next segment
    /// whatever it is, and only a `template_end` one closes the string. `${a b}` therefore
    /// reads `b` as a segment and fails on the token after it.
    fn template_string(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        let mut segments = Vec::new();
        let mut num_segment = false;
        loop {
            // A token that is no template part has no raw text: a tagged template prints `undefined`.
            let raw = self
                .tz
                .template_raws
                .remove(&self.token)
                .unwrap_or_else(|| "undefined".to_string());
            let value = self.sval();
            let end = self.tz.template_end(self.token);
            let units = self.tz.units_of(self.token);
            if !end && self.kind() == TT::Num {
                num_segment = true;
            }
            segments.push(ast::Seg::Cooked { value, raw, units });
            if end {
                self.bump()?;
                break;
            }
            self.bump()?;
            self.handle_regexp()?;
            segments.push(ast::Seg::Expr(self.expression(true, false)?));
        }
        let node = self.mk(
            Data::Template { segments },
            start,
            self.prev.unwrap_or(start),
        );
        if num_segment {
            self.num_templates.insert(Rc::as_ptr(&node) as usize);
        }
        Ok(node)
    }

    /// `is_token(peek(), "punc", ".")`.
    fn peek_is_dot(&mut self) -> Result<bool, ParseError> {
        let pk = self.peek_tok()?;
        Ok(self.is_at(pk, TT::Punc, Some(".")))
    }

    /// `import.meta`. Any other `import` in an expression is a name.
    fn import_meta(&mut self, allow_calls: bool) -> Result<N, ParseError> {
        let start = self.token;
        self.expect(TT::Name, "import")?;
        self.expect_punc(".")?;
        self.expect(TT::Name, "meta")?;
        let node = self.mk(Data::ImportMeta, start, self.prev.unwrap_or(start));
        self.subscripts(node, allow_calls)
    }

    fn import_statement(&mut self) -> Result<N, ParseError> {
        let start = self.prev.unwrap_or(self.token);
        let imported_name = if self.is(TT::Name, None) {
            Some(self.symbol_name_only(SymKind::Import)?)
        } else {
            None
        };
        if self.is(TT::Punc, Some(",")) {
            self.bump()?;
        }
        let imported_names = self.map_names(true)?;
        if imported_name.is_some() || imported_names.is_some() {
            self.expect(TT::Name, "from")?;
        }
        if !self.is(TT::Str, None) {
            return Err(self.unexpected(self.token));
        }
        let module_name = self.atom_node()?;
        let attributes = self.maybe_attributes()?;
        Ok(self.mk(
            Data::Import {
                imported_name,
                imported_names,
                module_name,
                attributes,
            },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn maybe_attributes(&mut self) -> Result<Option<N>, ParseError> {
        if (self.is(TT::Keyword, Some("with")) || self.is(TT::Name, Some("assert")))
            && !self.tz.has_newline_before(self.token)
        {
            self.bump()?;
            return Ok(Some(self.object_lit()?));
        }
        Ok(None)
    }

    fn map_names(&mut self, is_import: bool) -> Result<Option<Vec<N>>, ParseError> {
        if self.is(TT::Punc, Some("{")) {
            self.bump()?;
            let mut names = Vec::new();
            while !self.is(TT::Punc, Some("}")) {
                names.push(self.map_name(is_import)?);
                if self.is(TT::Punc, Some(",")) {
                    self.bump()?;
                }
            }
            self.bump()?;
            return Ok(Some(names));
        }
        if self.is(TT::Operator, Some("*")) {
            self.bump()?;
            let mapped = if self.is(TT::Name, Some("as")) {
                self.bump()?;
                if is_import {
                    Some(self.symbol_name_only(SymKind::Import)?)
                } else {
                    Some(self.symbol_or_string(SymKind::ExportForeign)?)
                }
            } else {
                None
            };
            let start = self.token;
            let star = self.mk(
                Data::Symbol {
                    name: "*".into(),
                    kind: if is_import {
                        SymKind::ImportForeign
                    } else {
                        SymKind::Export
                    },
                    quote: None,
                },
                start,
                start,
            );
            let (foreign, name) = if is_import {
                let name = mapped.unwrap_or_else(|| {
                    self.mk(
                        Data::Symbol {
                            name: "*".into(),
                            kind: SymKind::Import,
                            quote: None,
                        },
                        start,
                        start,
                    )
                });
                (star, name)
            } else {
                let foreign = mapped.unwrap_or_else(|| {
                    self.mk(
                        Data::Symbol {
                            name: "*".into(),
                            kind: SymKind::ExportForeign,
                            quote: None,
                        },
                        start,
                        start,
                    )
                });
                (foreign, star)
            };
            return Ok(Some(vec![self.mk(
                Data::NameMap { foreign, name },
                start,
                start,
            )]));
        }
        Ok(None)
    }

    /// `make_symbol(type, quote)` of terser's `map_name`: the symbol is the next property name,
    /// whatever that is (`{if}`, `{"s"}`, `{1}`, `{this}` are names here).
    fn make_symbol(&mut self, kind: SymKind, quote: Option<char>) -> Result<(N, bool), ParseError> {
        let name = self.as_property_name()?;
        let prev = self.prev.unwrap_or(self.token);
        let mut star = false;
        let name = match name {
            PName::Name { name, .. } => name,
            PName::Computed(_) => "[object Object]".to_string(),
            // A `null` name prints as `null` where it is the foreign one.
            PName::Star => {
                star = true;
                "null".to_string()
            }
        };
        Ok((
            self.mk(Data::Symbol { name, kind, quote }, prev, prev),
            star,
        ))
    }

    /// A `null` local name (`{*}`): printing it throws.
    fn defer_null_name(&mut self) {
        if self.deferred.is_none() {
            self.deferred = Some(thrown(
                "TypeError",
                "Cannot read properties of null (reading 'toString')",
            ));
        }
    }

    fn map_name(&mut self, is_import: bool) -> Result<N, ParseError> {
        let start = self.token;
        let start_quote = self.tz.quote(start);
        let foreign_kind = if is_import {
            SymKind::ImportForeign
        } else {
            SymKind::ExportForeign
        };
        let kind = if is_import {
            SymKind::Import
        } else {
            SymKind::Export
        };
        let (first, first_star) =
            self.make_symbol(if is_import { foreign_kind } else { kind }, start_quote)?;
        let (foreign, name);
        if self.is(TT::Name, Some("as")) {
            self.bump()?;
            if is_import {
                let (second, second_star) = self.make_symbol(kind, None)?;
                if second_star {
                    self.defer_null_name();
                }
                name = second;
                foreign = first;
            } else {
                let quote = self.tz.quote(self.token);
                foreign = self.make_symbol(foreign_kind, quote)?.0;
                if first_star {
                    self.defer_null_name();
                }
                name = first;
            }
        } else if is_import {
            // `new SymbolImport(foreign_name)`: a symbol that has no quote
            if first_star {
                self.defer_null_name();
            }
            name = self.clone_symbol(&first, kind, false);
            foreign = first;
        } else {
            if first_star {
                self.defer_null_name();
            }
            foreign = self.clone_symbol(&first, foreign_kind, true);
            name = first;
        }
        Ok(self.mk(
            Data::NameMap { foreign, name },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn clone_symbol(&mut self, node: &N, kind: SymKind, keep_quote: bool) -> N {
        let (name, quote) = match &node.data {
            Data::Symbol { name, quote, .. } => {
                (name.clone(), if keep_quote { *quote } else { None })
            }
            _ => (String::new(), None),
        };
        let start = self.token_index_of(node).unwrap_or(self.token);
        self.mk(Data::Symbol { name, kind, quote }, start, start)
    }

    /// terser `as_symbol(type)` for a symbol that is a plain name (`this` and `super` keep
    /// their spelling as the name).
    fn symbol_name_only(&mut self, kind: SymKind) -> Result<N, ParseError> {
        if self.is(TT::Name, None) && matches!(self.tv(), "this" | "super") {
            let name = self.sval();
            let start = self.token;
            self.verify_symbol(&name, kind, start)?;
            self.bump()?;
            return Ok(self.mk(
                Data::Symbol {
                    name,
                    kind,
                    quote: None,
                },
                start,
                start,
            ));
        }
        self.symbol(kind)
    }

    /// terser `as_symbol_or_string(type)`: a name or a string, nothing else (not a keyword).
    fn symbol_or_string(&mut self, kind: SymKind) -> Result<N, ParseError> {
        if self.is(TT::Str, None) {
            let start = self.token;
            let name = self.sval();
            let quote = self.tz.quote(start);
            self.bump()?;
            return Ok(self.mk(Data::Symbol { name, kind, quote }, start, start));
        }
        if !self.is(TT::Name, None) {
            return Err(self.croak("Name or string expected"));
        }
        self.symbol_name_only(kind)
    }

    /// terser `export_statement`, after the `export` keyword.
    fn export_statement(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        let mut is_default = false;
        if self.is(TT::Keyword, Some("default")) {
            is_default = true;
            self.bump()?;
        } else if let Some(names) = self.map_names(false)? {
            if self.is(TT::Name, Some("from")) {
                self.bump()?;
                if !self.is(TT::Str, None) {
                    return Err(self.unexpected(self.token));
                }
                let module_name = self.atom_node()?;
                let attributes = self.maybe_attributes()?;
                return Ok(self.mk(
                    Data::Export {
                        is_default,
                        names: Some(names),
                        value: None,
                        definition: None,
                        module_name: Some(module_name),
                        attributes,
                    },
                    start,
                    self.prev.unwrap_or(start),
                ));
            }
            return Ok(self.mk(
                Data::Export {
                    is_default,
                    names: Some(names),
                    value: None,
                    definition: None,
                    module_name: None,
                    attributes: None,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        // The peek is asked only after the other conditions: it would read the token after a
        // `/` before `statement` can read that `/` as the start of a regexp.
        if self.is(TT::Punc, Some("{"))
            || (is_default
                && (self.is(TT::Keyword, Some("class")) || self.is(TT::Keyword, Some("function")))
                && {
                    let pk = self.peek_tok()?;
                    self.is_at(pk, TT::Punc, None)
                })
        {
            let value = self.expression(false, false)?;
            self.semicolon(false)?;
            return Ok(self.mk(
                Data::Export {
                    is_default,
                    names: None,
                    value: Some(value),
                    definition: None,
                    module_name: None,
                    attributes: None,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let node = self.statement(is_default, false, false)?;
        // `AST_Using` is an `AST_DefinitionsLike`, not an `AST_Definitions`.
        let definitions = matches!(&node.data, Data::Defs { kind, .. } if *kind != DefKind::Using);
        if definitions && is_default {
            return Err(self.unexpected_node_start(&node, start));
        }
        if definitions
            || matches!(
                node.data,
                Data::Func {
                    kind: FuncKind::Decl,
                    ..
                } | Data::Class { stmt: true, .. }
            )
        {
            return Ok(self.mk(
                Data::Export {
                    is_default,
                    names: None,
                    value: None,
                    definition: Some(node),
                    module_name: None,
                    attributes: None,
                },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let value = match &node.data {
            Data::Class { stmt: false, .. }
            | Data::Func {
                kind: FuncKind::Expr,
                ..
            } => node.clone(),
            Data::Simple { body } => Rc::clone(body),
            _ => return Err(self.unexpected_node_start(&node, start)),
        };
        Ok(self.mk(
            Data::Export {
                is_default,
                names: None,
                value: Some(value),
                definition: None,
                module_name: None,
                attributes: None,
            },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    /// `unexpected(node.start)`.
    fn unexpected_node_start(&self, node: &N, fallback: usize) -> ParseError {
        match &node.start {
            Some(t) => self.unexpected_tok(&t.clone()),
            None => self.unexpected(fallback),
        }
    }
}

/// A JavaScript error of terser's own code, which has no position.
fn thrown(name: &'static str, message: &str) -> ParseError {
    ParseError {
        name,
        message: message.into(),
        line: 0,
        col: 0,
        pos: 0,
    }
}

fn is_iteration(n: &N) -> bool {
    matches!(
        n.data,
        Data::Do { .. }
            | Data::While { .. }
            | Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. }
    )
}

fn is_assignable(n: &N) -> bool {
    matches!(
        n.data,
        Data::Symbol {
            kind: SymKind::Ref,
            ..
        } | Data::Dot { .. }
            | Data::Sub { .. }
    )
}

fn is_assign_op(op: &str) -> bool {
    matches!(
        op.as_bytes(),
        b"=" | b"+="
            | b"-="
            | b"??="
            | b"&&="
            | b"||="
            | b"/="
            | b"*="
            | b"**="
            | b"%="
            | b">>="
            | b"<<="
            | b">>>="
            | b"|="
            | b"^="
            | b"&="
    )
}
fn is_unary_prefix(op: &str) -> bool {
    matches!(
        op.as_bytes(),
        b"typeof" | b"void" | b"delete" | b"--" | b"++" | b"!" | b"~" | b"-" | b"+"
    )
}
fn is_unary_postfix(op: &str) -> bool {
    matches!(op.as_bytes(), b"--" | b"++")
}
fn prec(op: &str) -> i32 {
    prec_opt(op).unwrap_or(0)
}
fn prec_opt(op: &str) -> Option<i32> {
    // By length, then by character: the question is asked of every operator token.
    let b = op.as_bytes();
    Some(match b.len() {
        1 => match b[0] {
            b'|' => 4,
            b'^' => 5,
            b'&' => 6,
            b'<' | b'>' => 8,
            b'+' | b'-' => 10,
            b'*' | b'/' | b'%' => 11,
            _ => return None,
        },
        2 => match (b[0], b[1]) {
            (b'|', b'|') => 1,
            (b'?', b'?') => 2,
            (b'&', b'&') => 3,
            (b'=', b'=') | (b'!', b'=') => 7,
            (b'<', b'=') | (b'>', b'=') | (b'i', b'n') => 8,
            (b'>', b'>') | (b'<', b'<') => 9,
            (b'*', b'*') => 12,
            _ => return None,
        },
        3 => match b {
            b"===" | b"!==" => 7,
            b">>>" => 9,
            _ => return None,
        },
        10 if b == b"instanceof" => 8,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn prec_opt() {
        let table = [
            ("||", 1),
            ("??", 2),
            ("&&", 3),
            ("|", 4),
            ("^", 5),
            ("&", 6),
            ("==", 7),
            ("===", 7),
            ("!=", 7),
            ("!==", 7),
            ("<", 8),
            (">", 8),
            ("<=", 8),
            (">=", 8),
            ("in", 8),
            ("instanceof", 8),
            (">>", 9),
            ("<<", 9),
            (">>>", 9),
            ("+", 10),
            ("-", 10),
            ("*", 11),
            ("/", 11),
            ("%", 11),
            ("**", 12),
        ];
        for (op, p) in table {
            assert_eq!(super::prec_opt(op), Some(p), "{op}");
        }
        // Every other string of up to three of the operator characters, and the operator words.
        let chars = b"|?&^=!<>+-*/%~in";
        let mut all: Vec<String> = vec![String::new()];
        for len in 1..=3 {
            for i in 0..chars.len().pow(len) {
                let mut i = i;
                let mut s = String::new();
                for _ in 0..len {
                    s.push(chars[i % chars.len()] as char);
                    i /= chars.len();
                }
                all.push(s);
            }
        }
        all.extend(
            [
                "typeof",
                "void",
                "delete",
                "new",
                "instanceo",
                "instanceoff",
                "=",
                "+=",
                "?",
                "++",
                "--",
                ">>>=",
                "&&=",
                "||=",
                "??=",
            ]
            .map(String::from),
        );
        for op in all {
            if !table.iter().any(|(o, _)| *o == op) {
                assert_eq!(super::prec_opt(&op), None, "{op}");
            }
        }
    }
}

/// `tok.value.match(/^\/(.*)\/(\w*)$/)` on a regexp token's value `/source/flags`: the source and
/// the flags, or `None` where the match is null (a flag outside `[A-Za-z0-9_]`).
fn split_regexp(raw: &str) -> Option<(String, String)> {
    let end = raw.rfind('/').filter(|&i| i > 0)?;
    let flags = &raw[end + 1..];
    if !flags
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    Some((raw[1..end].to_string(), flags.to_string()))
}

fn js_key(n: f64) -> String {
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity".into()
        } else {
            "Infinity".into()
        };
    }
    if n == 0.0 {
        return "0".into();
    }
    let mut buf = ryu::Buffer::new();
    let mut s = buf.format_finite(n).to_string();
    if let Some(head) = s.strip_suffix(".0") {
        if !head.contains('.') && !head.contains('e') && !head.is_empty() {
            s = head.to_string();
        }
    }
    if let Some(i) = s.find('e') {
        if s.as_bytes().get(i + 1) != Some(&b'+') && s.as_bytes().get(i + 1) != Some(&b'-') {
            s.insert(i + 1, '+');
        }
    }
    s
}

/// terser `lib/parse.js` `annotate(node, before_token)`: the last annotation
/// comment before the token sets the node's annotation, and the scan stops
/// there. Only calls are annotated here; the compressor reads nothing else.
fn annotate(node: &N, comments_before: &[ast::Comment], outer: Option<usize>) {
    let marked =
        |v: &str, tag: &str| v.contains(&format!("@{tag}")) || v.contains(&format!("#{tag}"));
    // `comments_outside_parens`: a `(` token holds the inner comments too.
    let n = outer
        .unwrap_or(comments_before.len())
        .min(comments_before.len());
    for c in comments_before[..n].iter().rev() {
        let v = c.value.as_str();
        if !(v.contains("@__") || v.contains("#__")) {
            continue;
        }
        let mask = if marked(v, "__PURE__") {
            ast::ANN_PURE
        } else if marked(v, "__INLINE__") {
            ast::ANN_INLINE
        } else if marked(v, "__NOINLINE__") {
            ast::ANN_NOINLINE
        } else if marked(v, "__KEY__") {
            ast::ANN_KEY
        } else if marked(v, "__MANGLE_PROP__") {
            ast::ANN_MANGLEPROP
        } else {
            continue;
        };
        node.set_annotation(mask);
        break;
    }
}
