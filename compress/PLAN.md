# Compressor plan

The working plan for the compressor port. Update it at every commit that changes the plan or finishes a step. `PORT.md` is the history; this file is what happens next.

Goal: byte-exact terser 5.46.2 output, the lwc-rollup options first. (The target was 5.51.4 until the retarget; `GAPS.md` lists the commits between the tags.) The acorn/ESTree path is out of scope.

## Status (2026-11-28, measured against terser 5.51.4 before the retarget to 5.46.2; run the board for the current state)

- Every compress board set is 100%: default, fixture (each terser test with its own options), mangle and roundtrip, each compress 2671/2671, lwc 339/339, bundles 3/3.
- lwc-rollup: all 779 inputs match terser byte for byte (`tools/rollup-check.py 100000000`, mangling on), under the options `@lwc/sfdc-lwc-compiler` passes (no `module`). Until the check was moved to those options it ran with `module: true`, and the figures in the notes below are from that time.
- Next: performance (the port is still several times slower than terser on large inputs) and the rest of terser outside test/compress: source maps, the minify API, the CLI, terser's mocha tests (`GAPS.md`, in progress).

## Why a restructure

Recent fixes fell into three classes, none of them missing optimizations:

1. Node identity lost on rebuild. terser edits one tree in place; the port's immutable tree keys flags, scopes and definitions by pointer, so every rebuild must carry them over (`transfer_flags`, `SymTable.alias` / `alias_scope`, `retarget_fixed`, `late_squeezed`, `pre_tighten`). Each missed path is a bug.
2. The compressor's symbol table is incomplete, so code decides by name (`cx.shadowed`, the `INJECTED` / `LAMBDAS` / `DEFUNS` / `BLOCK_CANDS` sets in collapse). Destructured bindings are still undeclared there; defining them outright broke 57 cases.
3. Each pass has its own tree walker with its own gaps and order (`tighten.rs` `each_child`, `drop_unused` `descend`, `syms` / `reduce_vars` walks). terser has one walk order (`AST_Node._walk`, a call's args before its callee) and one transform order (`transform.js`).

## Steps

- [x] Commit the tools (`tools/`) and this plan.
- [x] Trace diff (`tools/trace-diff.sh`): log the same decisions from an instrumented terser and from the port (collapse candidates and outcomes, inline decisions, drop_unused calls, optimize results), diff the logs, report the first divergent decision.
- [x] Canonical traversals: `ast::walk_children` (`_walk`), `ast::transform_children` / `map_children` (`def_transform`), `ast::children_backwards` (`_children_backwards`, the `walk()` helper); `parser/tests/walk_order.rs` checks them against terser through `tools/walk-order.mjs`. tighten, drop_unused, the binder, reduce_vars, hoist and `is_reachable` use them. Left: reduce_vars `collect_local_refs` / `collect_calls` (an approximation of `handle_defined_after_hoist`) and `contains_break` (not `has_break_or_continue`); reduce_vars lacks terser's frames for optional chains, classes, labels and loop `break`/`continue`; the concise-method value is `FuncKind::Expr` where terser has `AST_Accessor`; the `scope` crate's own walker.
- [ ] Stable node ids (design and progress: `NODE_IDS.md`): an id in every node; rebuilding with new children keeps it (terser's in-place edit), `make_node` and `clone(true)` make new ones (`clone(true)` copies definitions). Side tables keyed by id; retire the identity work-arounds one by one.
  - [x] Steps 1-4: ids and constructors, every construction site classified keep / new / copy / clone with terser citations, `check_ids` and the `rebuild` assert in debug builds, the shadow audit of the flags (`TERSER_ID_AUDIT=1`), and `SymTable` keyed by id with the scope and definition aliases retired. The board did not move at any step.
  - [x] Steps 5-6: SQUEEZED / OPTIMIZED keyed by id with no carry-over (`transfer_flags`, `mark_tree_squeezed`, `fresh`, `late_squeezed`, the sealed sets and the keep-alives are gone), `opt === node` by id, `fixed` compared by id and followed through `hoist` / `drop_unused` rebuilds. The port optimizers that relied on being re-run now do what terser does (`NODE_IDS.md` §6). The steps themselves: compress +12, lwc +1, 0 newly failing at each.
  - [ ] Step 7 (cleanup): done for the audit, `injected`, `foreign_lambda` and the parent checks. Left: the `set_parent` / `Cx.stack` swap (needed while a replaced child is only in the once-rebuilt parent), `scope_cache` and the local pointer maps (content caches, by design).
- [ ] Complete the compressor's binder (patterns, defaults, hoisted and injected names), then make collapse definition-based (`is_lhs_local`, `may_modify`, `shadows` by definition) and drop the name sets.
  - [x] Patterns, defaults, destructured catch parameters, imports, and loop / `switch` block scopes are declared (`syms.rs` `define_pattern`, `hoist` `Import`, the loop arm). Symbol-read purity, the `undefined` / `typeof` folds and the `unsafe` global folds ask the definition first (`Cx::declared_ref`); the name stack only answers for a node the table does not know. flatten's `scope_encloses_variables_in_this_scope` skips names declared inside the callee.
  - [ ] Injected names: a `var` `flatten_fn` adds is aliased to the parameter's definition, but the scope's name sets (`Cx.injected`, `INJECTED` in `tighten.rs`) are still by name.
  - [x] By definition: flatten's `conflicting_def` / `block_scope.variables`, collapse's inner-value `shadows` and `is_declared` read the table (`visible_names`, `DECLARED_REFS`), falling back to the name sets for nodes the table does not know.
  - [ ] Collapse: still name based elsewhere (`block_scoped_names`, `BLOCK_LETS`, `BLOCK_CANDS`, `scope_bindings` for `locals` / `lhs_local`, `shadows` for outer lvalues). `get_lhs`'s `is_ref_of(lhs, AST_SymbolLet)` should read the lhs's definition.
- [ ] Back to case-by-case parity, starting from the trace diff's first divergence on each failing lwc-rollup bundle.

## Rules

- Every commit: no newly failing board cases (`tools/board.sh`), lwc-rollup checked with `tools/rollup-check.py`.
- Push the branch and fast-forward `main` after verified progress.
- A refactor step may leave the board unchanged; it must not lower it.
