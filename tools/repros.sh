#!/bin/bash
# repros.sh [PATTERN] : the lwc-rollup triage repros (compress/TRIAGE.md), terser (T) vs the port (R),
# lwc-rollup options with mangling off (rm_ entries: on). Uses target/fast/examples/try. PATTERN filters by id (grep -E).
cd "$(dirname "$0")/.."
O='{"compress":true,"mangle":false,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}'
PAT="${1:-.}"
echo "oracle: terser $(node -p "require('./oracle/node_modules/terser/package.json').version")"
same=0; diff=0
# `try` prints an error as `ERROR MinifyError { name: "..", message: "..", line: Some(1), col: Some(4) }`; tools/terser.mjs
# prints `ERROR <name>: <message> @<line>:<col>` (without ` @..` when there is no position). Compare in the second form.
# TERSER_ERROR_FULL=1 makes `try` and tools/terser.mjs print an error's pos and filename too:
# `ERROR SyntaxError: <message> @<line>:<col> pos=<pos> filename=<file>` on both sides.
export TERSER_ERROR_FULL=1
canon(){ sed -E -e 's/^ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: Some\(([0-9]+)\), col: Some\(([0-9]+)\) \} pos=Some\(([0-9]+)\) filename=Some\("([^"]*)"\)$/ERROR \1: \2 @\3:\4 pos=\5 filename=\6/' -e 's/^ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: Some\(([0-9]+)\), col: Some\(([0-9]+)\) \} pos=Some\(([0-9]+)\) filename=None$/ERROR \1: \2 @\3:\4 pos=\5 filename=null/' -e 's/^ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: None, col: None \} pos=None filename=None$/ERROR \1: \2/' -e 's/\\"/"/g' -e 's/\\\\/\\/g'; }
r(){
  echo "$1" | grep -qE "$PAT" || return 0
  local o="${3:-$O}"
  T="$(printf '%s' "$2" | node tools/terser.mjs "$o")"
  R="$(printf '%s' "$2" | target/fast/examples/try "$o" | canon)"
  if [ "$T" = "$R" ]; then same=$((same+1)); echo "SAME $1"; else diff=$((diff+1)); echo "DIFF $1"; echo "  T: $T"; echo "  R: $R"; fi
}
# rm_: the same with mangling on (the full lwc-rollup options), for decisions that use mangled sizes.
M='{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}'
rm_(){ r "$1" "$2" "$M"; }
r C1a-inlined-flag-const 'let impl = () => { g() };
const san = () => impl();
export function shc(){ return san(); }'
r C1b-inlined-flag-defun 'function cre(e){ r(e) }
function build(){ return () => cre(1) }
export function g(){ ce = build() }'
r C2a-destructured-shadow-MISCOMPILE 'const k = 1;
export function g(v){ const { k } = v; return k; }'
r C2b-destructured-shadow-call-dropped-MISCOMPILE 'function f(){}
export function g(v){ const { f } = v; f(); }'
r C2c-destructured-blocks-inline-arg 'function isNumber(o){return typeof o==="number"}
export function i(c){ if (g(c)) { const {key} = c; if (isNumber(key)) h() } }'
r C2d-destructured-blocks-cond-assign 'export function f(o){ const {v} = o; if (v === "b") s.top = 1; else s.top = 2; }'
r C3-forof-const-array 'const qm=["a","b"];for(const q of qm)f(q);'
r C4-negation-shape 'export function p(a, b) { if (!s(a) && !(c(a) && c(b))) throw 1; }'
r C5-collapse-into-iife-args 'function q(e, o) { const d = {}; if (o.p) d.a = 1; dp(e, d); }
export function a(e, v) { if (x) { const s = v.o === 1; const p = v.t === 2; const l = v.r === 0; q(e, { p, l, s }); } }'
r C6-negate-iife-lost 'function ais(vm) { if (vm.d) return void q(vm); r(vm); }
export function ac(v, vm) { if (vm.s) { ais(vm); v.a = 1; } }'
r C7-template-concat 'w(a + `u ${p}. ` + `See`)'
r C8-flatten-blocked-by-nested-let 'function i(){}
function b(c){ return function(s){ for (let i = 0; i < n; i++); c(s) } }
export const pf = b(h => {});'
r C9-switch-empty-case-before-default 'export function f(u) { switch (u) { case 1: return 1; case 2: default: return 2; } }'
r C10-hoisted-var-order 'function gs(a){ return en(a, () => {}) }
function gp(e){ return e.t ? e.p : e }
export function cr(o){ return gs(gp(o.t)) }'
r C11-inlined-seq-not-recollapsed 'function nd(d, w){ return ns(d, w) }
function mh(v){ v = nd(v, 1); return H[v] }
export function c(o){ g(mh(o.h)) }
export function n(a){ return nd(a, 2) }'
r C12-forin-object-seq 'export function f(a){ for (var from, s = 1; s < a.length; s++) { from = Object(a[s]); for (var key in from) g(key); h(from); } }'
r C13-regexp-const-not-substituted 'const w = /a/; const t = f() || g(w);'
r C14-collapse-into-member-lhs 'let C; export function g(){ if (!C) { C = ce("x", {}); C.id = 1; } }'
r C16-unused-cond-value 'export function c(){ let w = arguments.length > 0 ? arguments[0] : g(); h(); }'
r M2-decl-dropped-MISCOMPILE 'export function e(d){ const v = d.pop(); x = v; }'
r M3-defun-dropped-MISCOMPILE 'function cre(e){ r(e) }
function build(){ return () => cre(1) }
export function g(){ ce = build() }
export function h(){ ce = build() }'
r M3b-let-dropped-MISCOMPILE 'let r = q();
function cre(e){ r(e) }
function build(){ return () => cre(1) }
export function g(){ ce = build() }'
r M3c-assign-stmt-rhs-not-scanned 'function build(){ r() } export function g(){ x = build() } export function h(){ x = build() }'
r M3d-undeclared-global-write-dropped 'x = f(); y = f()'
r M4-missing-var-MISCOMPILE 'function pt(s){ return s && p(s) }
function gi(d){ return d.h + d.m }
export function n(v){ const r = pt(v); if (!r) return 0; return { i: gi(r) } }'
r M4b-var-read-only-in-object-dropped 'export function n(v){ var r = g(v), d; return {i: (d=r,d.h)} }'
r M2b-decl-dropped-in-block 'export function e(d){ if (d) { const v = d.pop(); x = v; } }'
# Round 2 (compress/TRIAGE.md "Round 2")
r R1-negation-size-in 'f(p=>!(p in H)&&!(p in A))'
r R2a-block-let-blocks-collapse 'export function b(C){var _a;return _a=function(n){g(n)},_a.o=1,_a}
{let n=1;h(n)}'
r R2b-block-const-in-dead-fn-blocks-flatten 'function f(a){if(a){const m=g();h(m)}}
function rc(C,m){if(q(C))s(C,m);return C}
export const x=rc(r,{t:1});'
r R2c-block-const-blocks-flatten-arrow 'function f(a){if(a){const index=a.i;g(index)}}
const gm=index=>n=>r[index];const getName=gm(2);export const x=n=>getName(n);'
r R2d-top-block-const-blocks-flatten '{const m=g();h(m)}
function rc(C,m){if(q(C))s(C,m);return C}
export const x=rc(r,{t:1});'
r R2e-const-in-dead-fn-blocks-collapse-after-flatten 'function isF(o){return typeof o==="function"}
function sv(vm){const Ctor=vm.c;g(Ctor)}
function rc(Ctor,m){if(isF(Ctor)){k(Ctor);s(Ctor,m)}return Ctor}
class cB{}
rd(cB);
const x=rc(cB,{t:1})'
r R2f-class-value-collapse-after-flatten 'function isF(o){return typeof o==="function"}
function rc(Ctor,m){if(isF(Ctor)){k(Ctor);s(Ctor,m)}return Ctor}
class cB{a(){}}
rc(cB,{t:1});'
r R2g-outer-flatten-vars-block-inner-flatten 'function ae(t,type,cb){t.addEventListener(type,cb)}
function re(t,type,cb){t.removeEventListener(type,cb)}
export function rp(elm,tok,l){ae(elm,tok,l);return()=>re(elm,tok,l)}'
r R3a-switch-case-on-const-object 'const u={S:1};export function a(x){switch(x){case u.S:return 1;case u.Y:default:return 2}}'
r R3b-dot-on-const-object-kept 'export function f(c){const al={h:c.h};if(c.a){if(al.h===L){}else if(al.h===R){}}return al}'
r R4-host-of-flatten-not-inlined 'function rf(f,t){f.on(e=>t.d(e))}function mn(n){let m;rf(m,n)}function pm(r){const mr=n=>{const m=mn(n);g(m)};mr(r)}export function pt(){q.forEach(n=>pm(n))}'
r R5-const-string-inlined-into-copy 'const S="position: absolute; width: 1px";function pt(r){ge(r)}function ge(r){let e=M.get(r);if(!e){m.s("style",S)}}export function pq(){M.forEach((t,r)=>pt(r,t))}'
r R6a-reoptimized-after-drop-unused 'export function s(){if(F){g()}else{const t=this}}'
r R6b-reoptimized-then-flattened 'function ra(e,a){if(l){return}b.push(l);const m=b.join("")}export function mf(e,i){ra(e,i.f)}'
r R6c-inlined-class-body-reoptimized 'class A{f(r){for(;;){const[n,{p}]=S;if(v){let m=g(r);if(m){const k=x(v);p(m,k,n)}}}}}const c=rc(A);'
r R7a-hoist-props-symbol-values 'import l from "x";const i18n={a:l};export function b(){return i18n.a+i18n.a}'
r R7b-hoist-props-param-values 'export function s(x,y){const p={x:x,y:y};x=p.x+1;y=p.y-1;g(x,y)}'
r R8-or-chain-not-reassociated 'export function h(){if(a)return;if(!b)c?d:e()}'
r R8b-or-chain-in-sequence 'export function m(){x();if(a)return;b||c()}'
r R9-fn-not-inlined-into-constructor 'function tk(value){const tv=[..."Gy"];const tokens=[];let esc=false;[...value].forEach(char=>{const t=tv.indexOf(char)>=0?char:undefined;if(t!==undefined&&!esc){if(tokens.length>0){let l=tokens[0].length;l=l===undefined?1:l+1}}})}function ge(p,d,c){const tokens=tk(p);for(let i=0;i<tokens.length;i++){}}class D{constructor(o){this.expr=ge(this.p,this.d,this.c)}}export function g(o){cache.set(o,new D(o))}'
r R10-recursive-local-defun-not-inlined 'export function e(el,t){function h(){el.r("m",h)}if(!t){el.a("m",h)}}'
r R11-const-not-collapsed-in-copy 'function co({items:t,c:w}){const a=t.reduce((s,i)=>s+i.w,0);if(a<=w||w<=0){return{v:t}}for(let i=0;i<n;i++){const it=t[i];if(x.v===it.v){}else{}}}export function r(){const o=co({items:this.a})}'
r R11b-block-let-shadows-arrow-param 'export function co(t,w){const a=t.reduce(i=>i);if(a<=w)return 1;{let i=g();h(i)}}'
r R12-unused-arg-placeholder 'function pt(r){ge(r)}function ge(r){h()}export function pq(){m.forEach((t,r)=>pt(r,t))}'
r R13-unused-class-prop-assign 'class A{}A.v=1;'
r R14-void-const-not-collapsed 'function tk(v){let esc=false;v.forEach(c=>{if(!esc)h()})}function ge(p){const t=tk(p);g(t)}export function g(o){x=ge(o)}'
# Round 3 (compress/TRIAGE.md "Round 3"); T1a needs mangling on.
rm_ T1a-eval-through-const-mangled 'export function gt(d){const MINUTE=6e4;return [MINUTE*60, MINUTE, MINUTE]}'
r T1b-eval-compare-through-var 'var ff="Large";export function a(){return ff==="Large"}export function b(){return g(ff)}export function c(){return h(ff)}'
r T2a-injected-name-blocks-collapse 'function gt(name){return P.g(name)}export const gb=c=>gt(c);export const cs=n=>{const a=gc(n);const name=gn(n);return[a,name]};'
r T2b-injected-name-blocks-collapse-object 'function il(lo){return n(lo)&&m(lo)}export function v(){const k=il(this.lo)}export const gc=r=>{const lo=r.f.v;const la=r.f.w;return{lo,la}};'
r T3-compound-assign-fixed-value 'export function e(){let m=1;m+=2;f(m)}'
r T4-flatten-blocked-by-copied-method-param 'var name=1;function ca($A){return{t(name){return $A.t(name)}}}function gd(){return ca(w.$A)}let P=gd();export{P,name}'
r T5a-recursive-defun-copy-reoptimized 'export function p(d){function b(c){if(c){const f=g(b)}}h(b)}'
r T5b-recursive-defun-copy-negated 'function cd(){if(a){const p=g();if(p){h(cd)}}}var pu=cd();'
r T6-dead-outer-name-vs-lambda-param-collapse 'function gd(l="e",o={}){c.get(l).has(o)}export function df(p){const o=p||{};return v=>{const f=gd(s,p);return f(v)}}'
r T7a-copy-of-copy-ref-count 'function fl(s){g(arguments)}export function h(l){return fm(l,x,u)}function fm(l,v,u){return ff(v,u)}function ff(v,u){const a=m(v);const lb=v?"x":"y";return fl(lb,a)}'
r T7b-copy-stale-ref-count 'function gm(n){const o=s[n];if(!o){}return o}export function go(c){return gm(c)}'
r T8-arguments-value-not-collapsed 'export function c(){let cfg=arguments[0];p(cfg)}'
r T9-reassoc-left-negated 'function ck(p){if(p.n&&!H)return!1;if(p.m&&!T)return!1;if(A)return!1;return C}export function k(x){return ck(x)}'
r T10-template-value-not-collapsed 'export function f(u){const r=`a${u}`;return new R(r,1)}'
r T11-hoist-props-nested-object 'const AG={a:{G:1}};export function ga(){return P(AG.a.G)}'
# Stack overflow (process abort) with `reduce_funcs: false`: the reminify option set 9 of test/compress
# on reduce_vars/recursive_inlining_{1,2}. The flattened function was not flagged SQUEEZED (inline.js 435).
RF='{"compress":{"reduce_funcs":false}}'
r S1-mutual-recursion-flatten-overflow '!function(){function foo(){bar()}function bar(){foo()}console.log("PASS")}();' "$RF"
r S2-mutual-recursion-3-flatten-overflow '!function(){function foo(){qux()}function bar(){foo()}function qux(){bar()}console.log("PASS")}();' "$RF"
# Printer (GAPS.md): roundtrip options, `P1a` with `comments: "all"`.
RT='{"compress":false,"mangle":false}'
r P0a-default-assign-parens '[x,y=z=2]=a;({a:b=c=1}=d);var[p=q=1]=r;function f([a=b=1]){}function g(a=b=1,{c=d=2}){}(x=y=1)=>1;[a=b?c:d,e=(f,g)]=h' "$RT"
r P1a-comment-before-paren-function '/*a*/(/*b*/function(){/*c*/}/*d*/)/*e*/();' '{"compress":false,"mangle":false,"format":{"comments":"all"}}'
r P1b-some-comment-in-paren-function 'x=/*b*/(/*! k */function(){})();(/*!z*/function(){}).call(1);y=(/*@license q*/function(){});(/*!w*/async function(){})();(/*!v*/class{});!/*!t*/function(){}();z=/*!s*/async /*!r*/function/*!q*/n(){};(/*!p*/function*(){})' "$RT"
rm_ P1c-license-comment-in-iife '(/*! lic */function(){console.log(1)})();var u=(/*! two */function(a){return a})(2);console.log(u)'
# `nearest_scope` of a single-use lambda optimized at its reference is the reference's scope.
r J1-join-object-in-inlined-lambda 'var a={};(function(global){function fail(o){var result={};function inner(){return outer({one:o.one,two:o.two})}result.inner=function(){return inner()};return result}function outer(o){var ret;if(o){ret=o.one}else{ret=o.two}return ret}global.fail=fail})(a);var b=a.fail({one:"PASS"});console.log(b.inner())' '{"compress":{"reduce_funcs":false},"mangle":false}'
# `branches_equivalent` is `equivalent_to` (structural, `shallow_cmp`), not equal text: a kept comment is not
# in the tree (W1); a `for` with an init / condition / step, a `try`, a class with `extends` and a `var` with a
# value are compared by object identity there, so equal-looking branches holding one do not merge (W2).
r W1-switch-branches-equal-but-for-comment 'switch(x){case 1:/*! a */f();break;case 2:f();break;case 3:g(/*! k */1);break;case 4:/* @license z */g(1);break;default:h()}'
r W2-switch-branches-equal-text-not-equivalent 'switch(x){case 1:for(var i=0;i<n;i++)f();break;case 2:for(var i=0;i<n;i++)f();break;case 3:try{a()}catch(e){b()}break;case 4:try{a()}catch(e){b()}break;case 5:f(class extends B{});break;case 6:f(class extends B{});break;case 7:var q=1;break;case 8:var q=1;break;default:g()}'
# Where terser 5.46.2 differs from later versions (V).
# `??` is a boolean operator for `in_boolean_context`: `typeof`, `[]` and a nullish test in its operands fold when the result is tested.
r V1a-nullish-in-boolean-context 'x = (a == null ? null : a.x) ?? b ? "A" : "B"; y = typeof b ?? c ? 1 : 2; if ((p == null ? null : p.q) ?? r) f()'
r V1b-nullish-negated 'export function f(a) { return !((a == null ? null : a.x) ?? 0) }'
# BigInt `**` folds; `% 0n`, a negative exponent, a result too large and unary `+` throw out of `minify`.
r V2a-bigint-pow-folds 'console.log(2n ** 10n, (-1n) ** 5n + 1n, 0n ** 0n)'
r V2b-bigint-mod-zero-throws 'console.log(1n % 0n)'
r V2c-bigint-negative-exponent-throws 'console.log(2n ** -1n)'
r V2d-bigint-unary-plus-throws 'console.log(+1n)'
r V2e-bigint-shift-too-large-throws 'x = 1n << 100000000000n'
r V2g-bigint-constant-is-inlined-into-its-reads 'const KIB = 2n ** 10n; const K = -5n; const H = 0x10n; export function f(x){ return [x / KIB, x / K, K, H, H] }'
r V2f-bigint-div-zero-and-unsigned-shift-kept 'console.log(1n / 0n, 1n >>> 0n)'
# The pure natives of `unsafe` are the 5.46.2 lists (`at`, `flat`, `includes`, `padStart`, ... without `builtins_ecma`, `Date.now` and `new Map` not pure).
# `builtins_pure` and `builtins_ecma` are rejected options there.
U='{"compress":{"unsafe":true,"passes":2},"mangle":true}'
r V3a-unsafe-natives-es2015 'x = [1, [2]].flat().includes(2); y = "abc".at(1) + "abc".padStart(5, "-") + "ab".repeat(2) + "abc".startsWith("a"); z = Number.isNaN(NaN) + Object.keys({a: 1}).length; w = Math.max(1, 2)' "$U"
r V3b-unsafe-pure-calls 'Number.isNaN(a); Object.keys(b); Object.hasOwn(c, "d"); Date.now(); Number.isInteger(2); new Map(); new Uint8Array(2); Math.trunc(x)' "$U"
r V3c-builtins-pure-is-not-an-option 'x()' '{"compress":{"builtins_pure":true}}'
r V3d-builtins-ecma-is-not-an-option 'x()' '{"compress":{"builtins_ecma":2020}}'
# `hoist_vars` keeps a `var` for a default or a rest parameter: `args_as_names` lists those as the node itself, with no `name`.
r V4-hoist-vars-default-and-rest-params 'function f(a = 1, ...r) { var a; var r; var b; var c; g(a, r, b, c) } f()' '{"compress":{"hoist_vars":true,"unused":false}}'
# Parameters, default values and the closures in them (D), the same in terser 5.46.2 and later versions.
# A parameter a default value reads is in use: its reassignment stays (drop_unused scanned the body only; the output of
# D1a printed 1 where the source prints 2). The scan covers the parameters' defaults, computed keys and patterns.
r D1a-default-closure-reads-reassigned-param-MISCOMPILE 'function f(a,b=function(){return a}){a=2;return b()} console.log(f(1))'
r D1b-default-arrow-reads-reassigned-param-MISCOMPILE 'function resetState(state, snapshot = () => state) { state = {}; return snapshot(); } console.log(resetState(1))'
r D1c-default-reads-reassigned-param-MISCOMPILE 'function f(a, b = a) { a = 5; return b } console.log(f(1))'
r D1d-default-closure-reads-param-reassigned-in-if-MISCOMPILE 'function f(a, b = function() { return a }) { if (x) a = 2; return b() } console.log(f(1))'
r D1e-default-closure-and-update-MISCOMPILE 'function f({a}, b = function() { return a }) { a++; return b() } console.log(f({a: 1}))'
r D1f-assignment-inside-a-default 'function f(a, b = (a = 3)) { return a + b } console.log(f(1)); function g(a, b = h(a = 3)) { return b } g(1)'
# A default value is resolved in the function's own scope, where the body's `var`, `let`, `const` and functions are
# declared: terser's output reads the body's name (`t`, before its `const`). The compressor's binder did the same.
rm_ D2a-default-reads-name-the-body-declares 'const easeOut = e => e; function animate(easing = easeOut) { const easeOut = easing(.5); return easeOut } console.log(animate())'
rm_ D2b-default-closure-and-body-var 'function f1(x, f = function() { return x }) { var x; x = "FAIL"; return f() } console.log(f1(1))'
rm_ D2c-default-reads-body-var-let-function 'var x = 1; function f(a = x) { var x = 2; return a + x } function g(a = function() { return y }) { let y = 2; return a() + y } function h(a = z) { function z() {} return a } console.log(f(), g(), h())'
rm_ D2d-pattern-default-reads-body-const 'var x = 1; function f({a = x}) { const x = 2; return a + x } var k = (a = x) => { const x = 2; return a + x }; console.log(f({}), k())'
rm_ D2f-default-arrow-and-body-var 'function f1(x, f=()=>x){var x; x="FAIL"; return f()} console.log(f1(1))'
r D2e-default-reads-body-var-without-value 'function f(a = b) { var b; return [a, x] } g(f); (function(a = b) { var b; return [a, x] })(5)'
# `fn.uses_arguments` and `fn.pinned()` come from the scope analysis at the start of the pass: an `arguments` in code
# that is dropped later still counts (the arguments are not trimmed, the call not flattened, the method not an arrow).
r D3a-arguments-in-dropped-code-keeps-the-parameter '(function(x) { g(); var c = arguments.length })(1); (function(b) { g([a, b ? 1 : 1]); var c = arguments.length })([1], 2)'
r D3b-method-with-arguments-in-dead-code-stays-a-method 'var o = { m(a = 1) { return h(), [a, 1]; g(() => arguments[0]) } }; console.log(o.m())'
r D3c-this-in-a-default-keeps-the-method 'var o = { m(a = this.k) { return a } }; console.log(o.m())'
# The `UNUSED` flag of a parameter is the one `drop_unused` set when it ran on the function: a read that goes later does
# not make the parameter unused for the call that is optimized after (an IIFE with default, rest or plain parameters).
r D4a-iife-default-param-read-by-dropped-code '(function(x = 1) { return a + x })(1); (function(x = function() { return b }) { return [a, x] })(1); (function(...x) { g(); return function() { return x } })(1, 2, 3)'
r D4b-iife-default-void-0-is-a-plain-parameter '(function(a = void 0) { return [a, x] })(5)'
r D4c-iife-default-reads-body-var '(function(a = b) { var b; return [a, x] })(1, 2, 3)'
# A declaration the parameters read stays; a value moved into a read keeps its place's rules (D5).
r D5a-body-let-read-only-by-a-default-stays '(function(c = x) { c += g; c(); let x = 2 })([1]); (function({ p: c = x }) { c += g; c(); var x = 2 })([1])'
r D5b-array-moved-into-an-if-is-truthy '((a) => { if (a) c = 1; return b })([1]); ((a) => { if (a) c = 1; return [b, b] })({}, 2)'
r D5c-function-using-its-own-arguments-is-not-collapsed 'function f(c) { c = function() { return arguments[0] }; c() } f(1)'
r D5c2-function-using-its-own-arguments-is-not-collapsed-into-a-call 'function f2(c) { c += g(function() { return arguments[0] }); c() } f2(1)'
r D5d-arrow-returning-function-with-arguments-is-constant 'function f(c) { c = () => function() { return arguments[0] }; c() } f(1)'
r D5e-default-holds-a-named-function-expression 'var f = ({ p: a = c }, { p: c = a }) => { function c() { return () => {} } }; f(1, 2)'
r D5f-flattened-function-flag-is-reset-by-the-next-drop-unused 'function f(c) { c = function() { return arguments[0] }; c() } f(1); function f2(c) { c += g(function() { return arguments[0] }); c() } f2(1)'
r D5g-default-reads-the-collapsed-name 'var f = function(a, x = a) { a = x; b = [g(a), 2] }; f(1, 2, 3); var f2 = function({ a = null }, [x = a || 2]) { a = x; b = [g(a), 2] }; f2(1, 2, 3)'
# Parser, printer and scope of terser 5.46.2, the version the oracle is. 5.51.4 parses or prints most of these differently;
# UNI3, ARW1 and NEW1 were bugs of the port against both. A parse error prints as `ERROR <name>: <message> @<line>:<col>`
# on both sides.
# An arrow function as a default value takes no parentheses; a callee, an operand and a call argument do.
r ARW1-arrow-default-value-parens 'function f(a=()=>1,{b=(c,d)=>c-d}={}){}var[l=()=>2]=[];x=(a=async()=>1)=>a;f(e,t=(e,t)=>e-t);y=(()=>1)+2;(()=>1)()' "$RT"
# The callee of a `new` is a callee: an arrow function there is parenthesized.
r ARW2-arrow-as-new-callee 'new (()=>1);new (async a=>a)();x=new (()=>({}).x)(y)' "$RT"
# The body of an arrow function is parenthesized when its leftmost node is an object, through calls but not through a `new`.
r ARW3-arrow-body-new-object 'x=a=>new{b:1};y=a=>({b:1}).c;z=a=>({b:1})()' "$RT"
# `a[new c]`: a `new` without arguments is parenthesized as a property too, and a call anywhere under the callee of a `new`
# (a `new`, a call in a template tag) needs parentheses around it.
r NEW1-new-in-computed-property 'x=a[new c];y=a?.[new d];new (a[new c].d);new (a.b()`c`.d);new (a[`${b()}`].d)' "$RT"
# `new new.target(1)` is a `new` of `new.target`, not of a call; the chain after `new.target` takes no call under a `new`.
r NEW2-new-of-new-target 'function f(){new new.target(1);new.target(2);new new.target?.["s"]();new new.target.x(3)}' "$RT"
# An invalid arrow parameter is reported at the start of the expression, not at the `=>`.
r ERR1-invalid-arrow-parameter-position 'f((a + b) => 1)' "$RT"
r ERR2-invalid-arrow-parameter-in-list 'f((a, b.c) => 1)' "$RT"
# Identifiers are the Unicode 8.0 tables: a later character (U+1C80) is a parse error, and a character outside the BMP
# (U+10280) is a surrogate pair to the printer's spacing: it takes a space before it but none after it (`𐊀in`).
r UNI1-id-start-from-newer-unicode 'var ᲀ=1' "$RT"
r UNI2-id-continue-escape-from-newer-unicode 'var a\u1c80=1' "$RT"
r UNI3-astral-id-no-space-before-keyword 'var 𐊀=1;if(𐊀 in x)y;z=𐊀 instanceof w' "$RT"
# Property mangling keeps the names of terser 5.46.2's domprops, not those added by 5.47 to 5.49 (year, hour, box, ...).
r DOM1-domprops-5-46-2 'var o={year:1,hour:2,box:3,calendar:4,weekday:5,timeZone:6,foo:7};console.log(o.year,o.hour,o.box,o.calendar,o.weekday,o.timeZone,o.foo)' '{"compress":false,"mangle":{"properties":true}}'
# `const {a};` has no initializer check, a `var import` is refused only after its value is read, a name list needs no comma.
r VAR1-destructuring-without-initializer 'const {a};const [b];let {c};for(const {d} of e);' "$RT"
r VAR2-var-import-error-after-value 'var import = 1' "$RT"
r VAR3-const-import-missing-initializer 'const import' "$RT"
r VAR4-named-imports-without-commas 'import {a b} from "x";import {c as d e} from "y";export {a b};export {f as g h}' "$RT"
# A template tag that is `await` or `yield` is not parenthesized, and `new (a()`b`)` loses its parentheses.
r TPL1-await-yield-template-tag 'async function f(){(await x)`a`}function*g(){(yield x)`a`}' "$RT"
r TPL2-new-callee-tagged-template 'new (a()`b`);new (a`b`);new (a.b()`c`.d);new a`b`' "$RT"
# `import(...)` is an `AST_Call` of the name `import`: a call that can be pure, is a name in any other position, and is
# not `import.source(...)` / `import.defer(...)` / `import source x from ...`, which do not parse.
r IMP1-dynamic-import-await-no-parens 'export async function f(a){const{default:L}=await import("./x.js");return L(a)}export function g(){return import("./y.js").then(m=>m.x)}'
r IMP2-dynamic-import-pure-annotation '/*@__PURE__*/import("x");f(/*@__PURE__*/import("y"))'
r IMP3-import-as-a-name 'x=import;y=import+1;import(a,b);new import("c");z=import.meta.url;import.meta' "$RT"
r IMP4-import-source-statement-error 'import source x from "y"' "$RT"
r IMP5-import-defer-statement-error 'import defer * as ns from "y"' "$RT"
r IMP6-import-source-call-error 'x=import.source("a")' "$RT"
r IMP7-import-defer-call-error 'x=import.defer("a")' "$RT"
# TypeScript syntax is a syntax error, and `parse.experimental_typescript` is not an option.
r TS1-typescript-type-alias-error 'type X = number;let y = 1' "$RT"
r TS2-typescript-interface-error 'interface A { b: string }' "$RT"
r TS3-experimental-typescript-option 'let a = 1' '{"compress":false,"mangle":false,"parse":{"experimental_typescript":true}}'
r D5h-method-made-an-arrow-keeps-the-methods-arguments 'var o = { m(a, x = 1) { a = (function() { return arguments[0] }) ?? typeof a; if (a) { c = 1 } else { g(a) } return [x, c] } }; g(o)'
# `unsafe`: a call of a native `is_callee_pure` has the side effects of its arguments only, so an `if` on it whose branches
# assign the same target becomes one assignment.
r U1-unsafe-pure-native-call-in-a-condition 'function f(t) { if (Array.isArray(t)) this.i = new X(t, 1); else this.i = t; return this } function g(t) { if (Math.abs(t)) this.i = new X(t, 1); else this.i = t; return this }' '{"compress":{"unsafe":true,"passes":2},"mangle":true}'
# `evaluate` of `&&`, `||` and `??` needs both operands to be values (`if (right === this.right) return this`): the left
# one being truthy is not enough to drop `|| g()` after `void 0 + "s" || arguments.length`.
r E1-lazy-operator-evaluates-both-sides '(function(b) { var b = undefined + "s" || arguments.length || g(); c = (c = arguments[0]) ?? (c = "s") })(1, 2)'
# A fixed value that evaluates to NaN (`"s"++`) replaces the reads, like any other constant (`make_node_from_constant`).
r E2-fixed-nan-replaces-the-reads 'var f = (a) => { a = "s"; a++; let c = [typeof x, a] }; f(1); var g2 = (a) => { a++; b = a; return [x, a] }; g2(undefined, 3)'
# `unsafe`: an undeclared `global_names` name (`console`) is declared, so `console.warn` has no side effects and
# `if (c) console.warn(a); else console.warn(b)` becomes `console.warn(c ? a : b)`.
r U2-unsafe-global-name-callee-in-a-condition 'function f(t, m) { if (t === 1) console.warn(m + "x"); else if (t === 2) console.warn(m + "y"); else console.warn(m + "z"); return false }' '{"compress":{"unsafe":true,"passes":2},"mangle":true}'
# `UNUSED` is not in `CLEAR_BETWEEN_PASSES`: a parameter the first pass flagged lets the second pass trim the argument of a call
# inside its own function (`o({})` becomes `o()`).
r D6-unused-flag-outlives-the-pass '(function() { function f1(a) { f2(); --x >= 0 && f1({}); } f1(a++); function f2() { a++; } })(); console.log(a)' '{"compress":{"passes":2},"mangle":true}'
# collapse `extract_args`: scanning the arguments after a parameter stops at the `...rest` definition when the rest symbol has more than
# one reference, so `a` keeps its argument.
r D7-rest-read-twice-stops-the-collapse-into-an-earlier-parameter 'console.log(function(a, ...b) { c = b || a; return b }(1, 2, 3)); console.log(function(a, ...b) { c = [b] || a }(1, 2, 3))'
# drop_unused pass 1 only holds back a definition's value in the root scope (`in_root_scope`): in a function below it the
# reads in a `const` initializer are uses, so the rest parameter the closure reads stays (the port dropped it: a free `a`).
r D8-nested-const-initializer-reads-keep-the-parameter '((...a) => { const x = (function(){ return g(a) ?? this }); x = b; })(1, 2); ((a) => { let y = () => a; y = c })(1)'
# handle_defined_after_hoist: `is_recursive_ref(walk_info, id)` takes an id where it wants a definition, so it is always false and a
# hoisted function declaration is "read" at its own name: a variable it uses that is declared after it (and read before) is not fixed.
r D9-hoisted-function-name-is-its-first-read 'function f() { var r = a ? g() : 1; function b() { return a } var a; return r } function h(c = a ? g() : 1) { function b() { return typeof a } var a } console.log(f(), h())'
# a `let` in a `switch` branch, a loop head: `reset_block_variables` (AST_Block, AST_Switch, AST_Catch, AST_For, AST_ForIn, AST_While, AST_Do)
# clears the references the scope pass made, or each read counts twice and `get_lhs` finds no lhs.
r S1-block-scope-variables-are-reset 'function f(code, k) { switch (k) { case 1: let a = code + 1; g(a); break; case 2: y() } } function f2(c) { for (let a = c + 1; a < 5; a++) g(a) } f(1, 2), f2(1)'
# `is_constant()` is false for a regular expression: `o` is `escaped` (a call argument), so `o.source` is not read through it.
r E3-regexp-variable-escapes 'function f() { var o = /\s/; g(o); return o.source } console.log(f())' '{"compress":{"unsafe":true}}'
# `unsafe`: `x.toString()` becomes `"" + x` before the call is evaluated; the binary is evaluated against its own size.
r U4-unsafe-to-string-then-evaluate 'console.log(Infinity.toString(), (-Infinity).toString(), NaN.toString(), (123).toString())' '{"compress":{"unsafe":true}}'
# `unsafe`: a unary operator is applied to an array, object or function value (`!function(){}`, `+[]`, `-{}`).
r U5-unsafe-unary-of-an-object 'console.log(!function(){}, +[], -[], ~[], +{}, +[1], +function(){})' '{"compress":{"unsafe":true}}'
# the unary is evaluated as a whole, so `+a` reads `a` one level deeper than `!a`: an array that escaped into a call, or one a
# write changed (`single_use == "m"` makes the next read unsafe), is no value.
r U6-unsafe-unary-reads-an-escaped-array 'function f() { var a = [1]; g(a); return [+a, !a, a + 1] } var c = "FAIL"; (function(a) { a[0] = 1; +a && (c = "PASS") })([]); console.log(f(), c)' '{"compress":{"unsafe":true,"passes":2}}'
# `def.orig[0] instanceof AST_SymbolLambda` stays true for a name a parameter or `var` redeclares, also once the IIFE is
# flattened into the toplevel: `is_lhs_read_only` skips the candidate.
r D10-function-name-redeclared-stays-read-only '(function f(f) { f = x; f[1] = 0 })(); (function g() { var g = y; g[1] = 0 })(); console.log("PASS")' '{"compress":true,"mangle":false,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}'
# the declaration of a variable whose reads were all replaced is only dropped when the tree reads none: a flattened IIFE's
# `var quux` is read by a closure that the copy holds (the port left `quux = ...` assigning a global).
r D11-injected-var-read-by-a-closure-is-kept '((factory) => { factory() })(() => ((fn) => { fn()().prop() })(() => { let bar = () => { var quux = () => { console.log("PASS") }, foo = () => { console.log; quux() }; return { prop: foo } }; return bar }))' '{"compress":true,"mangle":false,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}'
# `x = x` is only dropped for a declared binding: an undeclared `console`/`Number` is not, with or without `unsafe`.
r U3-self-assignment-of-an-undeclared-global 'function f(a) { Number = Number; console = console; Math = Math; return a }' '{"compress":{"unsafe":true}}'
# The sfdc compiler's options (no `module`, no `toplevel`), the set of the 779-chunk check (tools/rollup-check.py).
S='{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}'
# terser's `_yield_expression` takes its start after `yield` was consumed, so a comment before `yield` is on no node's start and is
# dropped (a parenthesised or nested `yield`); `await` starts at its own token and keeps it.
r P1-yield-node-starts-after-the-keyword 'function*t(){x=(
/**! @preserve 1 */
yield a).y;f(/*! b */yield,/*! c */yield*x)}
async function u(){(
/**! @preserve 2 */
await a).y}' "$S"
# `yield` before a template continuation has no operand: `${yield}` is valid (the port rejected it).
r P2-yield-before-a-template-continuation 'function*g(){return `a${yield}b${yield}`}' "$S"
# Invalid input (GAPS.md "Parser"): what terser's parser, scope pass and printer say of programs that are not valid, the message,
# line, column, pos and filename of the error. `$RT` parses and prints, `$MOD` is the same with `module`, `$RM` runs the mangler (the
# scope pass, `figure_out_scope`), `$S0` the compressor and the mangler with terser's defaults.
MOD='{"compress":false,"mangle":false,"module":true}'
RM='{"compress":false,"mangle":true}'
S0='{}'
# The 12 cases of terser's own tests that differed (README "Parser errors").
r ERR3-export-without-a-declaration 'export;' "$RT"
r ERR4-import-as-a-parameter 'function f(import){}' "$RT"
r ERR5-super-as-a-function-name 'function super(){}' "$RT"
r ERR6-this-as-a-function-name '(function this(){})' "$RT"
r ERR7-spread-before-the-last-array-element '[...a, ...b] = c' "$RT"
r ERR8-rest-before-the-last-pattern-property 'let {...x, a} = o' "$RT"
r ERR9-two-rest-properties 'let {a, ...x, ...y} = o' "$RT"
r ERR10-template-expression-not-closed-number '`${123 456}`' "$RT"
r ERR11-template-expression-not-closed-semicolon '`${123;}`' "$RT"
r ERR12-template-expression-not-closed-name '`${a b}`' "$RT"
r ERR13-for-await-in 'async function f(){ for await (a in b); }' "$RT"
r ERR14-for-await-column 'for await (;;);' "$MOD"
r ERR15-array-pattern-member-in-arrow-parameters '([a.b]) => 1' "$RT"
r ERR16-new-arrow 'new ()=>1' "$RT"
r ERR17-new-parenthesized-list 'new (a b)' "$RT"
r ERR18-new-empty-parentheses 'new ()' "$RT"
r ERR19-await-in-a-template 'function f(){ `${await a, 1}` }' "$RT"
# Parameters, patterns and the catch clause.
r BND1-array-pattern-after-rest 'var [...a, b] = c' "$RT"
r BND2-rest-with-a-default 'var [a, ...b = 1] = c' "$RT"
r BND3-method-in-a-pattern 'var {a() {}} = 1' "$RT"
r BND4-rest-in-an-array-pattern-without-name 'var [..., a] = 1;function f([...]){}var {a, ...} = 1' "$RT"
r BND5-catch-parameter-with-a-default 'try {} catch (a = 1) {}' "$RT"
r BND6-catch-rest-parameter 'try {} catch (...a) {}' "$RT"
r BND7-catch-without-parameter-list 'try {} catch' "$RT"
r BND8-catch-pattern-twice-in-strict-code '"use strict"; try {} catch ([a, a]) {}' "$RT"
r BND9-duplicate-names-in-a-let-pattern '"use strict"; let [a, a] = 1' "$RT"
r BND10-duplicate-parameter-with-default 'function f(a, a = 1){}' "$RT"
r BND11-duplicate-parameter-in-strict-code '"use strict"; function f(a, a){}' "$RT"
r BND12-eval-parameter-and-a-strict-body 'function f(eval){ "use strict" }' "$RT"
r BND13-yield-function-name-and-a-strict-body 'function yield(){ "use strict" }' "$RT"
r BND14-generator-named-yield '(function* yield(){})' "$RT"
r BND15-reserved-word-parameter 'function f(enum){}' "$RT"
r BND16-shorthand-this-in-a-pattern 'var {this} = 1' "$RT"
r BND17-private-name-as-a-variable 'var a = 1, #p, b' "$RT"
# Arrow parameters.
r ARW1-member-in-a-nested-pattern '(a, [b, [c.d]]) => 1' "$RT"
r ARW2-property-value-member '({a: b.c}) => 1' "$RT"
r ARW3-compound-assignment-is-a-default '(a += 1) => a' "$RT"
r ARW4-yield-as-an-arrow-parameter 'function* g(){ (yield) => 1 }' "$RT"
r ARW5-arrow-not-allowed-after-typeof 'typeof async a => 1' "$RT"
r ARW6-assignment-to-a-sequence '(a, b) = 1' "$RT"
# Statements.
r STM1-continue-label-of-a-block 'a: if (1) continue a' "$RT"
r STM2-continue-label-of-a-block-in-a-loop 'a: while (1) { b: { continue b } }' "$RT"
r STM3-for-in-sequence-left-hand-side 'for (a, b of c);' "$RT"
r STM4-for-of-after-async-name 'for (async a of b);' "$RT"
r STM5-switch-not-closed 'switch (a) {' "$RT"
r STM6-class-body-not-closed 'class A {' "$RT"
r STM7-label-this-in-a-block '{ this: 1 }' "$RT"
r STM8-continue-this 'continue this' "$RT"
r STM9-function-in-a-with-body-export 'with (a) export var b' "$RT"
r STM10-await-using-at-the-end 'async function f(){ await using }' "$RT"
# Classes and objects.
r CLS1-getter-generator 'class A { get *a(){} }' "$RT"
r CLS2-getter-named-by-two-words 'class A { get async a(){} }' "$RT"
r CLS3-arrow-as-the-heritage 'class A extends () => 1 {}' "$RT"
r CLS4-async-arrow-as-the-heritage 'class A extends async () => 1 {}' "$RT"
r CLS5-shorthand-after-a-modifier '({ async in })' "$RT"
r CLS6-object-key-after-a-star '({ *a~({} })' "$RT"
r CLS7-private-optional-chain 'class A { #a; m(){ this?.#a } }' "$RT"
r CLS8-field-without-semicolon-then-method 'class A { a = 1 b(){} }' "$RT"
# import and export.
r EXP1-export-comma-list 'export {,}' "$RT"
r EXP2-export-a-keyword-name 'export {null};export {a as if}' "$RT"
r EXP3-export-star-as-a-keyword 'export * as if from "b"' "$RT"
r EXP4-export-import 'export import "b"' "$RT"
r EXP5-export-using 'export using x = 1' "$RT"
r EXP6-export-eval-in-a-module 'export {eval, arguments, yield}' "$MOD"
r EXP7-export-default-regexp 'export default /x/' "$RT"
r EXP8-import-quoted-name 'import {"s"} from "b"' "$RT"
r EXP9-import-this 'import {this} from "b"' "$RT"
r EXP10-export-star-as-this 'export * as this from "b"' "$RT"
r EXP11-import-list-eof 'import {' "$RT"
r EXP12-export-null-local-name 'export {*}' "$RT"
r EXP13-export-null-foreign-name 'export {a as *}' "$RT"
r EXP14-nested-export 'if (a) export var b' "$RM"
# Tokens.
r TOK1-bigint-with-an-upper-case-exponent '1E5n' "$RT"
r TOK2-repeated-regexp-flags '/a/gg' "$RT"
r TOK3-regexp-flag-outside-w '/a/$' "$RT"
r TOK4-template-tag-keeps-its-newline $'`A\nB``A\nB`' "$RT"
r TOK5-template-segment-is-a-number '`${await 1 1}`' "$RT"
# Statements the scope pass rejects, under the mangler (`$RM`) and the compressor (`$S0`).
r SCP1-let-then-var 'function f(){ let a; var a }' "$RM"
r SCP2-let-twice 'let x; let x;' "$RM"
r SCP3-let-twice-compressor 'function f(){ let a; let a }' "$S0"
r SCP4-function-then-let 'function f(){ function a(){} let a }' "$RM"
r SCP5-let-then-function-is-valid 'function f(){ let x; function x(){} g(x) }' "$RM"
r SCP6-let-then-function-compressed 'function f(){ let x = 1; function x(){} return x }' "$S0"
r SCP7-class-then-let 'function f(){ class a {} let a }' "$S0"
r SCP8-let-then-class-is-accepted 'function f(){ let a; class a {} g(a) }' "$RM"
r SCP9-catch-parameter-and-let 'try {} catch (a) { let a }' "$S0"
r SCP10-catch-pattern-and-const 'try {} catch ({a}) { const a = 1 }' "$RM"
r SCP11-arguments-as-a-let 'function f(){ const arguments = 1 }' "$S0"
r SCP12-arguments-as-an-arrow-let 'f = () => { const arguments = 1; return arguments }' "$S0"
r SCP13-var-in-a-block-and-let 'function f(){ { let a; var a } return a }' "$RM"
r SCP14-using-and-var 'using x = 1; var x = 2' "$S0"
r SCP15-strict-block-function-and-let '"use strict"; function f(){ { function a(){} let a } }' "$S0"
r SCP16-export-in-a-function 'function f(){ export var a }' "$RM"
r SCP17-export-in-a-block 'while (a) export var b' "$RM"
r SCP18-import-in-a-function 'function f(){ import a from "b" }' "$S0"
r SCP19-export-in-an-if-is-valid 'if (a) export var b' "$RM"
r SCP20-label-out-of-a-static-block 'a: class A { static { break a } }' "$S0"
r SCP21-export-error-comes-first 'function f(){ export var a; let a }' "$S0"
r SCP22-module-top-level-redeclaration 'let a; var a' "$MOD"
r SCP23-no-scope-pass-without-compress-and-mangle 'let a; let a' "$RT"
# Printer, valid input.
r PRT1-yield-in-a-compound-assignment 'function* g(){ a += yield; a = yield; a ||= yield b }' "$RT"
# parse.strict: no automatic semicolon, no trailing comma.
ST='{"compress":false,"mangle":false,"parse":{"strict":true}}'
r STR1-strict-no-asi $'a\nb' "$ST"
r STR2-strict-no-trailing-comma-in-an-array '[1,2,]' "$ST"
r STR3-strict-no-trailing-comma-in-an-object '({a:1,})' "$ST"
r STR4-strict-still-parses-valid-code 'function f(){return 1}if(a){b()}else{c();}' "$ST"
# An `@` value of `compress.global_defs` is parsed as an expression by the `Compressor` constructor: its error has no file.
GD='{"compress":{"global_defs":{"@alert":"debugger"}},"mangle":false}'
r GDF1-global-defs-statement-as-a-value 'alert(1)' "$GD"
r GDF2-global-defs-incomplete-expression 'alert(1)' '{"compress":{"global_defs":{"@alert":"1 +"}},"mangle":false}'
r GDF3-global-defs-reads-one-expression 'alert(1)' '{"compress":{"global_defs":{"@alert":"a b"}},"mangle":false}'
r GDF4-global-defs-error-after-a-parse-error 'alert(' "$GD"
echo "$same same, $diff differ"
