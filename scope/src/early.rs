//! The errors terser's `figure_out_scope` throws on a tree it was given (pass 1, `scope.js`):
//! a name that is declared twice in a way a scope may not hold, an `import` or `export` below
//! the top level, and a label that is not in scope. `parse` lets these programs through.
//!
//! The walk follows terser's: scopes are made where terser makes them, a symbol is defined in the
//! scope terser defines it in, and the first error in tree order is the one thrown. The mangler's
//! analysis does not stop here, because it only needs the definitions; this runs where terser's
//! pass would throw, and only when a program can have such an error (see `ast::early_check`).

use crate::ScopeError;
use ast::{Data, SymKind, N};
use std::collections::HashMap;

/// What `def.orig` holds, as far as the redeclaration test looks at it.
#[derive(Clone, Copy, Default)]
struct Orig {
    /// Some symbol that is not an `AST_SymbolLambda` (a function declaration or a function
    /// expression's name).
    non_lambda: bool,
    /// Some `AST_SymbolLet`, `AST_SymbolConst` or `AST_SymbolUsing`.
    lexical: bool,
}

struct Sc {
    parent: Option<usize>,
    block: bool,
    vars: HashMap<String, Orig>,
}

struct Checker {
    scopes: Vec<Sc>,
    /// `scope`
    cur: usize,
    /// `defun`
    defun: usize,
    /// `tw.directives["use strict"]`
    strict: bool,
    /// `labels`: those of the closest `AST_Scope`
    labels: Vec<String>,
    /// The scope to be made is a non-arrow lambda's.
    arguments: bool,
    err: Option<ScopeError>,
}

