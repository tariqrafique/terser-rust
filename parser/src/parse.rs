//! Recursive descent parser. Token positions come from `token::Tokenizer`.

use crate::token::{PErr, PtrMap, PtrSet, Tokenizer, TT};
use ast::{Data, DefKind, FuncKind, Key, MethodKind, N, Node, SymKind};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct ParseError {
    pub message: String,
    pub line: u32,
    pub col: u32,
}

/// terser `parse(text, options)` options that the port reads. `expression`,
/// `strict`, `toplevel` and `spidermonkey` are not ported.
#[derive(Clone, Debug)]
pub struct ParseOptions {
    pub bare_returns: bool,
    pub html5_comments: bool,
    pub module: bool,
    pub shebang: bool,
    pub experimental_typescript: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self { bare_returns: false, html5_comments: true, module: false, shebang: true, experimental_typescript: false }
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
        let Some(map) = value.as_object() else { return o };
        let flag = |k: &str, d: bool| map.get(k).map_or(d, truthy);
        o.bare_returns = flag("bare_returns", o.bare_returns);
        o.html5_comments = flag("html5_comments", o.html5_comments);
        o.module = flag("module", o.module);
        o.shebang = flag("shebang", o.shebang);
        o.experimental_typescript = flag("experimental_typescript", o.experimental_typescript);
        o
    }

    /// The parse options `minify` builds: `parse`, then `set_shorthand("module")`.
    pub fn from_minify(options: &serde_json::Value) -> Self {
        let mut parse = match options.get("parse") {
            Some(serde_json::Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(v) = options.get("module").filter(|v| truthy(v)) {
            parse.entry("module".to_string()).or_insert_with(|| v.clone());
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
    Ok(p.finish(top))
}

/// terser `parse(src, { expression: true })`: one expression (commas allowed); what
/// follows it is not read.
pub fn parse_expression(src: &str) -> Result<N, ParseError> {
    let mut p = Parser::new(src, &ParseOptions::default());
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
    arrows_ok: bool,
    labels: Vec<LabelFrame>,
    /// `outer_comments_before_counts`, by the position of a `(` token.
    outer_counts: ast::fx::FxMap<u32, usize>,
    /// A parenthesized expression moved comments between tokens after nodes
    /// copied them: `parse` refreshes every node's tokens.
    comments_moved: bool,
    /// `experimental_typescript`
    ts: bool,
    /// The last function had no body (`typescript_ellide`); its caller resets it.
    ts_ellide: bool,
    module: bool,
    bare_returns: bool,
}

#[derive(Clone)]
struct LabelFrame {
    name: String,
    continues: Vec<usize>,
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
            tz: Tokenizer::new(src, opts.html5_comments, opts.shebang),
            ts: opts.experimental_typescript,
            ts_ellide: false,
            module: opts.module,
            bare_returns: opts.bare_returns,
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
        ParseError { message: e.message, line: e.line, col: e.col }
    }
    fn at(&self, msg: impl Into<String>, idx: usize) -> ParseError {
        let (line, col) = self.tz.line_col(idx);
        ParseError { message: msg.into(), line, col }
    }
    fn croak(&self, msg: impl Into<String>) -> ParseError {
        self.at(msg, self.token)
    }
    fn unexpected(&self, idx: usize) -> ParseError {
        let ty = self.tz.ty(idx);
        let val = self.tz.val_str(idx);
        self.at(format!("Unexpected token: {ty} ({val})"), idx)
    }
    fn unexpected_tok(&self, tok: &Rc<ast::Tok>) -> ParseError {
        match self.tz.index_of_tok(tok) {
            Some(idx) => self.unexpected(idx),
            None => ParseError { message: "Unexpected token".into(), line: tok.line, col: tok.col },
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
            Err(self.croak(format!("Unexpected token {got_ty} «{got}», expected {ty} «{val}»")))
        }
    }
    fn expect_punc(&mut self, p: &str) -> Result<(), ParseError> {
        self.expect(TT::Punc, p)
    }

    fn mk(&mut self, data: Data, start: usize, end: usize) -> N {
        let s = self.tz.tok_rc(start);
        let e = if end == start { Rc::clone(&s) } else { self.tz.tok_rc(end) };
        Node::spanned(Some(s), Some(e), data)
    }

    fn can_asi(&self) -> bool {
        self.is(TT::Eof, None) || self.is(TT::Punc, Some("}")) || self.tz.has_newline_before(self.token)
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
        self.in_async == self.in_function || (self.in_function == 0 && self.tz.has_directive("use strict"))
    }

    fn handle_regexp(&mut self) -> Result<(), ParseError> {
        if self.is(TT::Operator, Some("/")) || self.is(TT::Operator, Some("/=")) {
            let v = self.sval();
            let rest = if v.len() > 1 { v[1..].to_string() } else { String::new() };
            self.peeked = None;
            self.token = self.tz.next_token(Some(rest)).map_err(|e| self.perr(e))?;
            self.cur = self.tz.kind(self.token);
            self.cur_static = self.tz.static_val(self.token);
        }
        Ok(())
    }

    fn statement(&mut self, export_default: bool, for_body: bool, if_body: bool) -> Result<N, ParseError> {
        let start = self.token;
        self.handle_regexp()?;
        let node = self.statement_inner(export_default, for_body, if_body)?;
        let end = self.prev.unwrap_or(start);
        Ok(self.restamp(node, start, end))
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
    fn move_paren_comments(&mut self, paren: usize, inner_start: Option<usize>, end: usize, inner_end: Option<usize>) {
        if let Some(s) = inner_start {
            let outer = self.tz.comments_before_len(paren);
            self.outer_counts.insert(self.tz.pos_of(paren), outer);
            if outer > 0 || self.tz.comments_before_len(s) > 0 || self.tz.comments_after_len(s) > 0 || s == paren {
                self.comments_moved = true;
            }
            self.tz.merge_comments_before(paren, s);
            if outer == 0 && self.tz.comments_before_len(paren) > 0 && self.tz.first_comment_nlb(paren) == Some(false) {
                let nlb = self.tz.nlb(paren);
                self.tz.set_first_comment_nlb(paren, nlb);
                self.tz.set_nlb(paren, false);
            }
            self.tz.alias_comments_after(paren, s);
        }
        if let Some(e) = inner_end {
            if self.tz.comments_before_len(e) > 0 || self.tz.comments_after_len(end) > 0 || self.tz.comments_before_len(end) > 0 {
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
            assert!(all == dirty, "finish: the pruned search missed a node that holds an out-of-date token");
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
        let mut any = Self::stale_tok(&n.start, stale).is_some() || Self::stale_tok(&n.end, stale).is_some();
        let Some(at) = at else {
            ast::transform_children(n, &mut |c| any |= Self::mark_dirty(c, stale, None, dirty));
            if any {
                dirty.insert(key);
            }
            return any;
        };
        let mut one = |c: &N, dirty: &mut PtrSet| Self::mark_dirty(c, stale, Some(at), dirty);
        match &n.data {
            Data::Toplevel { body } | Data::Block { body } | Data::Default { body } | Data::StaticBlock { body } => {
                any |= Self::mark_list(body, stale, at, dirty);
            }
            Data::Func { kind: _, name, args, body, async_: _, generator: _ } => {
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
            Data::Array { elements: list } | Data::Object { props: list } | Data::Seq { exprs: list } => {
                any |= Self::mark_list(list, stale, at, dirty);
            }
            Data::Call { expr, args, optional: _, is_new: _ } => {
                any |= one(expr, dirty);
                any |= Self::mark_list(args, stale, at, dirty);
            }
            Data::Class { stmt: _, name, extends, props } => {
                for c in [name, extends].into_iter().flatten() {
                    any |= one(c, dirty);
                }
                any |= Self::mark_list(props, stale, at, dirty);
            }
            _ => ast::transform_children(n, &mut |c| any |= Self::mark_dirty(c, stale, Some(at), dirty)),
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
        let in_order = list.iter().all(|c| c.start.is_some()) && list.windows(2).all(|w| start(&w[0]) < start(&w[1]));
        let mut any = false;
        for (j, c) in list.iter().enumerate() {
            let visit = !in_order || {
                let lo = if j == 0 { 0 } else { start(&list[j - 1]).unwrap_or(0) };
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

    fn refresh_tokens(&mut self, n: &N, stale: &PtrMap<usize>, dirty: &PtrSet, memo: &mut PtrMap<N>) -> N {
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

    fn statement_inner(&mut self, export_default: bool, for_body: bool, if_body: bool) -> Result<N, ParseError> {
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
                        if let Data::String { value, quote, units } = &body.data {
                            return Ok(self.mk(
                                Data::Directive { value: value.clone(), quote: *quote, units: units.clone() },
                                body.start.as_ref().map(|_| self.prev.unwrap_or(self.token)).unwrap_or(self.token),
                                self.prev.unwrap_or(self.token),
                            ));
                        }
                    }
                }
                Ok(stat)
            }
            TT::Num | TT::BigInt | TT::Regexp | TT::Operator | TT::Atom | TT::TemplateHead => self.simple_statement(),
            TT::Name => {
                let v = self.sval();
                let pk = self.peek_tok()?;
                if v == "async" && self.is_at(pk, TT::Keyword, Some("function")) {
                    self.bump()?;
                    self.bump()?;
                    if for_body {
                        return Err(self.croak("functions are not allowed as the body of a loop"));
                    }
                    let func = self.function(FuncKind::Decl, false, true, export_default)?;
                    self.ts_ellide = false;
                    return Ok(func);
                }
                if v == "import" && !self.is_at(pk, TT::Punc, Some("(")) && !self.is_at(pk, TT::Punc, Some(".")) {
                    self.bump()?;
                    let node = self.import_statement()?;
                    self.semicolon(false)?;
                    return Ok(node);
                }
                if v == "using" && self.is_at(pk, TT::Name, None) && !self.tz.has_newline_before(pk) {
                    self.bump()?;
                    let node = self.using_decl(false)?;
                    self.semicolon(false)?;
                    return Ok(node);
                }
                if v == "await" && self.can_await() && self.is_at(pk, TT::Name, Some("using")) && !self.tz.has_newline_before(pk) {
                    let (ch, pos) = self.tz.peek_next_token_start_or_newline();
                    if self.tz.ch_starts_binding_identifier(ch.as_deref(), pos) {
                        self.bump()?;
                        let node = self.await_using(false)?;
                        self.semicolon(false)?;
                        return Ok(node);
                    }
                }
                if (v == "type" || v == "interface") && self.is_at(pk, TT::Name, None) && !self.tz.has_newline_before(pk) {
                    // terser returns an empty statement without moving on, so
                    // without TypeScript the next statement fails.
                    if !self.ts {
                        return Err(self.unexpected(self.token));
                    }
                    let t = self.token;
                    if v == "type" {
                        self.typescript_type_statement()?;
                    } else {
                        self.typescript_interface_statement()?;
                    }
                    return Ok(self.mk(Data::Empty, t, t));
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
                    let body = self.statement(false, false, false)?;
                    self.in_loop -= 1;
                    self.expect(TT::Keyword, "while")?;
                    self.expect_punc("(")?;
                    let cond = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    self.semicolon(true)?;
                    Ok(self.mk(Data::Do { body, cond }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
                }
                "while" => {
                    self.bump()?;
                    self.expect_punc("(")?;
                    let cond = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    self.in_loop += 1;
                    let body = self.statement(false, true, false)?;
                    self.in_loop -= 1;
                    Ok(self.mk(Data::While { cond, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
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
                    let func = self.function(FuncKind::Decl, false, false, export_default)?;
                    self.ts_ellide = false;
                    Ok(func)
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
                    Ok(self.mk(Data::Return { value }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
                }
                "switch" => {
                    self.bump()?;
                    self.expect_punc("(")?;
                    let expr = self.expression(true, false)?;
                    self.expect_punc(")")?;
                    let body = self.switch_body()?;
                    Ok(self.mk(Data::Switch { expr, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
                }
                "throw" => {
                    self.bump()?;
                    if self.tz.has_newline_before(self.token) {
                        return Err(self.croak("Illegal newline after 'throw'"));
                    }
                    let value = self.expression(true, false)?;
                    self.semicolon(false)?;
                    Ok(self.mk(Data::Throw { value }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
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
                    let body = self.statement(false, false, false)?;
                    Ok(self.mk(Data::With { expr, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
                }
                "export" => {
                    let pk = self.peek_tok()?;
                    if !self.is_at(pk, TT::Punc, Some("(")) {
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
        Ok(self.mk(Data::Simple { body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
    }

    fn labeled(&mut self) -> Result<N, ParseError> {
        let label = self.symbol(SymKind::Label)?;
        let name = match &label.data {
            Data::Symbol { name, .. } => name.clone(),
            _ => String::new(),
        };
        if name == "await" && self.in_async == self.in_function && self.in_function != 0 {
            return Err(self.at("await cannot be used as label inside async function", self.prev.unwrap_or(self.token)));
        }
        if self.labels.iter().any(|l| l.name == name) {
            return Err(self.croak(format!("Label {name} defined twice")));
        }
        self.expect_punc(":")?;
        self.labels.push(LabelFrame { name: name.clone(), continues: Vec::new() });
        let body = self.statement(false, false, false)?;
        let frame = self.labels.pop().unwrap();
        if !is_iteration(&body) {
            if let Some(tok) = frame.continues.first().copied() {
                return Err(self.at(
                    format!("Continue label `{name}` refers to non-IterationStatement."),
                    tok,
                ));
            }
        }
        Ok(self.mk(Data::Labeled { label, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
    }

    fn break_cont(&mut self, is_break: bool) -> Result<N, ParseError> {
        let label = if !self.can_asi() && self.is(TT::Name, None) {
            let idx = self.token;
            let node = self.symbol(SymKind::LabelRef)?;
            let lname = match &node.data {
                Data::Symbol { name, .. } => name.clone(),
                _ => String::new(),
            };
            if let Some(frame) = self.labels.iter_mut().rev().find(|l| l.name == lname) {
                if !is_break {
                    frame.continues.push(idx);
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
        let data = if is_break { Data::Break { label } } else { Data::Continue { label } };
        Ok(self.mk(data, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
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
        Ok(self.mk(Data::If { cond, body, alt }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
    }

    fn switch_body(&mut self) -> Result<Vec<N>, ParseError> {
        self.expect_punc("{")?;
        let mut body = Vec::new();
        self.in_loop += 1;
        while !self.is(TT::Punc, Some("}")) && !self.is(TT::Eof, None) {
            if self.is(TT::Keyword, Some("case")) {
                let start = self.token;
                self.bump()?;
                let expr = self.expression(true, false)?;
                self.expect_punc(":")?;
                let stmts = self.switch_stmts()?;
                body.push(self.mk(Data::Case { expr, body: stmts }, start, self.prev.unwrap_or(start)));
            } else if self.is(TT::Keyword, Some("default")) {
                let start = self.token;
                self.bump()?;
                self.expect_punc(":")?;
                let stmts = self.switch_stmts()?;
                body.push(self.mk(Data::Default { body: stmts }, start, self.prev.unwrap_or(start)));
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
            && !self.is(TT::Eof, None)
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
            let arg = if self.is(TT::Punc, Some("(")) {
                self.bump()?;
                let a = if self.is(TT::Punc, Some("{")) || self.is(TT::Punc, Some("[")) {
                    self.binding(SymKind::Catch, &mut Tracker::new(false, self.tz.has_directive("use strict"), false))?
                } else {
                    self.symbol(SymKind::Catch)?
                };
                if self.is(TT::Punc, Some(":")) || self.is(TT::Operator, Some("?")) {
                    self.typescript_maybe_annotation()?;
                }
                self.expect_punc(")")?;
                Some(a)
            } else {
                None
            };
            let stmts = self.block()?;
            let bstart = self.prev.unwrap_or(start);
            let b = self.mk(Data::Block { body: stmts }, bstart, bstart);
            Some(self.mk(Data::Catch { arg, body: b }, start, self.prev.unwrap_or(start)))
        } else {
            None
        };
        let finally = if self.is(TT::Keyword, Some("finally")) {
            let start = self.token;
            self.bump()?;
            let stmts = self.block()?;
            let block = self.mk(Data::Block { body: stmts }, start, self.prev.unwrap_or(start));
            Some(self.mk(Data::Finally { body: block }, start, self.prev.unwrap_or(start)))
        } else {
            None
        };
        if catch.is_none() && finally.is_none() {
            return Err(self.croak("Missing catch/finally blocks"));
        }
        Ok(self.mk(Data::Try { body, catch, finally }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
    }

    fn for_stmt(&mut self) -> Result<N, ParseError> {
        let mut await_tok = false;
        if self.is(TT::Name, Some("await")) {
            if !self.can_await() {
                return Err(self.croak("`for await` invalid in this context"));
            }
            await_tok = true;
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
            if await_tok && !is_of {
                return Err(self.croak("`for await` invalid in this context"));
            }
            if is_in || is_of {
                if let Some(init_node) = &init {
                    if let Data::Defs { defs, kind, .. } = &init_node.data {
                        if defs.len() > 1 {
                            return Err(self.at_node(init_node, "Only one variable declaration allowed in for..in loop"));
                        }
                        if is_in && *kind == DefKind::Using {
                            return Err(self.at_node(init_node, "Invalid using declaration in for..in loop"));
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
                let init = init.ok_or_else(|| self.croak("Invalid left-hand side in for..in loop"))?;
                let object = self.expression(true, false)?;
                self.expect_punc(")")?;
                self.in_loop += 1;
                let body = self.statement(false, true, false)?;
                self.in_loop -= 1;
                return if is_in {
                    Ok(self.mk(Data::ForIn { init, object, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
                } else {
                    Ok(self.mk(
                        Data::ForOf { init, object, body, await_: await_tok },
                        self.prev.unwrap_or(self.token),
                        self.prev.unwrap_or(self.token),
                    ))
                };
            }
        } else if await_tok {
            return Err(self.croak("`for await` invalid in this context"));
        }
        self.expect_punc(";")?;
        let cond = if self.is(TT::Punc, Some(";")) { None } else { Some(self.expression(true, false)?) };
        self.expect_punc(";")?;
        let step = if self.is(TT::Punc, Some(")")) { None } else { Some(self.expression(true, false)?) };
        self.expect_punc(")")?;
        self.in_loop += 1;
        let body = self.statement(false, true, false)?;
        self.in_loop -= 1;
        Ok(self.mk(Data::For { init, cond, step, body }, self.prev.unwrap_or(self.token), self.prev.unwrap_or(self.token)))
    }

    fn var_decl(&mut self, kind: DefKind, no_in: bool, await_: bool) -> Result<N, ParseError> {
        let sym = match kind {
            DefKind::Var => SymKind::Var,
            DefKind::Let => SymKind::Let,
            DefKind::Const => SymKind::Const,
            DefKind::Using => SymKind::Using,
        };
        let start = self.prev.unwrap_or(self.token);
        let defs = self.vardefs(no_in, kind, sym)?;
        Ok(self.mk(Data::Defs { kind, defs, await_ }, start, self.prev.unwrap_or(start)))
    }

    fn using_decl(&mut self, no_in: bool) -> Result<N, ParseError> {
        self.var_decl(DefKind::Using, no_in, false)
    }

    fn await_using(&mut self, no_in: bool) -> Result<N, ParseError> {
        // Caller already consumed `await`. The declaration starts there.
        let start = self.prev.unwrap_or(self.token);
        self.bump()?;
        let defs = self.vardefs(no_in, DefKind::Using, SymKind::Using)?;
        Ok(self.mk(Data::Defs { kind: DefKind::Using, defs, await_: true }, start, self.prev.unwrap_or(start)))
    }

    fn vardefs(&mut self, no_in: bool, kind: DefKind, sym: SymKind) -> Result<Vec<N>, ParseError> {
        let mut defs = Vec::new();
        loop {
            let start = self.token;
            if self.is(TT::Punc, Some("{")) || self.is(TT::Punc, Some("[")) {
                // `var { a } = b`: no check of the name, none of the initializer.
                let name = self.binding(sym, &mut Tracker::new(false, self.tz.has_directive("use strict"), kind == DefKind::Var))?;
                let value = if self.is(TT::Operator, Some("=")) {
                    self.bump()?;
                    Some(self.expression(false, no_in)?)
                } else {
                    None
                };
                defs.push(self.mk(Data::VarDef { name, value }, start, self.prev.unwrap_or(start)));
            } else {
                let name = self.symbol(sym)?;
                let value = if self.is(TT::Operator, Some("=")) {
                    self.bump()?;
                    Some(self.expression(false, no_in)?)
                } else if !no_in && matches!(kind, DefKind::Const | DefKind::Using) {
                    let label = match kind {
                        DefKind::Const => "const",
                        DefKind::Using => "using",
                        _ => "const",
                    };
                    return Err(self.croak(format!("Missing initializer in {label} declaration")));
                } else {
                    None
                };
                let def = self.mk(Data::VarDef { name, value }, start, self.prev.unwrap_or(start));
                // Checked once the definition is built, after its value.
                if matches!(&def.data, Data::VarDef { name, .. } if matches!(&name.data, Data::Symbol { name, .. } if name == "import")) {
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

    fn function(&mut self, kind: FuncKind, generator: bool, async_: bool, export_default: bool) -> Result<N, ParseError> {
        let mut generator = generator;
        let mut kind = kind;
        if self.is(TT::Operator, Some("*")) {
            generator = true;
            self.bump()?;
        }
        let in_stmt = kind == FuncKind::Decl;
        let name = if self.is(TT::Name, None) {
            Some(self.symbol(if in_stmt { SymKind::Defun } else { SymKind::Lambda })?)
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
        if self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        let start = self.token;
        let (args, body) = self.function_body(true, generator, async_, true)?;
        if self.ts_ellide {
            // `typescript_ellide`: a declaration without a body. The caller takes
            // the flag and drops the function.
            return Ok(self.mk(Data::Empty, start, self.prev.unwrap_or(start)));
        }
        Ok(self.mk(
            Data::Func { kind, name, args, body, async_, generator },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn function_body(&mut self, block: bool, generator: bool, async_: bool, parse_params: bool) -> Result<(Vec<N>, Vec<N>), ParseError> {
        let loop_ = self.in_loop;
        let labels = self.labels.clone();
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
            let args = self.parameters()?;
            if self.is(TT::Punc, Some(":")) {
                self.typescript_type_annotation()?;
            }
            if block && !self.is(TT::Punc, Some("{")) && self.ts {
                // terser returns before restoring the function state.
                self.ts_ellide = true;
                return Ok((args, Vec::new()));
            }
            args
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
            self.tz.pop_directives_stack();
            b
        } else {
            let start = self.token;
            let value = self.expression(false, false)?;
            vec![self.mk(Data::Return { value: Some(value) }, start, self.prev.unwrap_or(start))]
        };
        self.in_function -= 1;
        self.in_loop = loop_;
        self.labels = labels;
        self.in_generator = gen;
        self.in_async = asy;
        Ok((args, body))
    }

    fn parameters(&mut self) -> Result<Vec<N>, ParseError> {
        let mut tr = Tracker::new(true, self.tz.has_directive("use strict"), false);
        self.expect_punc("(")?;
        let mut params = Vec::new();
        while !self.is(TT::Punc, Some(")")) {
            if self.is(TT::Name, Some("this")) && self.typescript_skip_this_type()? {
                continue;
            }
            params.push(self.parameter(&mut tr)?);
            if !self.is(TT::Punc, Some(")")) {
                self.expect_punc(",")?;
            }
            if matches!(params.last().map(|p| &p.data), Some(Data::Spread { .. })) {
                break;
            }
        }
        self.bump()?;
        self.check_strict(&tr)?;
        Ok(params)
    }

    fn parameter(&mut self, tr: &mut Tracker) -> Result<N, ParseError> {
        let mut expand = None;
        if self.is(TT::Expand, None) || self.is(TT::Punc, Some("...")) || self.tv() == "..." {
            expand = Some(self.token);
            tr.spread = true;
            self.bump()?;
        }
        let mut param = self.binding(SymKind::Funarg, tr)?;
        if self.is(TT::Punc, Some(":")) || self.is(TT::Operator, Some("?")) {
            self.typescript_maybe_annotation()?;
        }
        if self.is(TT::Operator, Some("=")) && expand.is_none() {
            tr.default_assign = true;
            let start = self.token_index_of(&param).unwrap_or(self.token);
            self.bump()?;
            let right = self.expression(false, false)?;
            param = self.mk(Data::DefaultAssign { left: param, right }, start, self.prev.unwrap_or(self.token));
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

    fn binding(&mut self, sym: SymKind, tr: &mut Tracker) -> Result<N, ParseError> {
        if self.is(TT::Punc, Some("[")) {
            return self.array_binding(sym, tr);
        }
        if self.is(TT::Punc, Some("{")) {
            return self.object_binding(sym, tr);
        }
        if self.is(TT::Name, None) {
            if self.tv() == "this" {
                return Err(self.unexpected(self.token));
            }
            if tr.is_param {
                self.track_name(tr, self.token)?;
            }
            return self.symbol(sym);
        }
        Err(self.croak("Invalid function parameter"))
    }

    fn track_name(&mut self, tr: &mut Tracker, tok: usize) -> Result<(), ParseError> {
        let name = self.tz.val_str(tok);
        if !tr.names.insert(name.clone()) {
            if tr.duplicate.is_none() {
                tr.duplicate = Some(tok);
            }
            self.check_strict(tr)?;
        } else if tr.is_param && tr.strict && matches!(name.as_str(), "arguments" | "eval" | "yield") {
            return Err(self.at(format!("Unexpected {name} identifier as parameter inside strict mode"), tok));
        }
        Ok(())
    }

    fn array_binding(&mut self, sym: SymKind, tr: &mut Tracker) -> Result<N, ParseError> {
        let start = self.token;
        self.bump()?;
        let mut names = Vec::new();
        let mut first = true;
        while !self.is(TT::Punc, Some("]")) {
            if first {
                first = false;
            } else {
                self.expect_punc(",")?;
            }
            if self.is(TT::Punc, Some("]")) {
                break;
            }
            let mut expand = None;
            if self.tv() == "..." {
                expand = Some(self.token);
                tr.spread = true;
                self.bump()?;
            }
            if self.is(TT::Punc, Some(",")) {
                names.push(self.mk(Data::Hole, self.token, self.token));
                continue;
            }
            let mut el = self.binding(sym, tr)?;
            if self.is(TT::Operator, Some("=")) && expand.is_none() {
                tr.default_assign = true;
                self.bump()?;
                let right = self.expression(false, false)?;
                el = self.mk(Data::DefaultAssign { left: el, right }, start, self.prev.unwrap_or(start));
            }
            if let Some(exp) = expand {
                if !self.is(TT::Punc, Some("]")) {
                    return Err(self.croak("Rest element must be last element"));
                }
                el = self.mk(Data::Spread { expr: el }, exp, exp);
            }
            names.push(el);
        }
        self.expect_punc("]")?;
        Ok(self.mk(Data::Destructuring { array: true, names }, start, self.prev.unwrap_or(start)))
    }

    fn object_binding(&mut self, sym: SymKind, tr: &mut Tracker) -> Result<N, ParseError> {
        let start = self.token;
        self.bump()?;
        let mut names = Vec::new();
        let mut first = true;
        while !self.is(TT::Punc, Some("}")) {
            if first {
                first = false;
            } else {
                self.expect_punc(",")?;
            }
            if self.is(TT::Punc, Some("}")) {
                break;
            }
            if self.tv() == "..." {
                let exp = self.token;
                self.bump()?;
                let expr = self.binding(sym, tr)?;
                names.push(self.mk(Data::Spread { expr }, exp, self.prev.unwrap_or(exp)));
                continue;
            }
            if self.is(TT::Punc, Some("[")) {
                let prop_start = self.token;
                self.bump()?;
                let expr = self.expression(false, false)?;
                self.expect_punc("]")?;
                self.expect_punc(":")?;
                let value = self.binding(sym, tr)?;
                names.push(self.mk(
                    Data::Prop {
                        method: None,
                        key: Key::Computed(expr),
                        value,
                        static_: false,
                        private: false,
                        generator: false,
                        async_: false,
                    },
                    prop_start,
                    self.prev.unwrap_or(prop_start),
                ));
                continue;
            }
            let prop_start = self.token;
            if self.is(TT::Name, None) {
                let pk = self.peek_tok()?;
                let pv = self.tz.str_val(pk).unwrap_or("").to_string();
                if matches!(pv.as_str(), "," | "}" | "=") {
                    let key_name = self.sval();
                    if tr.is_param {
                        self.track_name(tr, self.token)?;
                    }
                    let value = self.symbol(sym)?;
                    let mut value = value;
                    if self.is(TT::Operator, Some("=")) {
                        tr.default_assign = true;
                        self.bump()?;
                        let right = self.expression(false, false)?;
                        value = self.mk(Data::DefaultAssign { left: value.clone(), right }, prop_start, self.prev.unwrap_or(prop_start));
                    }
                    names.push(self.mk(
                        Data::Prop {
                            method: None,
                            key: Key::Static { name: key_name, quote: None },
                            value,
                            static_: false,
                            private: false,
                            generator: false,
                            async_: false,
                        },
                        prop_start,
                        self.prev.unwrap_or(prop_start),
                    ));
                    continue;
                }
            }
            let (key, quote) = self.property_key()?;
            self.expect_punc(":")?;
            let mut value = self.binding(sym, tr)?;
            if self.is(TT::Operator, Some("=")) {
                self.bump()?;
                let right = self.expression(false, false)?;
                value = self.mk(Data::DefaultAssign { left: value, right }, prop_start, self.prev.unwrap_or(prop_start));
            }
            let key = match key {
                Some(k) => Key::Static { name: k, quote },
                None => return Err(self.unexpected(prop_start)),
            };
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
                prop_start,
                self.prev.unwrap_or(prop_start),
            ));
        }
        self.expect_punc("}")?;
        Ok(self.mk(Data::Destructuring { array: false, names }, start, self.prev.unwrap_or(start)))
    }

    fn symbol(&mut self, kind: SymKind) -> Result<N, ParseError> {
        if !self.is(TT::Name, None) && !self.is(TT::PrivateName, None) {
            return Err(self.croak("Name expected"));
        }
        let name = self.sval();
        let start = self.token;
        let quote = self.tz.quote(start);
        self.verify_symbol(&name, kind, start)?;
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
        if self.in_generator() && name == "yield" {
            return Err(self.at("Yield cannot be used as identifier inside generators", tok));
        }
        if self.tz.has_directive("use strict") {
            if name == "yield" {
                return Err(self.at("Unexpected yield identifier inside strict mode", tok));
            }
            let decl = !matches!(kind, SymKind::Ref | SymKind::Label | SymKind::LabelRef);
            if decl && (name == "arguments" || name == "eval") {
                if matches!(kind, SymKind::Funarg | SymKind::Catch) {
                    return Err(self.at(format!("Unexpected {name} identifier as parameter inside strict mode"), tok));
                }
                return Err(self.at(format!("Unexpected {name} in strict mode"), tok));
            }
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
            return Ok(self.mk(Data::Assign { op, left, right, logical }, start, self.prev.unwrap_or(start)));
        }
        Ok(left)
    }

    fn maybe_conditional(&mut self, no_in: bool) -> Result<N, ParseError> {
        let start = self.token;
        let expr = self.expr_ops(no_in, 0, true)?;
        if self.is(TT::Operator, Some("?")) {
            self.bump()?;
            if self.is(TT::Punc, Some(":")) && self.typescript_maybe_annotation()? {
                return Ok(expr);
            }
            let cons = self.expression(false, false)?;
            self.expect_punc(":")?;
            let alt = self.expression(false, no_in)?;
            return Ok(self.mk(Data::Cond { cond: expr, cons, alt }, start, self.prev.unwrap_or(start)));
        }
        Ok(expr)
    }

    fn expr_ops(&mut self, no_in: bool, min_prec: i32, allow_arrows: bool) -> Result<N, ParseError> {
        if !no_in && min_prec < prec("in") && self.is(TT::PrivateName, None) {
            if !self.in_class {
                return Err(self.croak("Private field must be used in an enclosing class"));
            }
            let start = self.token;
            let key = self.mk(Data::Symbol { name: self.sval(), kind: SymKind::Private, quote: None }, start, start);
            self.bump()?;
            self.expect(TT::Operator, "in")?;
            let value = self.expr_ops(no_in, prec("in"), false)?;
            let node = self.mk(Data::PrivateIn { key, value }, start, self.prev.unwrap_or(start));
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
                if let Data::Unary { op: uop, prefix: true, .. } = &left.data {
                    if uop != "++" && uop != "--" {
                        let is_paren = left.start.as_ref().and_then(|t| self.tz.index_of_tok(t)).is_some_and(|i| self.is_at(i, TT::Punc, Some("(")));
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
            left = self.mk(Data::Binary { op: op.into_owned(), left, right }, span_start, end);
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
                return Err(self.at(format!("Invalid use of {op} operator"), start));
            }
            if op == "delete" {
                if let Data::Symbol { kind: SymKind::Ref, .. } = &expr.data {
                    if self.tz.has_directive("use strict") {
                        let line = expr.start.as_ref().map(|t| t.line).unwrap_or(0);
                        let col = expr.start.as_ref().map(|t| t.col).unwrap_or(0);
                        return Err(ParseError {
                            message: "Calling delete on expression not allowed in strict mode".into(),
                            line,
                            col,
                        });
                    }
                }
            }
            return Ok(self.mk(Data::Unary { op, expr, prefix: true }, start, self.prev.unwrap_or(start)));
        }
        let start = self.token;
        let mut val = self.expr_atom(self.arrows_ok)?;
        while self.is(TT::Operator, None) && is_unary_postfix(self.tv()) && !self.tz.has_newline_before(self.token) {
            if matches!(val.data, Data::Func { kind: FuncKind::Arrow, .. }) {
                return Err(self.unexpected(self.token));
            }
            let op = self.sval();
            if !is_assignable(&val) {
                return Err(self.at(format!("Invalid use of {op} operator"), self.token));
            }
            let end = self.token;
            self.bump()?;
            val = self.mk(Data::Unary { op, expr: val, prefix: false }, start, end);
        }
        if self.is(TT::Name, Some("as")) || self.is(TT::Name, Some("satisfies")) {
            self.typescript_as_satisfies()?;
        }
        Ok(val)
    }

    fn expr_atom(&mut self, allow_arrows: bool) -> Result<N, ParseError> {
        if self.is(TT::Operator, Some("<")) {
            self.typescript_skip_type_parameters_before_call()?;
        }
        if self.is(TT::Operator, Some("new")) {
            return self.new_expr(true);
        }
        if self.is(TT::Name, Some("import")) {
            return self.import_expr();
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
        if async_node.is_some() && self.is(TT::Operator, Some("<")) {
            // async <T>() => null
            self.typescript_skip_type_parameters_before_call()?;
        }
        if self.is(TT::Punc, None) {
            match self.tv() {
                "(" => {
                    let paren = self.token;
                    let exprs = self.params_or_seq(self.arrows_ok, async_node.is_none())?;
                    if self.arrows_ok && self.is(TT::Punc, Some(":")) {
                        self.typescript_type_annotation()?;
                    }
                    if self.arrows_ok && self.is(TT::Arrow, Some("=>")) {
                        let args = self.to_fun_args_list(exprs)?;
                        return self.arrow(start, args, async_node.is_some());
                    }
                    let end = self.prev.unwrap_or(start);
                    let ex = if let Some(callee) = async_node {
                        // `new AST_Call({ expression: async, args })` has no tokens yet.
                        let ex = self.mk(Data::Call { expr: callee, args: exprs, optional: false, is_new: false }, start, end);
                        self.annotate(&ex, ex.start.as_deref());
                        ex
                    } else if exprs.len() == 1 {
                        let ex = exprs.into_iter().next().unwrap();
                        let inner_start = ex.start.as_ref().and_then(|t| self.tz.index_of_pos(t.pos));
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
                    return self.subscripts(ex, true);
                }
                "[" => {
                    let arr = self.array_lit()?;
                    return self.subscripts(arr, true);
                }
                "{" => {
                    let obj = self.object_lit()?;
                    return self.subscripts(obj, true);
                }
                _ => {
                    if async_node.is_none() {
                        return Err(self.unexpected(self.token));
                    }
                }
            }
        }
        if self.is(TT::Name, None) {
            let pk = self.peek_tok()?;
            if self.arrows_ok && self.tz.kind(pk) == TT::Arrow {
                let name = self.sval();
                let param = self.mk(Data::Symbol { name, kind: SymKind::Funarg, quote: None }, start, start);
                self.bump()?;
                return self.arrow(start, vec![param], async_node.is_some());
            }
        }
        if self.is(TT::Keyword, Some("function")) {
            self.bump()?;
            let func = self.function(FuncKind::Expr, false, async_node.is_some(), false)?;
            if std::mem::take(&mut self.ts_ellide) {
                return Err(self.typescript_croak());
            }
            // terser `func.start = start; func.end = prev()`: the `function` (or `async`)
            // token, whose `comments_before` a parenthesis around the function shares.
            let end = self.prev.unwrap_or(start);
            let func = self.restamp(func, start, end);
            return self.subscripts(func, true);
        }
        if let Some(node) = async_node {
            return self.subscripts(node, true);
        }
        if self.is(TT::Keyword, Some("class")) {
            self.bump()?;
            let cls = self.class_decl(false, false)?;
            return self.subscripts(cls, true);
        }
        if self.is(TT::TemplateHead, None) {
            let t = self.template_string()?;
            return self.subscripts(t, true);
        }
        if matches!(self.kind(), TT::Name | TT::Num | TT::BigInt | TT::Str | TT::Regexp | TT::Atom) {
            let node = self.atom_node()?;
            return self.subscripts(node, true);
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
                    Data::Symbol { name, kind: SymKind::Ref, quote }
                }
            }
            TT::Num => {
                let n = self.tz.num_val(start).unwrap_or(f64::NAN);
                if n.is_infinite() {
                    Data::Infinity
                } else {
                    Data::Number { value: n, raw: self.tz.latest_raw() }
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
                let (source, flags) = split_regexp(&raw);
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
            return self.subscripts(node, true);
        }
        let expr = self.expr_atom_no_call()?;
        let args = if self.is(TT::Punc, Some("(")) {
            self.bump()?;
            self.expr_list(")", true, false)?
        } else {
            Vec::new()
        };
        let node = self.mk(Data::Call { expr, args, optional: false, is_new: true }, start, self.prev.unwrap_or(start));
        self.annotate(&node, node.start.as_deref());
        self.subscripts(node, allow_calls)
    }

    fn expr_atom_no_call(&mut self) -> Result<N, ParseError> {
        // expr_atom with allow_calls false is only used for `new`. Reuse expr_atom but stop calls
        // by parsing a restricted atom. Fall back to expr_atom which allows calls; `new foo()` is
        // `new` + member, and the call parens belong to new. expr_atom's subscripts would consume
        // the call. So parse without subscripts' calls.
        self.expr_atom_limited()
    }

    fn expr_atom_limited(&mut self) -> Result<N, ParseError> {
        if self.is(TT::Operator, Some("new")) {
            return self.new_expr(false);
        }
        let start = self.token;
        if self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let expr = self.expression(true, false)?;
            self.expect_punc(")")?;
            return self.subscripts_limited(expr);
        }
        if self.is(TT::Punc, Some("[")) {
            let arr = self.array_lit()?;
            return self.subscripts_limited(arr);
        }
        if self.is(TT::Punc, Some("{")) {
            let obj = self.object_lit()?;
            return self.subscripts_limited(obj);
        }
        if self.is(TT::Keyword, Some("function")) {
            self.bump()?;
            let func = self.function(FuncKind::Expr, false, false, false)?;
            if std::mem::take(&mut self.ts_ellide) {
                return Err(self.typescript_croak());
            }
            return self.subscripts_limited(func);
        }
        if self.is(TT::Keyword, Some("class")) {
            self.bump()?;
            let cls = self.class_decl(false, false)?;
            return self.subscripts_limited(cls);
        }
        if matches!(self.kind(), TT::Name | TT::Num | TT::BigInt | TT::Str | TT::Regexp | TT::Atom | TT::TemplateHead) {
            let node = if self.is(TT::TemplateHead, None) { self.template_string()? } else { self.atom_node()? };
            let _ = start;
            return self.subscripts_limited(node);
        }
        Err(self.unexpected(self.token))
    }

    fn subscripts_limited(&mut self, expr: N) -> Result<N, ParseError> {
        // `new`'s callee includes member access and tagged templates, not calls.
        self.subscripts_chain(expr, false, false)
    }

    fn subscripts(&mut self, expr: N, allow_calls: bool) -> Result<N, ParseError> {
        self.subscripts_chain(expr, allow_calls, false)
    }

    fn subscripts_chain(&mut self, expr: N, allow_calls: bool, is_chain: bool) -> Result<N, ParseError> {
        let head = expr.start.clone();
        self.subscripts_from(expr, allow_calls, is_chain, head)
    }

    /// terser `subscripts`: every node of the chain gets `start = expr.start`,
    /// the chain's first token (`head`), and `annotate` reads that token. The
    /// port's nodes start at their own operator token.
    fn subscripts_from(&mut self, expr: N, allow_calls: bool, is_chain: bool, head: Option<Rc<ast::Tok>>) -> Result<N, ParseError> {
        let mut expr = expr;
        // terser `annotate(subscripts(new AST_Dot / AST_Sub ...))`: the last node of a
        // chain with a member access gets the head token's annotation.
        let mut member = false;
        loop {
            if allow_calls && self.is(TT::Operator, Some("<")) {
                self.typescript_skip_type_parameters_before_call()?;
            }
            member |= self.is(TT::Punc, Some(".")) || self.is(TT::Punc, Some("["));
            if self.is(TT::Punc, Some(".")) || self.is(TT::Punc, Some("[")) || (allow_calls && self.is(TT::Punc, Some("("))) || self.is(TT::Punc, Some("?.")) || self.is(TT::TemplateHead, None)
            {
                if self.is(TT::TemplateHead, None) {
                    if is_chain {
                        return Err(self.unexpected(self.token));
                    }
                    let expr_start = expr.start.clone();
                    let template = self.template_string()?;
                    let start = self.prev.unwrap_or(self.token);
                    let node = self.mk(Data::TaggedTemplate { tag: expr, template }, start, self.prev.unwrap_or(start));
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

    fn one_subscript(&mut self, expr: N, allow_calls: bool, head: Option<&ast::Tok>) -> Result<N, ParseError> {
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
            let node = self.mk(Data::Dot { expr, prop, optional: false, quote: None, private }, start, self.prev.unwrap_or(start));
            return Ok(self.with_start(node, expr_start));
        }
        if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let prop = self.expression(true, false)?;
            self.expect_punc("]")?;
            let node = self.mk(Data::Sub { expr, prop, optional: false }, start, self.prev.unwrap_or(start));
            return Ok(self.with_start(node, expr_start));
        }
        if allow_calls && self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let args = self.call_args()?;
            let call = self.mk(Data::Call { expr, args, optional: false, is_new: false }, start, self.prev.unwrap_or(start));
            let call = self.with_start(call, expr_start);
            self.annotate(&call, head);
            return Ok(call);
        }
        Ok(expr)
    }

    fn optional_chain(&mut self, expr: N, allow_calls: bool, ann_head: Option<Rc<ast::Tok>>) -> Result<N, ParseError> {
        let head = expr.start.clone();
        let start = self.token;
        self.bump()?;
        if allow_calls && self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        let inner = if allow_calls && self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let args = self.call_args()?;
            let call = self.mk(Data::Call { expr, args, optional: true, is_new: false }, start, self.prev.unwrap_or(start));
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
            let node = self.mk(Data::Dot { expr, prop, optional: true, quote: None, private }, start, self.prev.unwrap_or(start));
            self.with_start(node, head.clone())
        } else if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let prop = self.expression(true, false)?;
            self.expect_punc("]")?;
            let node = self.mk(Data::Sub { expr, prop, optional: true }, start, self.prev.unwrap_or(start));
            self.with_start(node, head.clone())
        } else {
            return Err(self.unexpected(self.token));
        };
        let continued = self.subscripts_from(inner, allow_calls, true, ann_head)?;
        if matches!(continued.data, Data::Chain { .. }) {
            return Ok(self.with_start(continued, head));
        }
        let chain = self.mk(Data::Chain { expr: continued }, start, self.prev.unwrap_or(start));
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

    fn expr_list(&mut self, closing: &str, trailing: bool, holes: bool) -> Result<Vec<N>, ParseError> {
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
        let elements = self.expr_list("]", true, true)?;
        Ok(self.mk(Data::Array { elements }, start, self.prev.unwrap_or(start)))
    }

    fn object_lit(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        self.expect_punc("{")?;
        let mut props = Vec::new();
        let mut first = true;
        while !self.is(TT::Punc, Some("}")) {
            if first {
                first = false;
            } else {
                self.expect_punc(",")?;
            }
            if self.is(TT::Punc, Some("}")) {
                break;
            }
            let prop_start = self.token;
            if self.is(TT::PrivateName, None) {
                return Err(self.croak("private fields are not allowed in an object"));
            }
            if self.tv() == "..." {
                self.bump()?;
                let expr = self.expression(false, false)?;
                props.push(self.mk(Data::Spread { expr }, prop_start, self.prev.unwrap_or(prop_start)));
                continue;
            }
            if let Some(prop) = self.method_or_key(false)? {
                if !std::mem::take(&mut self.ts_ellide) {
                    // terser `object_or_destructuring_`: `annotate(kv)` and the accessors' `annotate`.
                    self.annotate(&prop, prop.start.as_deref());
                    props.push(prop);
                }
                continue;
            }
            let (key_name, quote) = self.property_key()?;
            let value = if !self.is(TT::Punc, Some(":")) {
                let name = key_name.clone().unwrap_or_default();
                self.mk(Data::Symbol { name, kind: SymKind::Ref, quote: None }, self.prev.unwrap_or(prop_start), self.prev.unwrap_or(prop_start))
            } else {
                self.bump()?;
                self.expression(false, false)?
            };
            let key = match key_name {
                Some(name) => Key::Static { name, quote },
                None => return Err(self.unexpected(prop_start)),
            };
            let prop = self.mk(
                Data::Prop { method: None, key, value, static_: false, private: false, generator: false, async_: false },
                prop_start,
                self.prev.unwrap_or(prop_start),
            );
            self.annotate(&prop, prop.start.as_deref());
            props.push(prop);
        }
        self.expect_punc("}")?;
        Ok(self.mk(Data::Object { props }, start, self.prev.unwrap_or(start)))
    }

    fn method_or_key(&mut self, is_class: bool) -> Result<Option<N>, ParseError> {
        let start = self.token;
        let mut static_ = false;
        let mut async_ = false;
        let mut generator = false;
        let mut accessor: Option<String> = None;
        // `typescript_is_accessibility_modifier`: `public`, `private` and
        // `protected` before a class element's name.
        if self.ts && is_class && self.is(TT::Name, None) && matches!(self.tv(), "public" | "private" | "protected") {
            let pk = self.peek_tok()?;
            if !self.ts_method_start(pk) {
                self.bump()?;
            }
        }
        if is_class && self.is(TT::Name, Some("static")) {
            let pk = self.peek_tok()?;
            let next_is_method_end = self.is_at(pk, TT::Punc, Some("("))
                || self.is_at(pk, TT::Punc, Some(","))
                || self.is_at(pk, TT::Punc, Some("}"))
                || self.is_at(pk, TT::Punc, Some(";"))
                || self.is_at(pk, TT::Operator, Some("="));
            if !next_is_method_end {
                if self.is_at(pk, TT::Punc, Some("{")) {
                    self.bump()?;
                    let body = self.block()?;
                    return Ok(Some(self.mk(Data::StaticBlock { body }, start, self.prev.unwrap_or(start))));
                }
                static_ = true;
                self.bump()?;
            }
        }
        // `typescript_is_readonly`
        if self.ts && self.is(TT::Name, Some("readonly")) {
            let pk = self.peek_tok()?;
            if !self.ts_method_start(pk) {
                self.bump()?;
            }
        }
        if self.tv() == "async" {
            let pk = self.peek_tok()?;
            let ends = self.is_at(pk, TT::Punc, Some("("))
                || self.is_at(pk, TT::Punc, Some(":"))
                || self.is_at(pk, TT::Operator, Some("="))
                || self.is_at(pk, TT::Punc, Some(";"))
                || self.is_at(pk, TT::Punc, Some("}"))
                || self.is_at(pk, TT::Punc, Some(","));
            if !ends && !self.is(TT::PrivateName, None) {
                async_ = true;
                self.bump()?;
            }
        }
        if self.is(TT::Operator, Some("*")) {
            generator = true;
            self.bump()?;
        }
        if self.tv() == "get" || self.tv() == "set" {
            let pk = self.peek_tok()?;
            let ends = self.is_at(pk, TT::Punc, Some("("))
                || self.is_at(pk, TT::Punc, Some(":"))
                || self.is_at(pk, TT::Operator, Some("="))
                || self.is_at(pk, TT::Punc, Some(";"))
                || self.is_at(pk, TT::Punc, Some("}"))
                || self.is_at(pk, TT::Punc, Some(","));
            if !ends {
                accessor = Some(self.sval());
                self.bump()?;
            }
        }
        if self.is(TT::Punc, Some("(")) && !is_class {
            // concise method whose name was already... we haven't read the name.
        }
        let private = self.is(TT::PrivateName, None);
        let key_tok = self.token;
        let quote = self.tz.quote(key_tok);
        let key = if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            let expr = self.expression(false, false)?;
            // `as_property_name(true)`: a class index signature `[key: T]: U`.
            if is_class && self.is(TT::Punc, Some(":")) && self.typescript_type_annotation()? {
                self.expect_punc("]")?;
                if self.is(TT::Punc, Some(":")) {
                    self.typescript_type_annotation()?;
                }
                self.ts_ellide = true;
                return Ok(Some(self.mk(Data::Empty, start, self.prev.unwrap_or(start))));
            }
            self.expect_punc("]")?;
            Key::Computed(expr)
        } else if self.is(TT::Operator, None) && self.tv().chars().all(|c| c.is_ascii_alphabetic()) {
            let name = self.sval();
            self.bump()?;
            Key::Static { name, quote: None }
        } else if self.is(TT::Name, None)
            || self.is(TT::PrivateName, None)
            || self.is(TT::Str, None)
            || self.is(TT::Keyword, None)
            || self.is(TT::Atom, None)
            || self.is(TT::Num, None)
            || self.is(TT::BigInt, None)
            || (self.is(TT::Operator, None) && matches!(self.tv(), "delete" | "in" | "instanceof" | "new" | "typeof" | "void"))
        {
            let name = if self.is(TT::Num, None) {
                self.tz.num_val(self.token).map(crate::token::js_num_to_string).unwrap_or_else(|| self.sval())
            } else {
                self.sval()
            };
            self.bump()?;
            if private && (self.is(TT::Keyword, Some("function")) || self.is(TT::Punc, Some("{"))) {
                return Err(self.unexpected(self.token));
            }
            if private || self.tz.kind(key_tok) == TT::PrivateName {
                Key::Private(name)
            } else {
                Key::Static { name, quote }
            }
        } else if is_class && (self.is(TT::Punc, Some(";")) || self.is(TT::Punc, Some("}"))) {
            return Ok(None);
        } else {
            return Ok(None);
        };
        if is_class && self.is(TT::Punc, Some(":")) {
            self.typescript_type_annotation()?;
        }
        if is_class && accessor.is_none() && self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        if accessor.is_some() && self.is(TT::Operator, Some("<")) {
            // `function_(AST_Accessor)`
            self.typescript_type_parameters()?;
        }
        if accessor.is_some() || self.is(TT::Punc, Some("(")) {
            let method = match accessor.as_deref() {
                Some("get") => Some(MethodKind::Get),
                Some("set") => Some(MethodKind::Set),
                _ => Some(MethodKind::Method),
            };
            let (args, body) = self.function_body(true, generator, async_, true)?;
            if self.ts_ellide {
                // A method without a body: the caller drops it.
                return Ok(Some(self.mk(Data::Empty, start, self.prev.unwrap_or(start))));
            }
            let value = self.mk(
                Data::Func {
                    kind: if accessor.is_some() { FuncKind::Accessor } else { FuncKind::Expr },
                    name: None,
                    args,
                    body,
                    async_,
                    generator,
                },
                key_tok,
                self.prev.unwrap_or(key_tok),
            );
            let private_key = matches!(key, Key::Private(_));
            return Ok(Some(self.mk(
                Data::Prop { method, key, value, static_, private: private_key, generator, async_ },
                start,
                self.prev.unwrap_or(start),
            )));
        }
        if is_class {
            let value = if self.is(TT::Operator, Some("=")) {
                self.bump()?;
                Some(self.expression(false, false)?)
            } else {
                None
            };
            if value.is_some()
                || self.is(TT::Punc, Some(";"))
                || self.is(TT::Punc, Some("}"))
                || self.is(TT::Punc, Some("["))
                || self.is(TT::Name, None)
                || self.is(TT::PrivateName, None)
                || self.is(TT::Str, None)
                || self.is(TT::Num, None)
                || self.is(TT::BigInt, None)
                || self.is(TT::Operator, Some("*"))
            {
                if self.is(TT::Punc, Some(";")) {
                    // semicolon printed by the field printer; consume it so the class loop progresses
                    self.bump()?;
                }
                let private_key = matches!(key, Key::Private(_)) || private;
                return Ok(Some(self.mk(
                    Data::Field { key, value, static_, private: private_key },
                    start,
                    self.prev.unwrap_or(start),
                )));
            }
            return Err(self.unexpected(self.token));
        }
        // Not a method. Rewind is hard; signal the caller by returning None only when we didn't consume.
        // We already consumed the key. Build a keyval and let the caller not double-read.
        // Represent a pending key by returning a Prop with a dummy and let object_lit handle colon.
        // If the next token is `:`, this is a keyval and we should not have returned None.
        if self.is(TT::Punc, Some(":")) || self.is(TT::Operator, Some("=")) {
            let value = if self.is(TT::Punc, Some(":")) {
                self.bump()?;
                self.expression(false, false)?
            } else {
                let name = match &key {
                    Key::Static { name, .. } => name.clone(),
                    _ => String::new(),
                };
                let sym = self.mk(Data::Symbol { name, kind: SymKind::Ref, quote: None }, key_tok, key_tok);
                if self.is(TT::Operator, Some("=")) {
                    self.bump()?;
                    let right = self.expression(false, false)?;
                    self.mk(Data::DefaultAssign { left: sym, right }, key_tok, self.prev.unwrap_or(key_tok))
                } else {
                    sym
                }
            };
            return Ok(Some(self.mk(
                Data::Prop { method: None, key, value, static_: false, private: false, generator: false, async_: false },
                start,
                self.prev.unwrap_or(start),
            )));
        }
        let name = match &key {
            Key::Static { name, .. } => name.clone(),
            Key::Private(name) => name.clone(),
            Key::Computed(_) => String::new(),
        };
        let value = self.mk(Data::Symbol { name, kind: SymKind::Ref, quote: None }, key_tok, key_tok);
        Ok(Some(self.mk(
            Data::Prop { method: None, key, value, static_: false, private: false, generator: false, async_: false },
            start,
            self.prev.unwrap_or(start),
        )))
    }

    fn property_key(&mut self) -> Result<(Option<String>, Option<char>), ParseError> {
        if self.is(TT::Punc, Some("[")) {
            return Ok((None, None));
        }
        let word_op = self.is(TT::Operator, None) && self.tv().chars().all(|c| c.is_ascii_alphabetic());
        let ok = self.is(TT::Name, None)
            || self.is(TT::PrivateName, None)
            || self.is(TT::Str, None)
            || self.is(TT::Keyword, None)
            || self.is(TT::Atom, None)
            || self.is(TT::Num, None)
            || self.is(TT::BigInt, None)
            || word_op;
        if !ok {
            return Err(self.unexpected(self.token));
        }
        let quote = self.tz.quote(self.token);
        let name = if self.is(TT::Num, None) {
            self.tz.num_val(self.token).map(crate::token::js_num_to_string).unwrap_or_else(|| self.sval())
        } else {
            self.sval()
        };
        self.bump()?;
        Ok((Some(name), quote))
    }

    fn class_decl(&mut self, stmt: bool, export_default: bool) -> Result<N, ParseError> {
        let start = self.prev.unwrap_or(self.token);
        self.tz.push_directives_stack();
        self.tz.add_directive("use strict");
        let mut name = None;
        if self.is(TT::Name, None) && self.tv() != "extends" {
            name = Some(self.symbol(if stmt { SymKind::DefClass } else { SymKind::Class })?);
        }
        if stmt && name.is_none() && !export_default {
            return Err(self.unexpected(self.token));
        }
        if self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        let extends = if self.tv() == "extends" {
            self.bump()?;
            Some(self.expression(true, false)?)
        } else {
            None
        };
        if self.is(TT::Name, Some("implements")) {
            self.typescript_extends_implements()?;
        }
        self.expect_punc("{")?;
        let save = self.in_class;
        self.in_class = true;
        while self.is(TT::Punc, Some(";")) {
            self.bump()?;
        }
        let mut props = Vec::new();
        while !self.is(TT::Punc, Some("}")) && !self.is(TT::Eof, None) {
            if let Some(prop) = self.method_or_key(true)? {
                if !std::mem::take(&mut self.ts_ellide) {
                    // terser `class_`: methods, accessors and class properties are annotated.
                    self.annotate(&prop, prop.start.as_deref());
                    props.push(prop);
                }
            } else {
                return Err(self.unexpected(self.token));
            }
            while self.is(TT::Punc, Some(";")) {
                self.bump()?;
            }
        }
        self.in_class = save;
        self.expect_punc("}")?;
        self.tz.pop_directives_stack();
        Ok(self.mk(Data::Class { stmt, name, extends, props }, start, self.prev.unwrap_or(start)))
    }

    fn arrow(&mut self, start: usize, args: Vec<N>, async_: bool) -> Result<N, ParseError> {
        if self.tz.has_newline_before(self.token) {
            return Err(self.croak("Unexpected newline before arrow (=>)"));
        }
        self.expect(TT::Arrow, "=>")?;
        let block = self.is(TT::Punc, Some("{"));
        let (_empty, body) = self.function_body(block, false, async_, false)?;
        // terser sets end to the statement array's `.end`, which is undefined.
        let mut node = self.mk(
            Data::Func { kind: FuncKind::Arrow, name: None, args, body, async_, generator: false },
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
            if self.is(TT::Punc, Some(":")) || self.is(TT::Operator, Some("?")) {
                self.typescript_maybe_annotation()?;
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
        if allow_arrows && self.is(TT::Punc, Some(":")) {
            self.typescript_type_annotation()?;
        }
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
            ParseError { message: msg.into(), line: t.line, col: t.col }
        } else {
            self.croak(msg)
        }
    }

    fn to_fun_args_list(&mut self, exprs: Vec<N>) -> Result<Vec<N>, ParseError> {
        exprs.into_iter().map(|e| self.to_fun_arg(e)).collect()
    }

    fn to_fun_arg(&mut self, ex: N) -> Result<N, ParseError> {
        match &ex.data {
            Data::Symbol { name, .. } => {
                let start = self.token_index_of(&ex).unwrap_or(self.token);
                Ok(self.mk(Data::Symbol { name: name.clone(), kind: SymKind::Funarg, quote: None }, start, start))
            }
            Data::Assign { left, right, op, .. } if op == "=" => {
                let left = self.to_fun_arg(left.clone())?;
                let start = self.token_index_of(&ex).unwrap_or(self.token);
                Ok(self.mk(Data::DefaultAssign { left, right: right.clone() }, start, start))
            }
            Data::Array { .. } | Data::Object { .. } => {
                let pattern = self.to_destructuring(ex)?;
                Ok(retag_param(pattern))
            }
            Data::Spread { expr } => {
                let inner = self.to_fun_arg(expr.clone())?;
                let start = self.token_index_of(&ex).unwrap_or(self.token);
                Ok(self.mk(Data::Spread { expr: inner }, start, start))
            }
            Data::Destructuring { .. } | Data::DefaultAssign { .. } => Ok(retag_param(ex)),
            _ => Err(self.croak("Invalid function parameter")),
        }
    }

    fn to_destructuring(&mut self, node: N) -> Result<N, ParseError> {
        let data = node.data.clone();
        match data {
            Data::Object { props } => {
                let mut names = Vec::new();
                for p in props {
                    names.push(self.to_destructuring(p)?);
                }
                let start = self.token_index_of_lost();
                Ok(self.mk(Data::Destructuring { array: false, names }, start, start))
            }
            Data::Array { elements } => {
                let mut names = Vec::new();
                for (i, el) in elements.into_iter().enumerate() {
                    let last = false;
                    let _ = (i, last);
                    names.push(self.to_destructuring(el)?);
                }
                let start = self.token;
                Ok(self.mk(Data::Destructuring { array: true, names }, start, start))
            }
            Data::Prop { key, value, .. } => {
                let value = self.to_destructuring(value)?;
                let start = self.token;
                Ok(self.mk(
                    Data::Prop { method: None, key, value, static_: false, private: false, generator: false, async_: false },
                    start,
                    start,
                ))
            }
            Data::Assign { left, right, .. } => {
                let left = self.to_destructuring(left)?;
                Ok(Node::make(&node, Data::DefaultAssign { left, right }))
            }
            Data::Spread { expr } => {
                let expr = self.to_destructuring(expr)?;
                let start = self.token;
                Ok(self.mk(Data::Spread { expr }, start, start))
            }
            other => Ok(Node::make(&node, other)),
        }
    }

    fn token_index_of_lost(&self) -> usize {
        self.prev.unwrap_or(self.token)
    }

    fn yield_expr(&mut self) -> Result<N, ParseError> {
        let start = self.prev.unwrap_or(self.token);
        let mut star = false;
        let expr = if self.can_asi() || (self.is(TT::Punc, None) && matches!(self.tv(), ";" | ")" | "]" | "," | ":")) {
            None
        } else if self.is(TT::Operator, Some("*")) {
            star = true;
            self.bump()?;
            Some(self.maybe_assign(false)?)
        } else {
            Some(self.maybe_assign(false)?)
        };
        Ok(self.mk(Data::Yield { expr, star }, start, self.prev.unwrap_or(start)))
    }

    fn template_string(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        let mut segments = Vec::new();
        loop {
            let raw = self.tz.template_raws.remove(&self.token).unwrap_or_default();
            let value = self.sval();
            let end = self.tz.template_end(self.token);
            let units = self.tz.units_of(self.token);
            segments.push(ast::Seg::Cooked { value, raw, units });
            if end {
                self.bump()?;
                break;
            }
            self.bump()?;
            self.handle_regexp()?;
            segments.push(ast::Seg::Expr(self.expression(true, false)?));
            if !self.is(TT::TemplateCont, None) && !self.is(TT::TemplateHead, None) {
                return Err(self.unexpected(self.token));
            }
        }
        Ok(self.mk(Data::Template { segments }, start, self.prev.unwrap_or(start)))
    }

    fn import_expr(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        self.expect(TT::Name, "import")?;
        if self.is(TT::Punc, Some("(")) {
            self.bump()?;
            let args = self.expr_list(")", true, false)?;
            let node = self.mk(Data::DynImport { args, phase: None }, start, self.prev.unwrap_or(start));
            return self.subscripts(node, true);
        }
        self.expect_punc(".")?;
        if self.is(TT::Name, Some("source")) || self.is(TT::Name, Some("defer")) {
            let phase = self.sval();
            self.bump()?;
            if !self.is(TT::Punc, Some("(")) {
                return Err(self.croak(format!("'import.{phase}' can only be used in a dynamic import")));
            }
            self.bump()?;
            let args = self.expr_list(")", true, false)?;
            let node = self.mk(Data::DynImport { args, phase: Some(phase) }, start, self.prev.unwrap_or(start));
            return self.subscripts(node, true);
        }
        self.expect(TT::Name, "meta")?;
        let node = self.mk(Data::ImportMeta, start, self.prev.unwrap_or(start));
        self.subscripts(node, true)
    }

    fn import_statement(&mut self) -> Result<N, ParseError> {
        let start = self.prev.unwrap_or(self.token);
        let mut phase = None;
        if self.is(TT::Name, Some("source")) || self.is(TT::Name, Some("defer")) {
            let pk = self.peek_tok()?;
            if !self.is_at(pk, TT::Name, Some("from")) && !self.is_at(pk, TT::Punc, Some(",")) {
                phase = Some(self.sval());
                self.bump()?;
            }
        }
        if self.is(TT::Name, Some("type")) && self.typescript_import_type_statement()? {
            return Ok(self.mk(Data::Empty, start, self.prev.unwrap_or(start)));
        }
        let imported_name = if self.is(TT::Name, None) { Some(self.symbol(SymKind::Import)?) } else { None };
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
            Data::Import { phase, imported_name, imported_names, module_name, attributes },
            start,
            self.prev.unwrap_or(start),
        ))
    }

    fn maybe_attributes(&mut self) -> Result<Option<N>, ParseError> {
        if (self.is(TT::Keyword, Some("with")) || self.is(TT::Name, Some("assert"))) && !self.tz.has_newline_before(self.token) {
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
                    Some(self.symbol(SymKind::Import)?)
                } else {
                    Some(self.symbol_or_string(SymKind::ExportForeign)?)
                }
            } else {
                None
            };
            let start = self.prev.unwrap_or(self.token);
            let star = self.mk(Data::Symbol { name: "*".into(), kind: if is_import { SymKind::ImportForeign } else { SymKind::Export }, quote: None }, start, start);
            let (foreign, name) = if is_import {
                let name = mapped.unwrap_or_else(|| self.mk(Data::Symbol { name: "*".into(), kind: SymKind::Import, quote: None }, start, start));
                (star, name)
            } else {
                let foreign = mapped.unwrap_or_else(|| self.mk(Data::Symbol { name: "*".into(), kind: SymKind::ExportForeign, quote: None }, start, start));
                (foreign, star)
            };
            return Ok(Some(vec![self.mk(Data::NameMap { foreign, name }, start, start)]));
        }
        Ok(None)
    }

    fn map_name(&mut self, is_import: bool) -> Result<N, ParseError> {
        let start = self.token;
        let quote = self.tz.quote(start);
        let first = self.symbol_or_string(if is_import { SymKind::ImportForeign } else { SymKind::Export })?;
        let _ = quote;
        if self.is(TT::Name, Some("as")) {
            self.bump()?;
            let second = self.symbol_or_string(if is_import { SymKind::Import } else { SymKind::ExportForeign })?;
            let (foreign, name) = if is_import { (first, second) } else { (second, first) };
            Ok(self.mk(Data::NameMap { foreign, name }, start, self.prev.unwrap_or(start)))
        } else {
            let clone = self.clone_symbol(&first, if is_import { SymKind::Import } else { SymKind::ExportForeign });
            let (foreign, name) = if is_import { (first, clone) } else { (clone, first) };
            Ok(self.mk(Data::NameMap { foreign, name }, start, self.prev.unwrap_or(start)))
        }
    }

    fn clone_symbol(&mut self, node: &N, kind: SymKind) -> N {
        let (name, quote) = match &node.data {
            Data::Symbol { name, quote, .. } => (name.clone(), *quote),
            _ => (String::new(), None),
        };
        let start = self.token_index_of(node).unwrap_or(self.token);
        self.mk(Data::Symbol { name, kind, quote }, start, start)
    }

    fn symbol_or_string(&mut self, kind: SymKind) -> Result<N, ParseError> {
        if self.is(TT::Str, None) {
            let start = self.token;
            let name = self.sval();
            let quote = self.tz.quote(start);
            self.bump()?;
            return Ok(self.mk(Data::Symbol { name, kind, quote }, start, start));
        }
        if self.is(TT::Operator, None) && self.tv().chars().all(|c| c.is_ascii_alphabetic()) {
            let start = self.token;
            let name = self.sval();
            self.bump()?;
            return Ok(self.mk(Data::Symbol { name, kind, quote: None }, start, start));
        }
        if self.is(TT::Keyword, None) || self.is(TT::Name, None) {
            if self.is(TT::Keyword, None) {
                let start = self.token;
                let name = self.sval();
                self.bump()?;
                return Ok(self.mk(Data::Symbol { name, kind, quote: None }, start, start));
            }
            return self.symbol(kind);
        }
        Err(self.croak("Name or string expected"))
    }

    fn export_statement(&mut self) -> Result<N, ParseError> {
        let start = self.token;
        if self.is(TT::Name, Some("type")) || self.is(TT::Name, Some("interface")) {
            // Without experimental_typescript nothing is consumed and the
            // following statement reports the syntax error.
            self.typescript_export_type_statement()?;
            return Ok(self.mk(Data::Empty, start, self.prev.unwrap_or(start)));
        }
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
                Data::Export { is_default, names: Some(names), value: None, definition: None, module_name: None, attributes: None },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let pk = self.peek_tok()?;
        if self.is(TT::Punc, Some("{"))
            || (is_default && (self.is(TT::Keyword, Some("class")) || self.is(TT::Keyword, Some("function"))) && self.is_at(pk, TT::Punc, None))
        {
            let value = self.expression(false, false)?;
            self.semicolon(false)?;
            return Ok(self.mk(
                Data::Export { is_default, names: None, value: Some(value), definition: None, module_name: None, attributes: None },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let node = self.statement(is_default, false, false)?;
        if matches!(node.data, Data::Defs { .. }) && is_default {
            if let Some(t) = node.start.clone() {
                return Err(self.unexpected_tok(&t));
            }
            return Err(self.unexpected(start));
        }
        if matches!(node.data, Data::Defs { .. } | Data::Func { kind: FuncKind::Decl, .. } | Data::Class { stmt: true, .. }) {
            return Ok(self.mk(
                Data::Export { is_default, names: None, value: None, definition: Some(node), module_name: None, attributes: None },
                start,
                self.prev.unwrap_or(start),
            ));
        }
        let value = match &node.data {
            Data::Simple { body } => Rc::clone(body),
            _ => node.clone(),
        };
        Ok(self.mk(
            Data::Export { is_default, names: None, value: Some(value), definition: None, module_name: None, attributes: None },
            start,
            self.prev.unwrap_or(start),
        ))
    }
}

fn is_iteration(n: &N) -> bool {
    matches!(
        n.data,
        Data::Do { .. } | Data::While { .. } | Data::For { .. } | Data::ForIn { .. } | Data::ForOf { .. }
    )
}

fn is_assignable(n: &N) -> bool {
    matches!(n.data, Data::Symbol { kind: SymKind::Ref, .. } | Data::Dot { .. } | Data::Sub { .. })
}

fn is_assign_op(op: &str) -> bool {
    matches!(
        op.as_bytes(),
        b"=" | b"+=" | b"-=" | b"??=" | b"&&=" | b"||=" | b"/=" | b"*=" | b"**=" | b"%=" | b">>=" | b"<<=" | b">>>=" | b"|=" | b"^=" | b"&="
    )
}
fn is_unary_prefix(op: &str) -> bool {
    matches!(op.as_bytes(), b"typeof" | b"void" | b"delete" | b"--" | b"++" | b"!" | b"~" | b"-" | b"+")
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
            ("||", 1), ("??", 2), ("&&", 3), ("|", 4), ("^", 5), ("&", 6), ("==", 7), ("===", 7), ("!=", 7), ("!==", 7),
            ("<", 8), (">", 8), ("<=", 8), (">=", 8), ("in", 8), ("instanceof", 8), (">>", 9), ("<<", 9), (">>>", 9),
            ("+", 10), ("-", 10), ("*", 11), ("/", 11), ("%", 11), ("**", 12),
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
        all.extend(["typeof", "void", "delete", "new", "instanceo", "instanceoff", "=", "+=", "?", "++", "--", ">>>=", "&&=", "||=", "??="].map(String::from));
        for op in all {
            if !table.iter().any(|(o, _)| *o == op) {
                assert_eq!(super::prec_opt(&op), None, "{op}");
            }
        }
    }
}

fn split_regexp(raw: &str) -> (String, String) {
    let bytes = raw.as_bytes();
    if bytes.first() != Some(&b'/') {
        return (raw.to_string(), String::new());
    }
    let mut i = raw.len();
    while i > 1 && bytes[i - 1].is_ascii_alphanumeric() {
        i -= 1;
    }
    if bytes.get(i - 1) == Some(&b'/') {
        (raw[1..i - 1].to_string(), raw[i..].to_string())
    } else {
        (raw.trim_start_matches('/').trim_end_matches('/').to_string(), String::new())
    }
}

/// Arrow parameters are parsed as expressions, then turned into a binding
/// pattern. Identifiers inside that pattern are parameters, not references.
fn retag_param(node: N) -> N {
    let data = match node.data.clone() {
        Data::Symbol { name, .. } => Data::Symbol { name, kind: SymKind::Funarg, quote: None },
        Data::Destructuring { array, names } => Data::Destructuring {
            array,
            names: names.into_iter().map(retag_param).collect(),
        },
        Data::Prop { method, key, value, static_, private, generator, async_ } => Data::Prop {
            method,
            key,
            value: retag_param(value),
            static_,
            private,
            generator,
            async_,
        },
        Data::Spread { expr } => Data::Spread { expr: retag_param(expr) },
        Data::DefaultAssign { left, right } => Data::DefaultAssign { left: retag_param(left), right },
        Data::Assign { left, right, .. } => Data::DefaultAssign { left: retag_param(left), right },
        other => other,
    };
    Node::make(&node, data)
}

fn js_key(n: f64) -> String {
    if n.is_infinite() {
        return if n.is_sign_negative() { "-Infinity".into() } else { "Infinity".into() };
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
    let marked = |v: &str, tag: &str| v.contains(&format!("@{tag}")) || v.contains(&format!("#{tag}"));
    // `comments_outside_parens`: a `(` token holds the inner comments too.
    let n = outer.unwrap_or(comments_before.len()).min(comments_before.len());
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

/// terser `lib/parse.js` "TS type stripping": with `experimental_typescript` these
/// skip type syntax token by token; without it each entry point does nothing.
impl<'a> Parser<'a> {
    fn ts_expect(&mut self, ty: TT, val: Option<&str>) -> Result<(), ParseError> {
        if self.is(ty, val) {
            return self.bump();
        }
        let got_ty = self.ty();
        let got = self.sval();
        let want = val.unwrap_or("undefined");
        let ty = ty.name();
        Err(self.croak(format!("Unexpected token {got_ty} «{got}», expected {ty} «{want}»")))
    }

    fn ts_peek_is(&mut self, ty: TT, val: Option<&str>) -> Result<bool, ParseError> {
        let pk = self.peek_tok()?;
        Ok(self.is_at(pk, ty, val))
    }

    fn typescript_croak(&self) -> ParseError {
        self.croak("invalid or unsupported TypeScript syntax")
    }

    /// `typescript_type_parameters`
    pub(crate) fn typescript_type_parameters(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        self.ts_expect(TT::Operator, Some("<"))?;
        loop {
            self.ts_type_parameter()?;
            if self.is(TT::Punc, Some(",")) {
                self.bump()?;
            } else {
                break;
            }
        }
        if !self.ts_gt_operator()? {
            return Err(self.typescript_croak());
        }
        Ok(())
    }

    /// `typescript_as_satisfies`
    pub(crate) fn typescript_as_satisfies(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        while self.is(TT::Name, Some("as")) || self.is(TT::Name, Some("satisfies")) {
            self.bump()?;
            self.ts_type()?;
        }
        Ok(())
    }

    /// `typescript_type_statement`
    pub(crate) fn typescript_type_statement(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        self.ts_expect(TT::Name, Some("type"))?;
        self.ts_expect(TT::Name, None)?;
        if self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        self.ts_expect(TT::Operator, Some("="))?;
        self.ts_type()
    }

    /// `typescript_interface_statement`
    pub(crate) fn typescript_interface_statement(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        self.ts_expect(TT::Name, Some("interface"))?;
        self.ts_expect(TT::Name, None)?;
        if self.is(TT::Operator, Some("<")) {
            self.typescript_type_parameters()?;
        }
        if self.is(TT::Keyword, Some("extends")) || self.is(TT::Keyword, Some("implements")) {
            self.typescript_extends_implements()?;
        }
        self.ts_object_body()
    }

    /// `typescript_import_type_statement`: whether the import was a type import.
    pub(crate) fn typescript_import_type_statement(&mut self) -> Result<bool, ParseError> {
        if !self.ts {
            return Ok(false);
        }
        if self.ts_peek_is(TT::Name, Some("from"))? || self.ts_peek_is(TT::Punc, Some(","))? {
            // not TS: `import type from ...`, `import type, { ...`
            return Ok(false);
        }
        self.ts_expect(TT::Name, Some("type"))?;
        if !self.is(TT::Punc, Some("{")) {
            self.bump()?; // star or name
            if self.is(TT::Name, Some("as")) {
                self.bump()?;
                self.ts_type_name()?; // import type 'string' as NotString
            }
            if self.is(TT::Punc, Some(",")) {
                self.bump()?;
                self.ts_import_export_name_mapping()?;
            }
        } else {
            self.ts_import_export_name_mapping()?;
        }
        self.ts_expect(TT::Name, Some("from"))?;
        self.ts_expect(TT::Str, None)?;
        Ok(true)
    }

    /// `typescript_export_type_statement`
    pub(crate) fn typescript_export_type_statement(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        if self.is(TT::Name, Some("type")) && self.ts_peek_is(TT::Name, None)? {
            return self.typescript_type_statement();
        }
        if self.is(TT::Name, Some("interface")) {
            return self.typescript_interface_statement();
        }
        self.ts_expect(TT::Name, Some("type"))?;
        if self.is(TT::Operator, Some("*")) {
            self.bump()?;
            if self.is(TT::Name, Some("as")) {
                self.bump()?;
                self.bump()?;
            }
        }
        if self.is(TT::Punc, Some("{")) {
            self.ts_import_export_name_mapping()?;
        }
        if self.is(TT::Name, Some("from")) {
            self.ts_expect(TT::Name, Some("from"))?;
            self.ts_expect(TT::Str, None)?;
        }
        Ok(())
    }

    /// `typescript_maybe_annotation`
    pub(crate) fn typescript_maybe_annotation(&mut self) -> Result<bool, ParseError> {
        if !self.ts {
            return Ok(false);
        }
        let optional = self.is(TT::Operator, Some("?")) && self.ts_peek_is(TT::Punc, Some(":"))?;
        if optional {
            self.bump()?;
        }
        if optional || self.is(TT::Punc, Some(":")) {
            self.typescript_type_annotation()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `typescript_import_named_type`
    pub(crate) fn typescript_import_named_type(&mut self) -> Result<bool, ParseError> {
        if !self.ts {
            return Ok(false);
        }
        self.ts_expect(TT::Name, Some("type"))?;
        self.bump()?; // name or string
        if self.is(TT::Name, Some("as")) {
            self.bump()?;
            if self.is(TT::Keyword, Some("default")) {
                self.bump()?;
            } else {
                self.ts_type()?;
            }
        }
        Ok(true)
    }

    /// `typescript_type_annotation`
    pub(crate) fn typescript_type_annotation(&mut self) -> Result<bool, ParseError> {
        if !self.ts {
            return Ok(false);
        }
        self.ts_expect(TT::Punc, Some(":"))?;
        self.ts_type()?;
        Ok(true)
    }

    /// `typescript_skip_this_type`
    pub(crate) fn typescript_skip_this_type(&mut self) -> Result<bool, ParseError> {
        if !self.ts {
            return Ok(false);
        }
        if self.is(TT::Name, Some("this")) {
            self.bump()?;
            self.typescript_type_annotation()?;
            if self.is(TT::Punc, Some(",")) {
                self.bump()?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// `typescript_extends_implements`
    pub(crate) fn typescript_extends_implements(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        self.bump()?; // "extends" / "implements"
        while self.is(TT::Name, None) {
            self.ts_type()?;
            if !self.is(TT::Punc, Some(",")) {
                break;
            }
            self.bump()?;
        }
        Ok(())
    }

    /// `typescript_skip_type_parameters_before_call`
    pub(crate) fn typescript_skip_type_parameters_before_call(&mut self) -> Result<(), ParseError> {
        if !self.ts {
            return Ok(());
        }
        if self.tz.typescript_is_type_parameters_before_call() {
            self.typescript_type_parameters()?;
        }
        Ok(())
    }

    /// `_ts_gt_operator`: TypeScript only knows `>`, so `>>` and `>>>` lose one.
    fn ts_gt_operator(&mut self) -> Result<bool, ParseError> {
        if self.kind() == TT::Operator && self.tv().starts_with('>') {
            if self.tv() == ">" {
                self.bump()?;
            } else {
                self.tz.drop_first_char(self.token);
                self.cur_static = self.tz.static_val(self.token);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn ts_type_parameter(&mut self) -> Result<(), ParseError> {
        self.ts_type()?;
        // `_ts_constraint`
        if self.is(TT::Keyword, Some("extends")) {
            self.ts_expect(TT::Keyword, Some("extends"))?;
            self.ts_type()?;
            if self.is(TT::Operator, Some("=")) {
                self.ts_expect(TT::Operator, Some("="))?;
                self.ts_type()?;
            }
        }
        Ok(())
    }

    /// `_ts_type`
    fn ts_type(&mut self) -> Result<(), ParseError> {
        if self.is(TT::Operator, Some("new")) {
            // new(...args) => Type
            self.bump()?;
            if self.is(TT::Operator, Some("<")) {
                self.typescript_type_parameters()?;
            }
            self.ts_parenthesized_params()?;
            self.ts_expect(TT::Arrow, Some("=>"))?;
            self.ts_type()
        } else if self.is(TT::Punc, Some("(")) {
            // (...args) => Type
            self.ts_parenthesized_params()?;
            self.ts_expect(TT::Arrow, Some("=>"))?;
            self.ts_type()?;
            self.ts_expect(TT::Punc, Some(")"))
        } else {
            loop {
                if self.is(TT::Operator, Some("|")) || self.is(TT::Operator, Some("&")) {
                    self.bump()?;
                }
                self.ts_primary_type()?;
                if !(self.is(TT::Operator, Some("|")) || self.is(TT::Operator, Some("&"))) {
                    return Ok(());
                }
            }
        }
    }

    /// `_ts_primary_type`
    fn ts_primary_type(&mut self) -> Result<(), ParseError> {
        const PREDEFINED: [&str; 8] = ["any", "unknown", "const", "number", "boolean", "string", "symbol", "void"];
        if self.is(TT::Name, Some("readonly")) {
            self.bump()?;
        }
        if self.is(TT::Name, Some("import")) && self.ts_peek_is(TT::Punc, Some("("))? {
            self.bump()?;
            self.expect_punc("(")?;
            self.ts_type()?;
            self.expect_punc(")")?;
            self.ts_subscripts()?;
        } else if self.is(TT::Punc, Some("(")) {
            self.bump()?;
            self.ts_type()?;
            self.expect_punc(")")?;
        } else if self.is(TT::Name, None) && PREDEFINED.contains(&self.tv()) {
            self.bump()?;
        } else if self.is(TT::TemplateHead, None) {
            self.ts_template_string()?;
        } else if self.is(TT::Str, None) || self.is(TT::Num, None) || self.is(TT::BigInt, None) || self.is(TT::Atom, None) {
            self.bump()?;
        } else if self.is(TT::Name, None) {
            self.ts_type_name()?;
            if self.is(TT::Operator, Some("<")) {
                self.typescript_type_parameters()?;
            }
        } else if self.is(TT::Punc, Some("{")) {
            self.ts_object_body()?;
        } else if self.is(TT::Punc, Some("[")) {
            self.bump()?;
            self.ts_tuple_types()?;
            self.ts_expect(TT::Punc, Some("]"))?;
        } else if self.is(TT::Operator, Some("typeof")) {
            self.bump()?;
            self.ts_type_name()?;
        } else {
            return Err(self.typescript_croak());
        }
        // NestedArraySuffixes[][][][]
        while self.is(TT::Punc, Some("[")) && self.ts_peek_is(TT::Punc, Some("]"))? {
            self.bump()?;
            self.bump()?;
        }
        Ok(())
    }

    /// `_ts_type_name`, also `typeof`'s argument.
    fn ts_type_name(&mut self) -> Result<(), ParseError> {
        self.ts_expect(TT::Name, None)?;
        self.ts_subscripts()
    }

    fn ts_subscripts(&mut self) -> Result<(), ParseError> {
        loop {
            if self.is(TT::Punc, Some(".")) {
                self.bump()?;
                self.ts_expect(TT::Name, None)?;
                continue;
            }
            if self.is(TT::Punc, Some("[")) && !self.ts_peek_is(TT::Punc, Some("]"))? {
                self.ts_expect(TT::Punc, Some("["))?;
                self.ts_type()?;
                self.ts_expect(TT::Punc, Some("]"))?;
                continue;
            }
            return Ok(());
        }
    }

    /// `!is_not_method_start()` after a modifier: the modifier is the name.
    fn ts_method_start(&self, tok: usize) -> bool {
        self.is_at(tok, TT::Punc, Some("("))
            || self.is_at(tok, TT::Punc, Some(","))
            || self.is_at(tok, TT::Punc, Some("}"))
            || self.is_at(tok, TT::Punc, Some(";"))
            || self.is_at(tok, TT::Operator, Some("="))
    }

    fn ts_is_method_key(&self, tok: usize) -> bool {
        self.is_at(tok, TT::Name, None) || self.is_at(tok, TT::Num, None) || self.is_at(tok, TT::Str, None) || self.is_at(tok, TT::Operator, Some("new"))
    }

    /// `_ts_object_body`
    fn ts_object_body(&mut self) -> Result<(), ParseError> {
        self.ts_expect(TT::Punc, Some("{"))?;
        // `_ts_commas_or_semicolons("punc", "}", ...)`
        while !self.is(TT::Punc, Some("}")) {
            // Skip `readonly` when it is a keyword.
            if self.is(TT::Name, Some("readonly")) {
                let pk = self.peek_tok()?;
                if self.ts_is_method_key(pk) || self.is_at(pk, TT::TemplateHead, None) || self.is_at(pk, TT::Punc, Some("[")) {
                    self.bump()?;
                }
            }
            // KEY
            if self.ts_is_method_key(self.token) {
                self.bump()?;
            } else if self.is(TT::TemplateHead, None) {
                self.ts_template_string()?;
            } else if self.is(TT::Punc, Some("[")) {
                self.bump()?;
                if self.ts_is_method_key(self.token) {
                    self.bump()?;
                }
                self.typescript_maybe_annotation()?;
                self.expect_punc("]")?;
            } else {
                // naked call signature
            }
            // OPTIONAL
            if self.is(TT::Operator, Some("?")) {
                self.bump()?;
            }
            // TYPE PARAMETERS
            if self.is(TT::Operator, Some("<")) {
                self.typescript_type_parameters()?;
            }
            // VALUE (method or thing)
            if self.is(TT::Punc, Some("(")) {
                self.ts_parenthesized_params()?;
                self.typescript_maybe_annotation()?;
            } else if self.is(TT::Punc, Some(":")) {
                self.bump()?;
                self.ts_type()?;
            } else {
                return Err(self.typescript_croak());
            }
            if !self.is(TT::Punc, Some("}")) {
                if self.is(TT::Punc, Some(",")) || self.is(TT::Punc, Some(";")) {
                    self.bump()?;
                } else if self.tz.nlb(self.token) {
                    // ASI
                } else {
                    return Err(self.typescript_croak());
                }
            }
        }
        self.ts_expect(TT::Punc, Some("}"))
    }

    /// `_ts_commatized(till_type, till, cb)`
    fn ts_commatized(&mut self, till_type: TT, till: &str, cb: fn(&mut Self) -> Result<(), ParseError>) -> Result<(), ParseError> {
        while !self.is(till_type, Some(till)) {
            cb(self)?;
            if !self.is(till_type, Some(till)) {
                self.expect_punc(",")?;
            }
        }
        Ok(())
    }

    fn ts_tuple_types(&mut self) -> Result<(), ParseError> {
        self.ts_commatized(TT::Punc, "]", |p| {
            if p.is(TT::Expand, Some("...")) {
                p.bump()?; // [...T]
            }
            p.ts_type()?;
            if p.is(TT::Punc, Some(":")) || p.is(TT::Operator, Some("?")) {
                p.typescript_maybe_annotation()?; // [name?: T]
            }
            if p.is(TT::Operator, Some("?")) {
                p.bump()?; // ["value"?]
            }
            Ok(())
        })
    }

    fn ts_parenthesized_params(&mut self) -> Result<(), ParseError> {
        self.expect_punc("(")?;
        self.ts_commatized(TT::Punc, ")", |p| {
            if p.is(TT::Expand, Some("...")) {
                p.bump()?;
            }
            p.ts_expect(TT::Name, None)?;
            if p.is(TT::Operator, Some("?")) {
                p.bump()?;
            }
            p.expect_punc(":")?;
            p.ts_type()
        })?;
        self.expect_punc(")")
    }

    fn ts_import_export_name_mapping(&mut self) -> Result<(), ParseError> {
        self.expect_punc("{")?;
        self.ts_commatized(TT::Punc, "}", |p| {
            p.bump()?;
            if p.is(TT::Name, Some("as")) {
                p.bump()?;
                if p.is(TT::Str, None) || p.is(TT::Keyword, None) {
                    p.bump()?;
                } else {
                    p.ts_type_name()?;
                }
            }
            Ok(())
        })?;
        self.expect_punc("}")
    }

    /// `_ts_template_string`
    fn ts_template_string(&mut self) -> Result<(), ParseError> {
        while !self.tz.template_end(self.token) {
            self.bump()?; // eat "string" part
            self.ts_type()?; // eat "code" part
            if !self.is(TT::TemplateCont, None) {
                return Err(self.typescript_croak());
            }
        }
        self.bump() // eat last part
    }
}
