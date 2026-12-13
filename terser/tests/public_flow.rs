use serde_json::json;
use terser::{
    minify, minify_mut_with_callbacks_and_source_map_resolver, minify_sync, MinifyCallbacks,
    Options,
};

#[test]
fn arrays_keep_independent_comments_and_numeric_source_keys() {
    let sources = vec![
        "/*! one */ first();".to_owned(),
        "/*! two */ second();".to_owned(),
    ];
    let options = Options::new(
        json!({"compress":false,"mangle":false,"sourceMap":{"includeSources":true,"asObject":true}}),
    );
    let out = minify_sync(sources.clone(), &options).unwrap();
    let code = out.code.unwrap();
    assert!(
        code.contains("/*! one */") && code.contains("/*! two */"),
        "{code}"
    );
    let map = out.map.unwrap();
    assert_eq!(map["sources"], json!(["0", "1"]));
    assert_eq!(map["sourcesContent"], json!(sources));
}

#[test]
fn ast_round_trip_retains_comments_and_private_names() {
    let src = "class A { #longName=1; /*! keep */ getValue(){return this.#longName} }";
    let out = minify(
        src,
        &Options::new(json!({"format":{"ast":true},"compress":false})),
    )
    .unwrap();
    let tree = out.ast.unwrap();
    assert_eq!(out.code.unwrap(), codegen::print(&tree));
    let out = minify(
        tree,
        &Options::new(json!({"compress":false,"mangle":false,"sourceMap":true})),
    )
    .unwrap();
    assert!(out.code.unwrap().contains("/*! keep */"));
    let only_ast = minify(
        parser::parse("foo();").unwrap(),
        &Options::new(json!({
            "format":{"ast":true,"code":false},"sourceMap":{"includeSources":true}
        })),
    )
    .unwrap();
    assert!(only_ast.ast.is_some() && only_ast.map.is_none() && only_ast.decoded_map.is_none());
}

#[test]
fn expression_inputs_use_the_last_file_and_respect_each_phase() {
    let opts = Options::new(
        json!({"parse":{"expression":true},"compress":false,"mangle":false,"sourceMap":true}),
    );
    let out = minify(
        vec![
            ("a.js".to_owned(), "a".to_owned()),
            ("b.js".to_owned(), "b + 1".to_owned()),
        ],
        &opts,
    )
    .unwrap();
    assert_eq!(out.code.as_deref(), Some("b+1"));
    assert_eq!(out.decoded_map.unwrap()["sources"], json!(["b.js"]));
    let err = minify(
        "x",
        &Options::new(json!({"parse":{"expression":true},"compress":false})),
    )
    .unwrap_err();
    assert_eq!(err.message(), "toplevel.figure_out_scope is not a function");
}

#[test]
fn composed_maps_accept_encoded_decoded_and_inline_content() {
    let first = minify(
        "run(value);",
        &Options::new(json!({"sourceMap":{"url":"inline","includeSources":true}})),
    )
    .unwrap();
    let mut previous = None;
    for content in [
        first.map.unwrap(),
        first.decoded_map.unwrap(),
        json!("inline"),
    ] {
        let out = minify(
            first.code.as_ref().unwrap(),
            &Options::new(json!({"sourceMap":{"content":content,"asObject":true}})),
        )
        .unwrap();
        let map = out.map.unwrap();
        assert_eq!(map["sourcesContent"], json!(["run(value);"]));
        if let Some(last) = previous {
            assert_eq!(map, last);
        }
        previous = Some(map);
    }
    let out = minify(
        "show('sourceMappingURL=data:application/json;base64,bad');",
        &Options::new(json!({"sourceMap":{"content":"inline"}})),
    )
    .unwrap();
    assert_eq!(out.decoded_map.unwrap()["sources"], json!(["0"]));
}

#[test]
fn resolver_callbacks_and_cache_writeback_share_a_transaction() {
    let mut options = Options::new(json!({"compress":false,"toplevel":true,"nameCache":{},
        "format":{"comments":{"__terser_type":"Function"}},
        "sourceMap":{"asObject":true,"content":{"version":3,"sections":[{"offset":{"line":0,"column":0},"url":"a.map"}]}}
    }));
    let callbacks = MinifyCallbacks {
        comments: Some(std::sync::Arc::new(|c| c.value.contains("keep"))),
        ..Default::default()
    };
    let src = vec!["/* keep */var longVariable=run();".to_owned()];
    let before = options.as_value().clone();
    assert!(minify_mut_with_callbacks_and_source_map_resolver(
        src.clone(),
        &mut options,
        &callbacks,
        Some(&|_| Err("missing".into()))
    )
    .is_err());
    assert_eq!(&before, options.as_value());
    let out=minify_mut_with_callbacks_and_source_map_resolver(src,&mut options,&callbacks,Some(&|url|{
        assert_eq!(url,"a.map");
        Ok(json!({"version":3,"sourceRoot":"https://example.org/build","sources":["../src/test.ts"],"names":["source"],"mappings":"AAAAA"}))
    })).unwrap();
    assert!(out.code.unwrap().contains("keep"));
    let map = out.decoded_map.unwrap();
    assert_eq!(map["sources"], json!(["https://example.org/src/test.ts"]));
    assert_eq!(map["mappings"][0].as_array().unwrap().len(), 1);
    assert!(options.as_value()["nameCache"]["vars"]["props"]["$longVariable"].is_string());
}

#[test]
fn callbacks_receive_comment_locations_and_identifier_weights() {
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Generator(Mutex<Vec<(String, i32)>>);
    impl terser::WeightedIdentifierMangler for Generator {
        fn reset(&self) {
            self.0.lock().unwrap().clear();
        }
        fn consider(&self, text: &str, delta: i32) {
            self.0.lock().unwrap().push((text.to_owned(), delta));
        }
        fn sort(&self) {
            assert_eq!(self.0.lock().unwrap().last().unwrap().1, 1);
        }
        fn get(&self, index: i32) -> String {
            format!("v{index}")
        }
    }
    let generator = Arc::new(Generator::default());
    let callbacks = MinifyCallbacks {
        weighted_identifier: Some(generator.clone()),
        comments_with_node: Some(Arc::new(|node, c| {
            assert!(node.start.is_some());
            assert_eq!((c.line, c.col, c.pos), (2, 2, 3));
            c.value == "keep"
        })),
        ..Default::default()
    };
    let options = Options::new(
        json!({"compress":false,"mangle":{"nth_identifier":{"get":{"__terser_type":"Function"}}},"format":{"comments":{"__terser_type":"Function"}},"sourceMap":true}),
    );
    let out = terser::minify_with_callbacks(
        "\n  /*keep*/function f(argument){return argument}",
        &options,
        &callbacks,
    )
    .unwrap();
    let code = out.code.unwrap();
    assert!(
        code.contains("/*keep*/") && code.contains("f(v0)"),
        "{code}"
    );
    assert_eq!(
        generator
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(text, weight)| text == "argument" && *weight == -1)
            .count(),
        2
    );
}