/// `figure_out_scope`'s errors for the tree `root` (an `AST_Toplevel`); `module` is its option.
pub fn check_early_errors(root: &N, module: bool) -> Result<(), ScopeError> {
    let mut c = Checker {
        scopes: Vec::new(),
        cur: 0,
        defun: 0,
        strict: module,
        labels: Vec::new(),
        arguments: false,
        err: None,
    };
    c.visit(root);
    match c.err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

impl Checker {
    fn new_scope(&mut self, block: bool) -> usize {
        let parent = if self.scopes.is_empty() {
            None
        } else {
            Some(self.cur)
        };
        self.scopes.push(Sc {
            parent,
            block,
            vars: HashMap::new(),
        });
        self.scopes.len() - 1
    }

    /// `get_defun_scope()`: out of the block scopes.
    fn defun_scope_of(&self, mut s: usize) -> usize {
        while self.scopes[s].block {
            match self.scopes[s].parent {
                Some(p) => s = p,
                None => break,
            }
        }
        s
    }

    fn children(&mut self, n: &N) {
        ast::walk_children(n, &mut |c| self.visit(c));
    }

    fn syntax(&mut self, message: String, n: &N) {
        let (line, col, pos, filename) = n
            .start
            .as_ref()
            .map(|t| (t.line, t.col, t.pos, Some(t.file.clone())))
            .unwrap_or((1, 0, 0, None));
        self.err = Some(ScopeError {
            name: "SyntaxError",
            message,
            line,
            col,
            pos,
            filename,
        });
    }

    /// `AST_Scope`: the toplevel, a lambda, a class or a static block.
    fn in_scope(&mut self, n: &N, strict: Option<bool>) {
        let (save_cur, save_defun) = (self.cur, self.defun);
        let save_strict = self.strict;
        let save_labels = std::mem::take(&mut self.labels);
        let id = self.new_scope(false);
        self.cur = id;
        self.defun = id;
        if std::mem::take(&mut self.arguments) {
            self.define(id, "arguments", false, false);
        }
        if let Some(s) = strict {
            self.strict = self.strict || s;
        }
        self.children(n);
        self.cur = save_cur;
        self.defun = save_defun;
        self.strict = save_strict;
        self.labels = save_labels;
    }

    /// A block scope: `AST_Block` but a switch branch, and the loops.
    fn in_block(&mut self, n: &N) {
        let save = self.cur;
        self.cur = self.new_scope(true);
        self.children(n);
        self.cur = save;
    }

    fn visit(&mut self, n: &N) {
        if self.err.is_some() {
            return;
        }
        match &n.data {
            Data::Toplevel { .. } | Data::StaticBlock { .. } => self.in_scope(n, None),
            // `AST_Lambda` and `AST_Class` push the walker's directives; a class is strict.
            Data::Func { kind, .. } => {
                // `AST_Lambda` defines `arguments` as a parameter, `AST_Arrow` does not.
                self.arguments = *kind != ast::FuncKind::Arrow;
                self.in_scope(n, None)
            }
            Data::Class { .. } => self.in_scope(n, Some(true)),
            Data::Block { .. }
            | Data::Do { .. }
            | Data::While { .. }
            | Data::For { .. }
            | Data::ForIn { .. }
            | Data::ForOf { .. } => self.in_block(n),
            // The catch parameter and the statements of the clause share the scope: terser's
            // `AST_Catch` and `AST_Finally` hold their statements themselves.
            Data::Catch { arg, body } => {
                let save = self.cur;
                self.cur = self.new_scope(true);
                if let Some(a) = arg {
                    self.visit(a);
                }
                self.statements_of(body);
                self.cur = save;
            }
            Data::Finally { body } => {
                let save = self.cur;
                self.cur = self.new_scope(true);
                self.statements_of(body);
                self.cur = save;
            }
            Data::Switch { expr, body } => {
                // The expression belongs to the scope outside, the branches to the switch's.
                self.visit(expr);
                let save = self.cur;
                self.cur = self.new_scope(true);
                for b in body {
                    self.visit(b);
                }
                self.cur = save;
            }
            Data::Labeled { label, body } => {
                if let Data::Symbol { name, .. } = &label.data {
                    if self.labels.iter().any(|l| l == name) {
                        self.err = Some(ScopeError {
                            name: "Error",
                            message: format!("Label {name} defined twice"),
                            line: 0,
                            col: 0,
                            pos: 0,
                            filename: n.start.as_ref().map(|t| t.file.clone()),
                        });
                        return;
                    }
                    self.labels.push(name.clone());
                    self.visit(body);
                    self.labels.pop();
                } else {
                    self.visit(body);
                }
            }
            Data::Directive { value, .. } => {
                if value == "use strict" {
                    self.strict = true;
                }
            }
            Data::Symbol { name, kind, .. } => self.symbol(n, name, *kind),
            Data::Import { .. } | Data::Export { .. } => {
                if self.cur != 0 {
                    let which = if matches!(n.data, Data::Import { .. }) {
                        "Import"
                    } else {
                        "Export"
                    };
                    self.syntax(
                        format!("\"{which}\" statement may only appear at the top level"),
                        n,
                    );
                    return;
                }
                self.children(n);
            }
            _ => self.children(n),
        }
    }

    /// The statements of a clause whose block node stands for the clause's own list.
    fn statements_of(&mut self, body: &N) {
        match &body.data {
            Data::Block { body } => {
                for s in body {
                    self.visit(s);
                }
            }
            _ => self.visit(body),
        }
    }

    /// `def_variable(symbol)` in the scope `scope`: the definition's `orig` after the symbol joined it.
    fn define(&mut self, scope: usize, name: &str, lambda: bool, lexical: bool) -> Orig {
        let def = self.scopes[scope].vars.entry(name.to_string()).or_default();
        def.non_lambda |= !lambda;
        def.lexical |= lexical;
        *def
    }

    fn symbol(&mut self, n: &N, name: &str, kind: SymKind) {
        match kind {
            SymKind::Lambda => {
                self.define(self.defun, name, true, false);
            }
            SymKind::Defun => {
                // Where the declaration goes is the scope outside the function, or the closest
                // function scope above it unless the code is strict. `AST_SymbolDefun` is not
                // an `AST_SymbolLambda`.
                let closest = self.scopes[self.defun].parent.unwrap_or(0);
                let target = if self.strict {
                    closest
                } else {
                    self.defun_scope_of(closest)
                };
                self.define(target, name, false, false);
            }
            SymKind::Class => {
                self.define(self.defun, name, false, false);
            }
            SymKind::Import => {
                self.define(self.cur, name, false, false);
            }
            SymKind::DefClass => {
                let parent = self.scopes[self.defun].parent.unwrap_or(0);
                self.define(parent, name, false, false);
            }
            SymKind::Var | SymKind::Funarg => {
                // `every(sym => sym === node || !(sym is let, const or using))`
                let before = self.scopes[self.defun]
                    .vars
                    .get(name)
                    .copied()
                    .unwrap_or_default();
                self.define(self.defun, name, false, false);
                if before.lexical {
                    self.syntax(format!("\"{name}\" is redeclared"), n);
                }
            }
            SymKind::Let | SymKind::Const | SymKind::Using | SymKind::Catch => {
                // `every(sym => sym === node || sym is a lambda name)`
                let before = self.scopes[self.cur]
                    .vars
                    .get(name)
                    .copied()
                    .unwrap_or_default();
                let lexical = kind != SymKind::Catch;
                self.define(self.cur, name, false, lexical);
                if before.non_lambda {
                    self.syntax(format!("\"{name}\" is redeclared"), n);
                }
            }
            SymKind::LabelRef => {
                if !self.labels.iter().any(|l| l == name) {
                    let (line, col) = n.start.as_ref().map(|t| (t.line, t.col)).unwrap_or((0, 0));
                    self.err = Some(ScopeError {
                        name: "Error",
                        message: format!("Undefined label {name} [{line},{col}]"),
                        line: 0,
                        col: 0,
                        pos: 0,
                        filename: n.start.as_ref().map(|t| t.file.clone()),
                    });
                }
            }
            _ => {}
        }
    }
}
