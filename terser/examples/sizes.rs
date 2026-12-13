//! `sizes FILE`: the sizes of the AST types, and a per-kind node count of the parsed file
//! with the heap each kind holds outside the node (strings, child vectors).
fn main() {
    use std::mem::size_of;
    println!(
        "Node={} Data={} Tok={} Comment={} Key={} Seg={} Option<Rc<Tok>>={} String={} Vec<N>={}",
        size_of::<ast::Node>(),
        size_of::<ast::Data>(),
        size_of::<ast::Tok>(),
        size_of::<ast::Comment>(),
        size_of::<ast::Key>(),
        size_of::<ast::Seg>(),
        size_of::<Option<std::rc::Rc<ast::Tok>>>(),
        size_of::<String>(),
        size_of::<Vec<ast::N>>()
    );
    let Some(file) = std::env::args().nth(1) else {
        return;
    };
    let src = std::fs::read_to_string(file).unwrap();
    let opts: serde_json::Value =
        serde_json::from_str(r#"{"compress":true,"mangle":true,"module":true}"#).unwrap();
    let Ok(ast) = parser::parse_with(&src, &parser::ParseOptions::from_minify(&opts)) else {
        return;
    };
    let mut counts: std::collections::BTreeMap<&'static str, (usize, usize)> = Default::default();
    let mut total = 0usize;
    let mut heap = 0usize;
    ast::walk(&ast, &mut |n| {
        total += 1;
        let extra = match &n.data {
            ast::Data::Symbol { name, .. } => name.capacity(),
            ast::Data::String { value, .. } => value.capacity(),
            ast::Data::Number { raw, .. } => raw.capacity(),
            ast::Data::Dot { prop, .. } => prop.capacity(),
            ast::Data::Binary { op, .. }
            | ast::Data::Assign { op, .. }
            | ast::Data::Unary { op, .. } => op.capacity(),
            ast::Data::Call { args, .. } => args.capacity() * 8,
            ast::Data::Func { args, body, .. } => (args.capacity() + body.capacity()) * 8,
            ast::Data::Block { body } | ast::Data::Toplevel { body } => body.capacity() * 8,
            ast::Data::Object { props } => props.capacity() * 8,
            ast::Data::Array { elements } => elements.capacity() * 8,
            ast::Data::Seq { exprs } => exprs.capacity() * 8,
            ast::Data::Defs { defs, .. } => defs.capacity() * 8,
            _ => 0,
        };
        heap += extra;
        let e = counts.entry(ast::terser_type(n)).or_default();
        e.0 += 1;
        e.1 += extra;
        false
    });
    println!(
        "nodes={} extra_heap={} ({} B/node)",
        total,
        heap,
        heap / total.max(1)
    );
    let mut v: Vec<_> = counts.into_iter().collect();
    v.sort_by_key(|(_, c)| std::cmp::Reverse(c.0));
    for (k, (c, h)) in v.iter().take(16) {
        println!("{:>8} {:<18} extra {:>5} B avg", c, k, h / (*c).max(1));
    }
}
