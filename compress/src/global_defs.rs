//! terser `lib/compress/global-defs.js`: `AST_Toplevel.resolve_defines` and `_find_defs`,
//! the `global_defs` option.
//!
//! The `Compressor` constructor (`index.js` 285) parses every `@`-prefixed value as an
//! expression and stores it under the name without the `@`. `resolve_defines` then
//! replaces each global reference (or `import.meta`) whose dotted path is a key, unless
//! the path is assigned to.
//!
//! serde_json keeps object keys sorted, so an object value's properties come out in key
//! order, not insertion order (every test case lists them sorted).

use ast::fx::FxHashMap as HashMap;
use ast::{Data, Key, Node, SymKind, N};
use serde_json::{Map, Value};
use std::rc::Rc;

use crate::syms::SymTable;

enum Define {
    Json(Value),
    Node(N),
}

/// terser `Compressor` constructor: `global_defs[key.slice(1)] = parse(global_defs[key],
/// { expression: true })` for every `@` key. A value that does not parse is left out
/// (terser throws).
fn defines_of(obj: &Map<String, Value>) -> HashMap<String, Define> {
    let mut defines: HashMap<String, Define> = obj
        .iter()
        .map(|(k, v)| (k.clone(), Define::Json(v.clone())))
        .collect();
    for (key, value) in obj {
        let Some(name) = key.strip_prefix('@') else {
            continue;
        };
        let src = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        match parser::parse_expression(&src) {
            Ok(node) => {
                defines.insert(name.to_string(), Define::Node(node));
            }
            Err(_) => {
                defines.remove(name);
            }
        }
    }
    defines
}

/// terser `AST_Toplevel.resolve_defines`. `None` when `global_defs` is off.
pub(crate) fn resolve_defines(root: &N, global_defs: Option<&Value>, strict: bool) -> N {
    let Some(Value::Object(obj)) = global_defs else {
        return Rc::clone(root);
    };
    let defines = defines_of(obj);
    // `this.figure_out_scope({ ie8 })`: only `def.global` is read.
    let table = crate::syms::bind_strict(root, strict);
    let mut parents: Vec<N> = Vec::new();
    transform(root, &defines, &table, &mut parents)
}

fn transform(
    n: &N,
    defines: &HashMap<String, Define>,
    table: &SymTable,
    parents: &mut Vec<N>,
) -> N {
    if let Some(def) = find_defs(n, "", defines, table) {
        // Climb the property accesses this node is the object of; an assigned path stays.
        let mut child = Rc::clone(n);
        let mut parent = None;
        for p in parents.iter().rev() {
            parent = Some(p);
            let expr = match &p.data {
                Data::Dot { expr, .. } | Data::Sub { expr, .. } => expr,
                _ => break,
            };
            if !Rc::ptr_eq(expr, &child) {
                break;
            }
            child = Rc::clone(p);
            parent = None;
        }
        if !parent.is_some_and(|p| is_lhs(&child, p)) {
            return def;
        }
    }
    let mut changed = false;
    parents.push(Rc::clone(n));
    let out = ast::map_children(n, &mut |c| {
        let r = transform(c, defines, table, parents);
        changed |= !Rc::ptr_eq(&r, c);
        r
    });
    parents.pop();
    if changed {
        out
    } else {
        Rc::clone(n)
    }
}

/// terser `inference.js` `is_lhs`.
fn is_lhs(node: &N, parent: &N) -> bool {
    match &parent.data {
        Data::Unary { op, .. } => matches!(op.as_str(), "delete" | "++" | "--"),
        Data::Assign { left, .. } | Data::DefaultAssign { left, .. } => Rc::ptr_eq(left, node),
        Data::ForIn { init, .. } | Data::ForOf { init, .. } => Rc::ptr_eq(init, node),
        _ => false,
    }
}

/// terser `_find_defs`.
fn find_defs(
    n: &N,
    suffix: &str,
    defines: &HashMap<String, Define>,
    table: &SymTable,
) -> Option<N> {
    match &n.data {
        Data::Chain { expr } => find_defs(expr, suffix, defines, table),
        Data::Dot { expr, prop, .. } => {
            find_defs(expr, &format!(".{prop}{suffix}"), defines, table)
        }
        Data::Symbol {
            name,
            kind: SymKind::Ref,
            ..
        } => {
            // `if (!this.global()) return;`
            let global = table.def_of(n).is_none_or(|id| table.defs[id].global);
            if !global {
                return None;
            }
            defines
                .get(&format!("{name}{suffix}"))
                .map(|d| to_node(d, n))
        }
        Data::ImportMeta => defines
            .get(&format!("import.meta{suffix}"))
            .map(|d| to_node(d, n)),
        _ => None,
    }
}

/// terser `to_node`: a parsed value is copied (`clone(true)`, then `make_node(value.CTOR,
/// orig, value)` keeps the copy's span); a JSON value becomes literals with `orig`'s span.
fn to_node(def: &Define, orig: &N) -> N {
    match def {
        Define::Node(node) => ast::deep_clone(node),
        Define::Json(value) => json_node(value, orig),
    }
}

fn json_node(value: &Value, orig: &N) -> N {
    match value {
        Value::Array(items) => Node::make(
            orig,
            Data::Array {
                elements: items.iter().map(|v| json_node(v, orig)).collect(),
            },
        ),
        Value::Object(obj) => Node::make(
            orig,
            Data::Object {
                props: obj
                    .iter()
                    .map(|(key, v)| {
                        Node::make(
                            orig,
                            Data::Prop {
                                method: None,
                                key: Key::Static {
                                    name: key.clone(),
                                    quote: None,
                                },
                                value: json_node(v, orig),
                                static_: false,
                                private: false,
                                generator: false,
                                async_: false,
                            },
                        )
                    })
                    .collect(),
            },
        ),
        // `make_node_from_constant`.
        Value::String(s) => {
            let quote = if s.contains('"') && !s.contains('\'') {
                '\''
            } else {
                '"'
            };
            Node::make(
                orig,
                Data::String {
                    value: s.clone(),
                    quote,
                    units: None,
                },
            )
        }
        Value::Number(num) => {
            let v = num.as_f64().unwrap_or(0.0);
            if 1.0 / v < 0.0 {
                let inner = Node::make(
                    orig,
                    Data::Number {
                        value: -v,
                        raw: String::new(),
                    },
                );
                Node::make(
                    orig,
                    Data::Unary {
                        op: "-".into(),
                        expr: inner,
                        prefix: true,
                    },
                )
            } else {
                Node::make(
                    orig,
                    Data::Number {
                        value: v,
                        raw: String::new(),
                    },
                )
            }
        }
        Value::Bool(true) => Node::make(orig, Data::True),
        Value::Bool(false) => Node::make(orig, Data::False),
        Value::Null => Node::make(orig, Data::Null),
    }
}
