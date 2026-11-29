// Hand-written programs for tools/fuzz-errors.mjs, by class of early error. Most are invalid, some valid on
// purpose (the boundary is the interesting part). The oracle decides what is right; nothing here is an
// expectation. `contexts` wraps the context-sensitive ones in each place a keyword can change meaning.

const L = (s) => s.split("\n").filter((x) => x.length).map((x) => x.replaceAll("\u23ce", "\n"));

// Where a snippet can sit: the token meanings that change with the enclosing code.
export const contexts = [
    (x) => x,
    (x) => `"use strict"; ${x}`,
    (x) => `function f(){ ${x} }`,
    (x) => `function f(){ "use strict"; ${x} }`,
    (x) => `function* g(){ ${x} }`,
    (x) => `async function h(){ ${x} }`,
    (x) => `async function* ag(){ ${x} }`,
    (x) => `(async () => { ${x} })`,
    (x) => `() => { ${x} }`,
    (x) => `class C { m(){ ${x} } }`,
    (x) => `class C extends D { constructor(){ ${x} } }`,
    (x) => `class C { static { ${x} } }`,
    (x) => `class C { f = ${x.replace(/;\s*$/, "")} }`,
    (x) => `({ m(){ ${x} } })`,
    (x) => `({ get a(){ ${x} } })`,
    (x) => `{ ${x} }`,
    (x) => `if (a) ${x}`,
    (x) => `a: ${x}`,
    (x) => `for (;;) ${x}`,
    (x) => `switch (a) { case 1: ${x} }`,
    (x) => `try { ${x} } catch (e) {}`,
    (x) => `x = ${x.replace(/;\s*$/, "")}`,
    (x) => `f(${x.replace(/;\s*$/, "")})`,
    (x) => `\`\${${x.replace(/;\s*$/, "")}}\``,
];

const sensitive = L(`
yield
yield 1
yield* 1
yield⏎* 1
yield => 1
(yield) => 1
(a = yield) => 1
function yield(){}
var yield
var await
await
await 1
await => 1
(await) => 1
async (await) => 1
async await => 1
async (a = await 1) => 1
(a = await 1) => 1
function await(){}
async function await(){}
(async function await(){})
(function* yield(){})
function* g(yield){}
function* g(a = yield){}
async function f(a = await 1){}
async function f(await){}
async function* g(){ yield await 1 }
for await (a of b);
for await (a in b);
for await (;;);
for await (var a of b);
new.target
new.foo
new.target = 1
new . target
() => new.target
super.x
super()
super[x]
super
super?.x
arguments
arguments = 1
eval = 1
delete a
delete a.b
delete (a)
delete ((a))
delete a?.b
with (a) b
function f(a, a){}
(a, a) => 1
function f(a, [a]){}
function f(a, ...a){}
function f(a = 1, a){}
({ m(a, a){} })
({ m(a, a){ "use strict" } })
function f(eval){}
function f(arguments){}
function eval(){}
function arguments(){}
(function eval(){})
var eval
let eval
const arguments = 1
try {} catch (eval) {}
try {} catch (arguments) {}
[eval] = 1
({eval} = 1)
({a: eval} = 1)
({eval}) => 1
eval++
--arguments
let let
let [let] = a
const let = 1
var let
let
let⏎let
let⏎x
let [a] = b
let {a} = b
let a, b
let yield
var static
var implements
var interface
var package
var private
var protected
var public
static: 1
public: 1
010
08
09.5
01n
0_1
"\\01"
"\\1"
"\\8"
"\\08"
"\\0"
"\\00"
"\\1" + "use strict"
"use strict"
"\\u{110000}"
"\\u{}"
"\\xg"
\`\\01\`
\`\\1\`
\`\\0\`
\`\\00\`
\`\\08\`
\`\\u{110000}\`
\`\\xg\`
a\`\\xg\`
a\`\\01\`
a\`\\u{110000}\`
a?.b\`x\`
a?.\`x\`
a?.b.c\`x\`
a?.()\`x\`
a\`x\`?.b
class A{ #a; m(){ this.#a } }
this.#a
class A{ m(){ this.#a } }
class A{ #a; m(){ delete this.#a } }
class A{ #a; m(){ delete this?.#a } }
class A{ #a; m(){ delete (this.#a) } }
class A{ #a; m(){ #a in this } }
class A{ m(){ #a in this } }
class A{ #a; m(){ #a } }
class A{ #a; m(){ a?.#a } }
class A{ #a; m(){ this.#a = 1 } }
class A{ #a; m(){ this.#a++ } }
class A{ #a; m(){ [this.#a] = 1 } }
class A{ #a; m(){ ({a: this.#a} = 1) } }
class A{ #a; #a }
class A{ #a; static #a }
class A{ get #a(){} set #a(x){} }
class A{ get #a(){} get #a(){} }
class A{ static get #a(){} set #a(x){} }
class A{ #constructor }
class A{ #constructor(){} }
class A{ constructor(){} constructor(){} }
class A{ get constructor(){} }
class A{ set constructor(x){} }
class A{ *constructor(){} }
class A{ async constructor(){} }
class A{ async *constructor(){} }
class A{ static constructor(){} }
class A{ static prototype(){} }
class A{ static prototype }
class A{ static get prototype(){} }
class A{ static 'prototype'(){} }
class A{ static ['prototype'](){} }
class A{ constructor }
class A{ constructor = 1 }
class A{ 'constructor' = 1 }
class A{ 'constructor'(){} 'constructor'(){} }
class A{ ['constructor'](){} constructor(){} }
class A{ static constructor }
class A extends B{ constructor(){ super() } }
class A { constructor(){ super() } }
class A extends B{ m(){ super() } }
class A extends B{ m(){ super.x } }
class A { m(){ super.x } }
class A extends B{ x = super.y }
class A extends B{ x = super() }
class A extends B{ static { super.x } }
class A extends B{ static { super() } }
class A extends B{ x = () => super.y }
class A extends B{ constructor(){ () => super() } }
class A extends B{ constructor(){ function f(){ super() } } }
class A extends B{ constructor(){ function f(){ super.x } } }
class A extends B{ constructor(a = super()){} }
class A extends B{ m(a = super.x){} }
class A extends B{ get a(){ return super.a } }
class A extends B{ static m(){ super.m() } }
class A extends B{ static m(){ super() } }
class A extends B{ ['a'](){ super.a } }
class A extends B{ async m(){ super.a } }
class A extends B{ *m(){ super.a } }
class A extends B{ m(){ new super } }
class A extends B{ m(){ new super.x } }
class A extends B{ m(){ new super() } }
class A extends B{ m(){ super\`x\` } }
class A extends B{ m(){ super.x\`y\` } }
class A extends B{ m(){ delete super.x } }
class A extends B{ m(){ super.x = 1 } }
class A extends B{ m(){ super.x++ } }
class A extends B{ m(){ [super.x] = 1 } }
class A extends B{ m(){ super?.x } }
class A extends B{ m(){ super.x?.y } }
class A extends B{ m(){ super[x] } }
class A extends B{ m(){ super[] } }
class A extends B{ m(){ super.#x } }
class A { static { await } }
class A { static { await 1 } }
class A { static { var await } }
class A { static { await: 1 } }
class A { static { function await(){} } }
class A { static { return } }
class A { static { arguments } }
class A { static { yield } }
class A { static { (await) => 1 } }
class A { static { async function f(){ await 1 } } }
class A { static { () => await } }
class A { static { break } }
class A { static { a: { break a } } }
class A { static { super.x } }
class A { static {} static {} }
class A { static { var a; let a } }
class A { static { var a; var a } }
class A { static { let a; { var a } } }
class A { static async {} }
class A { static⏎{} }
class A { static; }
class A { static static }
class A { static static(){} }
class A { static = 1 }
class A { static⏎x }
class A { get⏎a(){} }
class A { get; a(){} }
class A { get = 1 }
class A { get(){} }
class A { set(){} }
class A { async(){} }
class A { async⏎a(){} }
class A { async = 1 }
class A { async; }
class A { *a(){} }
class A { * a(){} }
class A { *⏎a(){} }
class A { a⏎*b(){} }
class A { a = 1⏎*b(){} }
class A { a⏎b }
class A { a b }
class A { a = 1 b = 2 }
class A { a = 1; b = 2 }
class A { a = 1,b }
class A { a, b }
class A { a, }
class A { ; }
class A { ;; a ;; }
class A { 'a' }
class A { 1 }
class A { 1n }
class A { [a] }
class A { [a] = 1 }
class A { [a]⏎[b] }
class A { a = a⏎[b] }
class A { *a }
class A { *a = 1 }
class A { async a }
class A { async *a }
class A { get a }
class A { static get a }
class A { get a(x){} }
class A { set a(){} }
class A { set a(...x){} }
class A { set a(x, y){} }
class A { set a(x = 1){} }
class A { set a([x]){} }
class A { set a({x}){} }
class A { set a(x,){} }
class A { get a(){} get a(){} }
class A { static get a(x){} }
class A { static set a(){} }
class A { static set a(...x){} }
class A { get *a(){} }
class A { set *a(x){} }
class A { get async a(){} }
class A { async get a(){} }
class A { static async *[a](){} }
class A { static async static(){} }
class A { static static static(){} }
class A { m(...a, b){} }
class A { m(a, ...b,){} }
class A { m(...a = 1){} }
class A { m(a b){} }
class A { m(a,,b){} }
class A { m(,){} }
class A { m(a){ "use strict" } }
class A { m(a = 1){ "use strict" } }
class A { m(a,a){} }
class A { m(){ var a; let a } }
class A { m(a){ let a } }
class A { m(a){ var a } }
class A { m(){ yield } }
class A { m(){ var yield } }
class A { m(){ var let } }
class A { m(){ with (a); } }
class A { m(){ delete a } }
class A { m(){ 010 } }
class A { m(){ "\\01" } }
class A { m(){ eval = 1 } }
class A { m(){ arguments = 1 } }
class A { m(eval){} }
class A { eval(){} }
class A { static async *#p(){} }
class A { static #p = 1; static m(){ A.#p } }
class A extends B { #a; m(){ super.#a } }
class A extends (B, C) {}
class A extends B = C {}
class A extends B, C {}
class A extends async () => 1 {}
class A extends () => 1 {}
class A extends a? b : c {}
class A extends a ? b : c {}
class A extends a || b {}
class A extends a.b.c {}
class A extends a() {}
class A extends new a {}
class A extends new a() {}
class A extends class {} {}
class A extends function(){} {}
class A extends -a {}
class A extends !a {}
class A extends a++ {}
class A extends ++a {}
class A extends typeof a {}
class A extends await a {}
class A extends yield {}
class A extends {} {}
class A extends [] {}
class A extends 1 {}
class A extends "a" {}
class A extends \`a\` {}
class A extends /a/ {}
class A extends null {}
class A extends {
class A extends
class A extends {}
class extends A {}
class {}
class
class A
class A {
class A { m(){}
class A { m(){} } x
class A { m(){} }; x
class A { m(){} } }
(class {})
(class A extends B {})
(class A { static m(){} })
(class { })()
(class { })\`x\`
new class {}
new class {}()
new class { constructor(){ new.target } }
class A { constructor(){ new.target } }
class A { x = new.target }
class A { static { new.target } }
class A { m(a = new.target){} }
class A { x = () => new.target }
class A { x = function(){ new.target } }
class A { 'use strict'; }
`);

const arrows = L(`
(a) => 1
a => 1
() => 1
(a, b) => 1
(a, b,) => 1
(a,) => 1
(,) => 1
(,a) => 1
(a,,b) => 1
(a b) => 1
(a) ⏎=> 1
a ⏎=> 1
() ⏎=> 1
async a => 1
async (a) => 1
async () => 1
async a ⏎=> 1
async (a) ⏎=> 1
async ⏎(a) => 1
async ⏎a => 1
async⏎() => 1
async () ⏎=> 1
async (a, b) => 1
async (a,) => 1
async (,) => 1
async (a, ...b) => 1
async (...a) => 1
async (...a, b) => 1
async (...a,) => 1
async(a, ...b)
async(...a)
async(...a, b)
async(a,)
async(,)
async(a,,b)
async (a = 1) => 1
async ({a}) => 1
async ([a]) => 1
async ({a = 1}) => 1
async ([a = 1]) => 1
async ([a.b]) => 1
async ({a: b.c}) => 1
async (a.b) => 1
async (a + b) => 1
async ((a)) => 1
async ([(a)]) => 1
async ({a: (b)}) => 1
async (a, (b)) => 1
async function f(){ async (await) => 1 }
async function f(){ async (a = await 1) => 1 }
async function f(){ (a = await 1) => 1 }
async function f(){ (await 1) => 1 }
async function f(){ await => 1 }
function* g(){ (a = yield) => 1 }
function* g(){ (yield) => 1 }
function* g(){ yield => 1 }
([a.b]) => 1
([a.b] = 1) => 1
([a.b], c) => 1
(c, [a.b]) => 1
({a: b.c}) => 1
({a: b.c} = 1) => 1
({a: b.c}, c) => 1
([a]) => 1
([a] = 1) => 1
({a}) => 1
({a} = 1) => 1
({a = 1}) => 1
({a = 1}, b) => 1
([a = 1]) => 1
([a], b) => 1
([...a]) => 1
([...a, b]) => 1
([...a,]) => 1
({...a}) => 1
({...a, b}) => 1
({...a,}) => 1
({...a.b}) => 1
({...[a]}) => 1
({...{a}}) => 1
(...a) => 1
(...a, b) => 1
(...a,) => 1
(a, ...b) => 1
(a, ...b, c) => 1
(...[a]) => 1
(...{a}) => 1
(...a = 1) => 1
(a = 1, ...b) => 1
(...a.b) => 1
((a)) => 1
((a), b) => 1
(a, (b)) => 1
([(a)]) => 1
({a: (b)}) => 1
([(a.b)]) => 1
({a: (b.c)}) => 1
((a) = 1) => 1
(a.b) => 1
(a.b = 1) => 1
(a + b) => 1
(a, b + c) => 1
(a(), b) => 1
(1) => 1
("a") => 1
(a, 1) => 1
(a = 1 = 2) => 1
(a ? b : c) => 1
(a, b) = 1
((a, b)) => 1
(a) = 1
(a) += 1
[a] = 1
[a.b] = 1
([a.b]) = 1
[(a)] = 1
[(a.b)] = 1
[((a))] = 1
[([a])] = 1
[({a})] = 1
({a: (b)} = 1)
({a: (b.c)} = 1)
({a: ((b))} = 1)
({a: ([b])} = 1)
({a: ({b})} = 1)
({(a)} = 1)
({(a): b} = 1)
({a}) = 1
({a} += 1)
[a] += 1
[a] ||= 1
({a} &&= 1)
[...a, b] = 1
[...a,] = 1
[...a, ...b] = 1
[...a = 1] = 2
[...[a]] = 1
[...{a}] = 1
[...(a)] = 1
[...a.b] = 1
[...(a.b)] = 1
[...((a))] = 1
[a, ...b] = 1
[, ...a] = 1
[,] = 1
[,a] = 1
[a,,b] = 1
[a = 1] = 2
[a = 1 = 2] = 3
[1] = 2
["a"] = 2
[a + b] = 2
[a()] = 2
[new a] = 2
[this] = 1
[a ? b : c] = 1
[a, 1] = 2
[...1] = 2
({a: 1} = 2)
({a: 1 + 2} = 3)
({a: b = 1} = 2)
({a: b = 1 = 2} = 3)
({a = 1} = 2)
({a = 1 = 2} = 3)
({a, b} = 1)
({a, b: c} = 1)
({a: b, c} = 1)
({a, b,} = 1)
({a, ...b} = 1)
({a, ...b,} = 1)
({a, ...b, c} = 1)
({...a, b} = 1)
({...a, ...b} = 1)
({...a} = 1)
({...a.b} = 1)
({...(a)} = 1)
({...(a.b)} = 1)
({...((a))} = 1)
({...[a]} = 1)
({...{a}} = 1)
({...a = 1} = 2)
({...1} = 2)
({...a + b} = 2)
({...a, } = 1)
({a: {b}} = 1)
({a: [b]} = 1)
({a: {b} = 1} = 2)
({a: [b] = 1} = 2)
({[a]: b} = 1)
({[a]} = 1)
({[a]: b.c} = 1)
({1: a} = 1)
({"a": b} = 1)
({a(){}} = 1)
({get a(){}} = 1)
({async a(){}} = 1)
({a: function(){}} = 1)
({a: () => 1} = 1)
({a() {}}) => 1
({a: () => 1}) => 1
({get a(){}}) => 1
({a: 1}) => 1
({a: b + c}) => 1
({a: b.c}) => 1
({a: b.c = 1}) => 1
({a: b(), c}) => 1
({"a"}) => 1
({1}) => 1
({a.b}) => 1
({a: [b.c]}) => 1
({a: {b: c.d}}) => 1
({a: [b.c]} = 1)
({a: {b: c.d}} = 1)
({a: {b: (c)}} = 1)
({a: {b: (c.d)}} = 1)
({a: [(b)]} = 1)
([a, [b.c]]) => 1
([a, [b.c]] = 1)
([a, {b: c.d}] = 1)
([a, {b: c.d}]) => 1
(a, [b, [c.d]]) => 1
(a, {b: {c: d.e}}) => 1
[a, ...[b, ...c.d]] = 1
[a, ...[b, ...(c)]] = 1
[a, ...{b: c.d}] = 1
for ([a.b] of c);
for ({a: b.c} of d);
for ([a.b] in c);
for ({a: b.c} in d);
for ((a) of b);
for ((a.b) of c);
for ([(a)] of b);
for ([(a.b)] of c);
for (a.b of c);
for (a() of b);
for (a() in b);
for (1 of a);
for (1 in a);
for ("a" in a);
for (a + b in c);
for (a = 1 of b);
for (a = 1 in b);
for (a, b of c);
for (a, b in c);
for ([a, b] of c);
for ([a.b, c] of d);
for ({a} of b);
for ({a = 1} of b);
for ({a = 1} in b);
for ([a = 1] of b);
for (let [a] of b);
for (let [a.b] of c);
for (let {a} of b);
for (let {a: b.c} of d);
for (let a of b);
for (let a in b);
for (let a = 1 of b);
for (let a = 1 in b);
for (let a, b of c);
for (let a, b in c);
for (let of a);
for (let in a);
for (let.a of b);
for (let.a in b);
for (let[a] in b);
for (let[a] of b);
for (let⏎a of b);
for (let⏎[a] of b);
for (let;;);
for (let = 1;;);
for (let a;;);
for (let a = 1;;);
for (let [a] = 1;;);
for (let [a];;);
for (let {a};;);
for (let a, b;;);
for (let a = 1, b = 2;;);
for (let a, b = 2;;);
for (const a;;);
for (const a = 1;;);
for (const a of b);
for (const a in b);
for (const a = 1 of b);
for (const [a] of b);
for (const [a] = 1;;);
for (const [a];;);
for (var a;;);
for (var a = 1;;);
for (var a of b);
for (var a in b);
for (var a = 1 of b);
for (var a = 1 in b);
for (var a = 1, b of c);
for (var a, b of c);
for (var [a] of b);
for (var [a] = 1 of b);
for (var [a] = 1 in b);
for (var [a];;);
for (var {a};;);
for (var a = 1 in b, c);
for (var a in b, c);
for (var a of b, c);
for (a of b, c);
for (a in b, c);
for (a of b = c);
for (a of b => c);
for (a of async () => c);
for (a in b = c);
for (var a = (1 in b);;);
for (var a = 1 in b;;);
for (a = 1 in b;;);
for (a = (1 in b);;);
for (a in b in c);
for (a in b of c);
for (a of b of c);
for (a of b in c);
for (a of);
for (a in);
for (of a);
for (in a);
for (a of b c);
for (a of b;;);
for (;;a of b);
for (async of a);
for (async of => 1;;);
for (async of b);
for (async in b);
for (async.a of b);
for (async⏎of a);
for (async of⏎a);
for (async a of b);
for ((async) of b);
for ((async of) of b);
for (async () => 1 of b);
for (async () => 1;;);
for (x of async () => 1);
for (yield of a);
for (await of a);
for (using x of a);
for (using of a);
for (using in a);
for (using x in a);
for (using x = 1;;);
for (using⏎x of a);
for (using [a] of b);
for (using {a} of b);
for (using x, y of a);
for (using x of y, z);
for (await using x of a);
for await (using x of a);
for await (await using x of a);
using x = 1
using x
using x, y = 1
using [a] = 1
using {a} = 1
using⏎x = 1
using x⏎= 1
using = 1
using.a
using(a)
using
using in a
using of a
using instanceof a
await using x = 1
await using x
await using [a] = 1
await using⏎x = 1
await using
await using = 1
async function f(){ await using x = 1 }
async function f(){ await using x }
async function f(){ await using [a] = 1 }
async function f(){ await using {a} = 1 }
async function f(){ await using⏎x = 1 }
async function f(){ await⏎using x = 1 }
async function f(){ await using await = 1 }
async function f(){ await using yield = 1 }
async function f(){ using await = 1 }
async function f(){ using x = 1 }
async function f(){ for (await using x of a); }
async function f(){ for await (await using x of a); }
async function f(){ for await (using x of a); }
function f(){ using x = 1 }
function f(){ await using x = 1 }
function f(){ for (using x of a); }
function f(){ for (await using x of a); }
{ using x = 1 }
{ await using x = 1 }
switch (a) { case 1: using x = 1 }
switch (a) { case 1: await using x = 1 }
if (a) using x = 1
if (a) await using x = 1
a: using x = 1
for (;;) using x = 1
using x = 1, y = 2
using x = 1; using x = 2
using x = 1; let x = 2
using x = 1; var x = 2
using x = 1; function x(){}
using x = 1; class x {}
var using = 1
let using = 1
const using = 1
function using(){}
class using {}
(using) => 1
using => 1
async using => 1
async (using) => 1
a.using
({using})
({using: 1})
({using(){}})
using: 1
let using
var await
var using, await
`);

const syntax = L(`
if (a) else b
if (a);else;
if
if (
if (a
if (a)
if ()
else
else a
do a; while (b) c
do ; while (a)
do {} while (a) b
do;while(a)b
do a while (b)
do a; while b
do a; while (b
do a; while ()
do
while
while (a)
while ()
while (a) function f(){}
while (a) class A{}
while (a) let x
while (a) let⏎x
while (a) let [a] = b
while (a) const x = 1
while (a) async function f(){}
while (a) function* g(){}
while (a) a: function f(){}
while (a) a: b: c
if (a) function f(){}
if (a) function* f(){}
if (a) async function f(){}
if (a) class A{}
if (a) let x
if (a) let⏎x
if (a) let [x] = 1
if (a) const x = 1
if (a) a: function f(){}
if (a) a: b
if (a) b; else function f(){}
if (a) b; else class A {}
if (a) b; else let c
if (a) b; else let⏎c
if (a) b; else const c = 1
if (a) b; else a: function f(){}
if (a) {} else {} else {}
if (a) b else c
if (a) b⏎else c
if (a) {}⏎else c
if (a) b;; else c
for
for (
for (;;
for (;;)
for (;)
for (;;;)
for (a;b)
for (a;b;c;d)
for (a;;) ;
for (;a;) ;
for (;;a) ;
for (a b;;);
for (a,b;;);
for (a in b);
for (a in b, c);
for (a in b c);
for (var a;;);
for (var a, b;;);
for (var a = 1, b = 2;;);
for (var a = 1 in b);
for (var a, b in c);
for (var a = 1, b = 2 in c);
for (var a = 1 of b);
for (var a;;) function f(){}
for (;;) function f(){}
for (;;) class A{}
for (;;) let x
for (;;) let⏎x
for (;;) let [x] = 1
for (;;) const x = 1
for (;;) async function f(){}
for (;;) a: function f(){}
for (;;) a: b: c
for (a of b) function f(){}
for (a in b) function f(){}
for (a in b) a: function f(){}
for (a in b) class A{}
for (a in b) let x
for (a in b) let⏎x
for (a in b) let [x] = 1
with (a) b
with (a) function f(){}
with (a) class A{}
with (a) let x
with (a) let⏎x
with (a) let [x] = 1
with (a) a: function f(){}
with
with (
with (a
with (a)
with ()
a: b
a: a: b
a: b: a: c
a: { a: c }
a: { b: a: c }
a: function f(){ a: b }
a: function f(){ a: a: b }
a: () => { a: b }
a: (function(){ a: b })
a: { function f(){ a: b } }
a: class A { m(){ a: b } }
a: class A { static { a: b } }
a: class A { x = () => { a: b } }
a: class A { static { a: { break a } } }
a: class A { m(){ break a } }
a: class A { static { break a } }
a: { class A { static { break a } } }
a: { class A { m(){ break a } } }
a: { () => { break a } }
a: { function f(){ break a } }
a: { function f(){ a: break a } }
a: { b: break a }
a: { b: { break a } }
a: { b: { break b } }
a: { b: { continue a } }
a: while (1) { b: { continue a } }
a: while (1) { b: { continue b } }
a: while (1) { function f(){ continue a } }
a: while (1) { () => { continue a } }
a: while (1) continue a
a: while (1) break a
a: do break a; while (1)
a: do continue a; while (1)
a: for (;;) continue a
a: for (a in b) continue a
a: for (a of b) continue a
a: for (a of b) { break a }
a: b: for (;;) continue a
a: b: for (;;) continue b
a: b: while (1) continue a
a: { b: for (;;) continue a }
a: { for (;;) continue a }
a: { while (1) break a }
a: if (1) break a
a: if (1) { break a }
a: if (1) continue a
a: switch (1) { case 1: break a }
a: switch (1) { case 1: continue a }
a: switch (1) { case 1: while (1) continue a }
a: try { break a } finally {}
a: try { continue a } finally {}
a: try {} catch (e) { break a }
a: try {} finally { break a }
break
continue
break a
continue a
break;
continue;
break⏎a
continue⏎a
break a b
continue a b
break 1
continue 1
break a;
{ break }
{ continue }
if (1) break
if (1) continue
while (1) break
while (1) continue
while (1) { break }
while (1) { continue }
while (1) { function f(){ break } }
while (1) { function f(){ continue } }
while (1) { () => { break } }
while (1) { () => { continue } }
while (1) { class A { m(){ break } } }
while (1) { class A { static { break } } }
while (1) { class A { static { continue } } }
while (1) { (function(){ break }) }
while (1) { ({ m(){ break } }) }
do { break } while (1)
do { continue } while (1)
for (;;) break
for (;;) continue
for (a in b) break
for (a in b) continue
for (a of b) break
for (a of b) continue
switch (a) { case 1: break }
switch (a) { case 1: continue }
switch (a) { default: break }
switch (a) { default: continue }
switch (a) { case 1: while (1) continue }
switch (a) { case 1: function f(){ break } }
switch (a) { case 1: () => { break } }
switch (a) { case 1: if (1) break }
switch (a) { case 1: { break } }
switch (a) { case 1: a: break a }
switch (a) { case 1: a: break b }
switch (a) {}
switch (a) { }
switch (a) { case }
switch (a) { case 1 }
switch (a) { case 1: case 2: }
switch (a) { case 1: default: case 2: }
switch (a) { default: default: }
switch (a) { default }
switch (a) { default: }
switch (a) { x }
switch (a) { a: 1 }
switch (a) { case 1: let b; case 2: let b }
switch (a) { case 1: let b; case 2: var b }
switch (a) { case 1: var b; case 2: let b }
switch (a) { case 1: function b(){} case 2: function b(){} }
switch (a) { case 1: function b(){} case 2: let b }
switch (a) { case 1: let b; case 2: function b(){} }
switch (a) { case 1: class b{} case 2: let b }
switch (a) { case 1: let b; case 2: class b{} }
switch (a) { case 1: const b = 1; case 2: const b = 1 }
switch
switch (
switch (a
switch (a)
switch (a) {
switch () {}
switch (a) { case 1: } }
switch (a) { case 1:: }
switch (a) { case: }
switch (a) { case 1, 2: }
switch (a) { case 1 2: }
switch (a) { case a ? b : c: }
switch (a) { case a ? b : c }
switch (a) { case (a, b): }
switch (a) { case yield: }
switch (a) { case await: }
switch (a) { case () => 1: }
switch (a) { case () => 1 : }
switch (a) { case x => 1: }
switch (a) { case a ? () => 1 : 2: }
try {}
try {} catch {}
try {} catch (a) {}
try {} catch (a, b) {}
try {} catch ([a]) {}
try {} catch ({a}) {}
try {} catch (a = 1) {}
try {} catch ([a] = 1) {}
try {} catch (...a) {}
try {} catch (a.b) {}
try {} catch (1) {}
try {} catch () {}
try {} catch (a) { let a }
try {} catch (a) { var a }
try {} catch (a) { function a(){} }
try {} catch (a) { class a {} }
try {} catch (a) { const a = 1 }
try {} catch (a) { { let a } }
try {} catch (a) { { var a } }
try {} catch (a) { for (var a of b); }
try {} catch (a) { for (var a in b); }
try {} catch (a) { for (var a;;); }
try {} catch (a) { for (let a of b); }
try {} catch ([a]) { var a }
try {} catch ([a]) { let a }
try {} catch ({a}) { var a }
try {} catch ({a}) { let a }
try {} catch ([a, a]) {}
try {} catch ({a, b: a}) {}
try {} catch ([a], b) {}
try {} catch (a) { try {} catch (a) {} }
try {} catch (a) { try {} catch (a) { var a } }
try {} catch (a) { try {} catch (b) { var a } }
try {} catch (a) { try {} catch (b) { let a } }
try {} catch (eval) {}
try {} catch (arguments) {}
try {} catch (yield) {}
try {} catch (await) {}
try {} catch (let) {}
try {} catch (static) {}
try {} catch (enum) {}
try {} catch (if) {}
try {} finally
try {} finally {}
try {} catch
try {} catch (
try {} catch (a
try {} catch (a)
try {} finally {} catch (a) {}
try {} catch (a) {} finally {} finally {}
try {} catch (a) {} catch (b) {}
try
try {
try {}⏎catch (a) {}
try {}⏎finally {}
try a
try {} a
try {} catch (a) a
try {} finally a
throw
throw⏎a
throw a
throw a;
throw a b
throw ;
throw }
{ throw }
throw
debugger
debugger;
debugger x
debugger⏎x
debugger a
var
var a
var a b
var a,
var a, b
var a = 1, b = 2
var a = 1,, b
var a = ;
var a = b c
var = 1
var a = 1 = 2
var 1
var "a"
var a.b
var a()
var [a]
var {a}
var [a] = 1
var {a} = 1
var [a, b] = 1
var [a.b] = 1
var {a: b.c} = 1
var [(a)] = 1
var {a: (b)} = 1
var ([a]) = 1
var [...a] = 1
var [...a, b] = 1
var [...a,] = 1
var [...a = 1] = 2
var [...[a]] = 1
var [...{a}] = 1
var [a,,b] = 1
var [,] = 1
var [,a] = 1
var [a,] = 1
var [a = 1] = 2
var [a = 1 = 2] = 3
var [1] = 2
var {a, ...b} = 1
var {...a} = 1
var {...a, b} = 1
var {...a,} = 1
var {a, ...b,} = 1
var {...a, ...b} = 1
var {...[a]} = 1
var {...{a}} = 1
var {...a.b} = 1
var {...(a)} = 1
var {...a = 1} = 2
var {a = 1} = 2
var {a = 1 = 2} = 3
var {a: b = 1} = 2
var {a: {b}} = 1
var {a: [b]} = 1
var {[a]: b} = 1
var {[a]} = 1
var {"a": b} = 1
var {"a"} = 1
var {1: a} = 1
var {1} = 1
var {a b} = 1
var {a,, b} = 1
var {,} = 1
var {a,} = 1
var {a: } = 1
var {a() {}} = 1
var {get a(){}} = 1
var {async a(){}} = 1
var {a: function(){}} = 1
var {a: 1} = 1
var {a: b + c} = 1
var {a: b()} = 1
var {class: a} = 1
var {if: a} = 1
var {class} = 1
var {if} = 1
var {yield} = 1
var {await} = 1
var {let} = 1
var {static} = 1
var {async} = 1
var {of} = 1
var {eval} = 1
var {arguments} = 1
var {enum} = 1
var {this} = 1
var {null} = 1
var {true} = 1
var {a, a} = 1
var [a, a] = 1
var {a: a, b: a} = 1
var [a, [a]] = 1
var a, a
var a; var a
var a; let a
let a; var a
let a; let a
let a, a
let [a, a] = 1
let {a, a} = 1
let [a] = 1, [a] = 2
let a; { var a }
let a; { let a }
{ var a } let a
{ var a; let a }
{ let a; var a }
{ let a; let a }
{ let a; { var a } }
{ let a; { let a } }
{ let a } { let a }
var a; { let a }
var a; { var a }
function f(){ var a; let a }
function f(){ let a; var a }
function f(){ let a; let a }
function f(){ let a; { var a } }
function f(){ { var a } let a }
function f(a){ let a }
function f(a){ var a }
function f(a){ { let a } }
function f(a){ { var a } }
function f(a){ function a(){} }
function f(a){ class a {} }
function f(a){ const a = 1 }
function f([a]){ let a }
function f({a}){ let a }
function f(...a){ let a }
function f(a = 1){ let a }
function f(a){ { function a(){} } }
function f(){ let a; function a(){} }
function f(){ function a(){} let a }
function f(){ var a; function a(){} }
function f(){ function a(){} var a }
function f(){ function a(){} function a(){} }
function f(){ class a {} var a }
function f(){ var a; class a {} }
function f(){ class a {} let a }
function f(){ let a; class a {} }
function f(){ class a {} class a {} }
function f(){ class a {} function a(){} }
function f(){ function a(){} class a {} }
function f(){ const a = 1; function a(){} }
function f(){ function a(){} const a = 1 }
function f(){ "use strict"; function a(){} let a }
function f(){ "use strict"; let a; function a(){} }
function f(){ "use strict"; function a(){} var a }
function f(){ "use strict"; var a; function a(){} }
function f(){ "use strict"; function a(){} function a(){} }
function f(){ "use strict"; { function a(){} function a(){} } }
function f(){ { function a(){} function a(){} } }
function f(){ { function a(){} var a } }
function f(){ { var a; function a(){} } }
function f(){ { function a(){} let a } }
function f(){ { let a; function a(){} } }
function f(){ { function a(){} } let a }
function f(){ { function a(){} } var a }
function f(){ { function a(){} } function a(){} }
function f(){ let a; { function a(){} } }
function f(){ var a; { function a(){} } }
function f(){ function a(){} { function a(){} } }
function f(){ function a(){} { let a } }
function f(){ function a(){} { var a } }
function f(){ function a(){ var a; let a } }
function f(){ (function a(){ let a }) }
function f(){ (function a(){ var a; let a }) }
function f(){ (function a(a){ let a }) }
function f(){ (function a(){ function a(){} }) }
function f(){ (function a(){ class a {} }) }
function f(){ (class a { m(){ let a } }) }
function f(){ (class a { m(){ var a; let a } }) }
function f(){ (class a { a(){} }) }
function f(){ (class a { static a(){} }) }
function f(){ (class a { static { let a } }) }
function f(){ (class a { static { var a; let a } }) }
function f(){ (class a {}); let a }
function f(){ (class a {}); var a }
function f(){ (function a(){}); let a }
function f(){ (function a(){}); var a }
function f(){ class a { static { var a } } }
function f(){ class a { static { let a } } }
function f(){ class a { static { function a(){} } } }
function f(){ class a { m(){ let a } } }
function f(){ class a { m(a){ let a } } }
function f(){ class a { m(){ var a; let a } } }
function f(){ class a { m(){ class a {} } } }
function f(){ class a { m(){ class a {} let a } } }
function f(){ class a { m(){ let a; class a {} } } }
function f(){ class a { x = 1; static { let a } } }
function f(){ for (let a of b) { let a } }
function f(){ for (let a of b) { var a } }
function f(){ for (let a of b) { function a(){} } }
function f(){ for (let a of b) { class a {} } }
function f(){ for (let a of b) var a }
function f(){ for (let a of b) { { var a } } }
function f(){ for (let a in b) { let a } }
function f(){ for (let a in b) { var a } }
function f(){ for (let a;;) { let a } }
function f(){ for (let a;;) { var a } }
function f(){ for (let a;;) var a }
function f(){ for (let [a, a] of b); }
function f(){ for (let {a, b: a} of b); }
function f(){ for (let a, a;;); }
function f(){ for (var a, a;;); }
function f(){ for (var a of b) { let a } }
function f(){ for (var a of b) { var a } }
function f(){ for (var a of b) let a }
function f(){ for (const a of b) { const a = 1 } }
function f(){ for (let a of b) for (let a of c); }
function f(){ for (let a of b) for (var a of c); }
function f(){ for (var a of b) for (let a of c); }
function f(){ let a; for (let a of b); }
function f(){ let a; for (var a of b); }
function f(){ var a; for (let a of b); }
function f(){ for (var a of b); let a }
function f(){ for (let a of b); var a }
function f(){ for (var a;;); let a }
function f(){ for (var a in b); let a }
function f(){ let a; for (var a in b); }
function f(){ let a; for (var a;;); }
function f(){ let a; for (var a = 1 in b); }
function f(){ switch (a) { case 1: let b; var b } }
function f(){ switch (a) { case 1: var b; let b } }
function f(){ switch (a) { case 1: let b; function b(){} } }
function f(){ switch (a) { case 1: function b(){} let b } }
function f(){ switch (a) { case 1: let b; case 2: let b } }
function f(){ switch (a) { case 1: let b } let b }
function f(){ switch (a) { case 1: let b } var b }
function f(){ switch (a) { case 1: var b } let b }
function f(){ let b; switch (a) { case 1: var b } }
function f(){ let b; switch (a) { case 1: let b } }
function f(){ try { let a } catch (a) { let a } }
function f(){ try { let a } catch (a) { var a } }
function f(){ try { var a } catch (a) { var a } }
function f(){ try { var a } catch (a) { let b } let a }
function f(){ let a; try {} catch (a) {} }
function f(){ let a; try {} catch (a) { var a } }
function f(){ var a; try {} catch (a) { let a } }
function f(){ try {} catch ([a]) { var a } }
function f(){ try {} catch ({a}) { var a } }
function f(){ try {} catch (a) { for (var a of b); } }
function f(){ try {} catch (a) { for (var a in b); } }
function f(){ try {} catch (a) { for (var a;;); } }
function f(){ try {} catch (a) { var a = 1 } }
function f(){ try {} catch (a) { function a(){} } }
function f(){ try {} catch (a) { { function a(){} } } }
function f(){ try {} catch (a) { { var a } } }
function f(){ try {} catch (a) { { let a } } }
function f(){ try {} catch (a) { var a; let a } }
function f(){ try {} catch (a) { let a; var a } }
function f(){ try {} finally { let a } let a }
function f(){ try { let a } finally { let a } }
function f(){ try { var a } finally { let a } }
function f(){ try { let a } finally { var a } }
function f(){ label: { let a } let a }
function f(){ label: { var a } let a }
function f(){ label: { let a } var a }
function f(){ label: function a(){} let a }
function f(){ label: function a(){} var a }
function f(){ if (1) function a(){} let a }
function f(){ if (1) function a(){} var a }
function f(){ if (1) function a(){} function a(){} }
function f(){ if (1) function a(){} else function a(){} }
function f(){ if (1) function a(){} else function b(){} let a }
function f(){ let a; if (1) function a(){} }
function f(){ var a; if (1) function a(){} }
function f(){ let a; if (1) function a(){} else function a(){} }
function f(){ let a; { { function a(){} } } }
function f(){ let a; { { var a } } }
function f(){ { let a; { { var a } } } }
function f(){ { let a; { function f(){ var a } } } }
function f(){ { let a; { (() => { var a }) } } }
function f(){ { let a; (function(){ var a }) } }
function f(){ { let a; class C { m(){ var a } } } }
function f(){ { let a; class C { static { var a } } } }
function f(){ { let a; class C { x = function(){ var a } } } }
function f(){ { let a; ({ m(){ var a } }) } }
function f(){ { let a; ({ get m(){ var a } }) } }
function f(){ { let a; ({ set m(x){ var a } }) } }
function f(){ { let a; ({ m: function(){ var a } }) } }
function f(){ { let a; ({ m: () => { var a } }) } }
function f(){ { let a; ({ [function(){ var a }]: 1 }) } }
function f(){ { let a; ({ [(() => { var a })]: 1 }) } }
function f(){ { let a; for (var a of b); } }
function f(){ { let a; for (var a in b); } }
function f(){ { let a; for (var a;;); } }
function f(){ { let a; for (let a of b); } }
function f(){ { let a; try {} catch (a) {} } }
function f(){ { let a; try {} catch (b) { var a } } }
function f(){ { let a; switch (1) { case 1: var a } } }
function f(){ { let a; label: var a } }
function f(){ { let a; if (1) var a } }
function f(){ { let a; while (1) var a } }
function f(){ { let a; do var a; while (1) } }
function f(){ { let a; with (b) var a } }
function f(){ { let a; try { var a } finally {} } }
function f(){ { let a; try {} finally { var a } } }
function f(){ { let a; { function a(){} } } }
function f(){ { let a; { class a {} } } }
function f(){ { let a; { let a } } }
function f(){ { let a; { const a = 1 } } }
function f(){ { const a = 1; { var a } } }
function f(){ { class a {} { var a } } }
function f(){ { class a {} var a } }
function f(){ { function a(){} { var a } } }
function f(){ { function a(){} var a } }
function f(){ { var a; function a(){} } }
function f(){ { var a; class a {} } }
function f(){ { class a {} let a } }
function f(){ { let a; class a {} } }
function f(){ { class a {} const a = 1 } }
function f(){ { const a = 1; class a {} } }
function f(){ { class a {} function a(){} } }
function f(){ { function a(){} class a {} } }
function f(){ { class a {} class a {} } }
function f(){ { function a(){} function a(){} } }
function f(){ { function* a(){} function* a(){} } }
function f(){ { async function a(){} async function a(){} } }
function f(){ { function a(){} function* a(){} } }
function f(){ { function a(){} async function a(){} } }
function f(){ { function* a(){} function a(){} } }
function f(){ function a(){} function* a(){} }
function f(){ function* a(){} function* a(){} }
function f(){ async function a(){} async function a(){} }
function f(){ async function a(){} var a }
function f(){ async function a(){} let a }
function f(){ let a; async function a(){} }
function f(){ function* a(){} var a }
function f(){ function* a(){} let a }
function f(){ let a; function* a(){} }
function f(){ var a; function* a(){} }
function f(){ var a; async function a(){} }
function f(){ import a from 'b'; let a }
function f(){ import a from 'b'; var a }
function f(){ let a; import a from 'b' }
function f(){ var a; import a from 'b' }
import a from 'b'; let a
import a from 'b'; var a
import a from 'b'; function a(){}
import a from 'b'; class a {}
import a from 'b'; import a from 'c'
import a from 'b'; import {a} from 'c'
import a from 'b'; import {b as a} from 'c'
import a, {a} from 'b'
import {a, a} from 'b'
import {a, b as a} from 'b'
import * as a from 'b'; import * as a from 'c'
import * as a from 'b'; var a
import * as a from 'b'; let a
let a; import a from 'b'
var a; import a from 'b'
function a(){} import a from 'b'
class a {} import a from 'b'
export var a; let a
export let a; let a
export let a; var a
export var a; var a
export function a(){} let a
export function a(){} var a
export function a(){} function a(){}
export class a {} class a {}
export class a {} let a
export class a {} var a
export {a}; let a
export {a}; var a
let a; export {a}
var a; export {a}
export {a}; export {a}
export {a, a}
export {a as b, c as b}
export {a as b, b}
export {a as b}; export {c as b}
export {a as b}; export var b
export var b; export {a as b}
export {a as default}; export default 1
export default 1; export {a as default}
export default 1; export default 2
export default function a(){}; export default 2
export default class a {}; export default 2
export default function a(){}; export default function a(){}
export default function(){}; export default function(){}
export default function a(){} let a
export default function a(){} var a
export default class a {} let a
export default class a {} var a
export default function a(){} function a(){}
export default class a {} class a {}
export * as a from 'b'; export * as a from 'c'
export * as a from 'b'; export {c as a}
export * as a from 'b'; export var a
export * from 'a'; export * from 'a'
export * from 'a'; export * from 'b'
export * as default from 'a'; export default 1
`);

const exports_ = L(`
import a from 'b'
import {a} from 'b'
import * as a from 'b'
import 'b'
import a, {b} from 'c'
import a, * as b from 'c'
import {a as b} from 'c'
import {default as a} from 'b'
import {a as default} from 'b'
import {if as a} from 'b'
import {if} from 'b'
import {a as if} from 'b'
import {class as a} from 'b'
import {"s" as a} from 'b'
import {"s"} from 'b'
import {a as "s"} from 'b'
import {a,} from 'b'
import {,} from 'b'
import {} from 'b'
import {a,,} from 'b'
import {a b} from 'b'
import {a as} from 'b'
import {as} from 'b'
import {as as} from 'b'
import {as as as} from 'b'
import {as as as as} from 'b'
import {a as b as c} from 'b'
import {default} from 'b'
import {yield} from 'b'
import {await} from 'b'
import {let} from 'b'
import {static} from 'b'
import {async} from 'b'
import {of} from 'b'
import {eval} from 'b'
import {arguments} from 'b'
import {enum} from 'b'
import {this} from 'b'
import {null} from 'b'
import {a as yield} from 'b'
import {a as await} from 'b'
import {a as eval} from 'b'
import {a as arguments} from 'b'
import {a as let} from 'b'
import {a as static} from 'b'
import {a as enum} from 'b'
import {a as this} from 'b'
import {a as null} from 'b'
import yield from 'b'
import await from 'b'
import eval from 'b'
import arguments from 'b'
import let from 'b'
import static from 'b'
import enum from 'b'
import this from 'b'
import null from 'b'
import * as yield from 'b'
import * as await from 'b'
import * as eval from 'b'
import * as arguments from 'b'
import * as let from 'b'
import * as static from 'b'
import * as enum from 'b'
import * as this from 'b'
import * as null from 'b'
import * from 'b'
import * a from 'b'
import * as from 'b'
import * as a, {b} from 'c'
import {a}, b from 'c'
import {a}, {b} from 'c'
import a, from 'b'
import a b from 'c'
import a from
import a from 1
import a from b
import a from 'b' 'c'
import a from 'b' c
import a from 'b', c
import a from \`b\`
import a
import
import;
import {
import {a
import {a}
import {a} from
import * as a
import * as
import *
import 1
import 'a' 'b'
import 'a' b
import 'a', b
import 'a' from 'b'
import a from 'b'; import a from 'b'
import a from 'b'⏎import c from 'd'
import a from 'b' import c from 'd'
import a from 'b'; import {a as c} from 'd'
import a from 'b' with {type: 'json'}
import a from 'b' assert {type: 'json'}
import a from 'b' with {}
import a from 'b' with
import a from 'b' with {type: 1}
import a from 'b' with {type: 'json',}
import a from 'b' with {'type': 'json'}
import 'b' with {type: 'json'}
import {a} from 'b' with {type: 'json'}
import * as a from 'b' with {type: 'json'}
export {a} from 'b' with {type: 'json'}
export * from 'b' with {type: 'json'}
import source a from 'b'
import defer * as a from 'b'
import source from 'b'
import defer from 'b'
import source, {a} from 'b'
import source source from 'b'
import()
import(a)
import(a,)
import(a, b)
import(a, b,)
import(a, b, c)
import(...a)
import(a, ...b)
import(a b)
import(a,,)
import(
import(a
import(a,
import a()
new import(a)
new import(a)()
new (import(a))
new (import(a))()
import(a).then()
import(a)\`x\`
import(a)?.b
import(a)?.()
import?.(a)
import?.b
import.meta
import.meta.url
import.meta()
import.meta\`x\`
import.meta?.url
import.meta = 1
import.meta++
[import.meta] = 1
({a: import.meta} = 1)
delete import.meta
new import.meta
new import.meta()
new import.meta.url
import.foo
import.target
import.
import.meta.
import . meta
import⏎.meta
import.⏎meta
import.\\u006deta
import.me\\u0074a
import.source(a)
import.defer(a)
import.source
import.defer
import.source()
import.defer()
import.source(a, b)
import.source(...a)
import.source\`x\`
import = 1
import++
import.meta++
typeof import
typeof import(a)
typeof import.meta
void import(a)
await import(a)
async function f(){ await import(a) }
function f(){ import(a) }
function f(){ import.meta }
() => import.meta
() => import(a)
class A { m(){ import.meta } }
class A { static { import.meta } }
class A { x = import.meta }
class A { x = import(a) }
a = import.meta
a = import(a)
f(import.meta)
f(import(a))
export {a}
export {a as b}
export {a as default}
export {a as "s"}
export {"s" as a} from 'b'
export {"s"} from 'b'
export {"s"}
export {a as "s"} from 'b'
export {"s" as "t"} from 'b'
export {"s" as "t"}
export {"\\ud800"} from 'b'
export {"\\ud800" as a} from 'b'
export {a as "\\ud800"}
export {a as "\\ud800"} from 'b'
export {"\\ud800" as a}
export {"a\\ud800"} from 'b'
export {default} from 'b'
export {default as a} from 'b'
export {default}
export {default as a}
export {a as default} from 'b'
export * from 'a'
export * as a from 'b'
export * as default from 'b'
export * as "s" from 'b'
export * as "\\ud800" from 'b'
export * as if from 'b'
export * as class from 'b'
export * as yield from 'b'
export * as await from 'b'
export * as let from 'b'
export * as static from 'b'
export * as async from 'b'
export * as of from 'b'
export * as eval from 'b'
export * as arguments from 'b'
export * as enum from 'b'
export * as this from 'b'
export * as null from 'b'
export * as from 'b'
export * as a, {b} from 'c'
export * as a
export * as
export *
export * from
export * a from 'b'
export * as a b from 'c'
export * as a as b from 'c'
export * from 'a' 'b'
export * from 'a', b
export * from a
export * from 1
export * from \`a\`
export * from 'a'; export * from 'a'
export default 1
export default function(){}
export default function f(){}
export default function* (){}
export default function* g(){}
export default async function(){}
export default async function f(){}
export default async function* (){}
export default async function* g(){}
export default async () => 1
export default async a => 1
export default async
export default async;
export default async⏎function f(){}
export default async⏎() => 1
export default async()
export default async(1)
export default async(a, b)
export default async(a) => 1
export default async a
export default class {}
export default class A {}
export default class extends A {}
export default class A extends B {}
export default class A { static { } }
export default a, b
export default (a, b)
export default a = 1
export default a ? b : c
export default () => 1
export default a => 1
export default (a) => 1
export default function(){}()
export default (function(){})()
export default function f(){}()
export default class {}()
export default class A {}.a
export default (class {})()
export default {}
export default {a: 1}
export default []
export default [1]
export default \`x\`
export default /x/
export default 'x'
export default 1.5
export default -1
export default !a
export default typeof a
export default new A
export default new A()
export default this
export default null
export default true
export default undefined
export default yield
export default await
export default await 1
export default async function f(){}⏎(1)
export default function f(){}⏎(1)
export default class A {}⏎(1)
export default let
export default let x
export default let⏎x
export default let [a] = 1
export default var a
export default const a = 1
export default import(a)
export default import.meta
export default new.target
export default super.x
export default super()
export default arguments
export default eval
export default if
export default class
export default function
export default function(
export default function(){
export default function f
export default async function
export default
export default;
export default = 1
export default => 1
export default 1 2
export default 1; export default 2
export default 1⏎export default 2
export default function f(){} export default 1
export default a⏎export default b
export default a b
export default function f(){} b
export default function f(){}; b
export var a
export var a = 1
export var a, b
export var [a] = 1
export var {a} = 1
export var [a, b] = 1
export var a, [b] = 1
export var a;
export var
export var;
export var 1
export var a b
export var a,
export var a =
export let a
export let a = 1
export let [a] = 1
export let {a} = 1
export let
export let;
export let let
export let a, b
export const a = 1
export const a
export const [a] = 1
export const {a} = 1
export const
export const;
export const a = 1, b = 2
export const a = 1, b
export function f(){}
export function* g(){}
export async function f(){}
export async function* g(){}
export function(){}
export function* (){}
export async function(){}
export async function* (){}
export function f
export function f(
export function f(){
export function
export function f(){} export function f(){}
export class A {}
export class A extends B {}
export class {}
export class
export class A
export class A {
export class A { static {} }
export enum A {}
export interface A {}
export type A = B
export namespace A {}
export abstract class A {}
export declare var a
export async
export async;
export async function
export async function f
export async () => 1
export async a => 1
export async⏎function f(){}
export async⏎() => 1
export async()
export async(a)
export {a} from 'b'
export {a, b} from 'c'
export {a as b} from 'c'
export {a as b, c as d} from 'e'
export {a,} from 'b'
export {a,,} from 'b'
export {,} from 'b'
export {} from 'b'
export {}
export {a,}
export {,}
export {a,,}
export {a b}
export {a b} from 'c'
export {a as}
export {a as} from 'b'
export {as}
export {as} from 'b'
export {as as}
export {as as as}
export {as as as as}
export {a as b as c}
export {a as b as c} from 'd'
export {a} 'b'
export {a} from
export {a} from 1
export {a} from b
export {a} from 'b' 'c'
export {a} from 'b' c
export {a} from 'b', c
export {a} from 'b'; export {a} from 'b'
export {a} from 'b'; export {a}
export {a}; export {a}
export {a as b}; export {b}
export {a as b}; export {c as b}
export {a as b, c as b}
export {a as b, b}
export {if}
export {if} from 'a'
export {if as a}
export {if as a} from 'b'
export {a as if}
export {a as if} from 'b'
export {class}
export {class} from 'a'
export {class as a} from 'b'
export {a as class} from 'b'
export {yield}
export {yield} from 'a'
export {await}
export {await} from 'a'
export {let}
export {let} from 'a'
export {static}
export {static} from 'a'
export {async}
export {async} from 'a'
export {of}
export {of} from 'a'
export {eval}
export {eval} from 'a'
export {arguments}
export {arguments} from 'a'
export {enum}
export {enum} from 'a'
export {this}
export {this} from 'a'
export {null}
export {null} from 'a'
export {true}
export {true} from 'a'
export {a as yield}
export {a as await}
export {a as eval}
export {a as arguments}
export {a as let}
export {a as static}
export {a as enum}
export {a as this}
export {a as null}
export {a as true}
export {a as default, a as default}
export {a as default, b as default}
export {a as default} from 'b'; export default 1
export {a as default}; export default function(){}
export a
export
export;
export 1
export 'a'
export a = 1
export a, b
export (a)
export [a]
export {a}.b
export {a}\`x\`
export {a}()
export = 1
export => 1
export++
export.a
export⏎{a}
export {⏎a⏎}
export⏎var a
export⏎function f(){}
export⏎class A {}
export⏎default 1
export⏎* from 'a'
export {a}⏎from 'b'
export {a} from⏎'b'
export * as⏎a from 'b'
export * from⏎'b'
function f(){ export var a }
function f(){ export default 1 }
function f(){ export {a} }
function f(){ export * from 'a' }
function f(){ export function g(){} }
{ export var a }
{ export default 1 }
{ export {a} }
{ export * from 'a' }
{ export function g(){} }
if (a) export var b
if (a) export default 1
if (a) export {a}
if (a) export * from 'a'
if (a) import a from 'b'
if (a) import 'b'
if (a) import {a} from 'b'
a: export var b
a: export default 1
a: import a from 'b'
for (;;) export var a
for (;;) import a from 'b'
while (a) export var b
while (a) import a from 'b'
try { export var a } catch (e) {}
try { import a from 'b' } catch (e) {}
try {} catch (e) { export var a }
try {} catch (e) { import a from 'b' }
try {} finally { export var a }
try {} finally { import a from 'b' }
switch (a) { case 1: export var b }
switch (a) { case 1: import a from 'b' }
() => { export var a }
() => { import a from 'b' }
(function(){ export var a })
(function(){ import a from 'b' })
class A { m(){ export var a } }
class A { m(){ import a from 'b' } }
class A { static { export var a } }
class A { static { import a from 'b' } }
class A { x = () => { export var a } }
({ m(){ export var a } })
({ m(){ import a from 'b' } })
x = function(){ export var a }
x = function(){ import a from 'b' }
x = { m(){ export var a } }
export export var a
export import a from 'b'
export import 'b'
export import {a} from 'b'
export import a = b
import a = b
import a = require('b')
export = a
export as namespace a
export default export var a
export default import a from 'b'
export default export default 1
export var export
export var import
export var default
export let default
export const default = 1
export function default(){}
export class default {}
export var a, default
export {export}
export {import}
export {export} from 'a'
export {import} from 'a'
export {a as export}
export {a as import}
export {a as export} from 'b'
export {a as import} from 'b'
export {export as a} from 'b'
export {import as a} from 'b'
export {export as a}
export {import as a}
`);

const lexical = L(`
1_0
1__0
1_
_1
0_1
0x_1
0x1_
1_.5
1._5
1.5_
1e_5
1_e5
1e5_
1e+_5
1e_+5
1e+5_
0b1_0
0b_1
0b1_
0o7_7
0o_7
0o7_
0b2
0o8
0x
0xg
0b
0o
0B1
0O7
0X1
0xAbCdEf
0x1.5
0b1.5
0o7.5
0x1e5
0b1e5
0o7e5
0x1n
0b1n
0o7n
0x1_0n
0b1_0n
0o7_7n
1_0n
1__0n
1_n
0_0n
0_n
00n
01n
08n
09n
010n
0.5n
.5n
5.n
5.5n
1e5n
1e+5n
1E5n
1nn
1n.toString()
1.toString()
1..toString()
1 .toString()
1.5.toString()
0x1.toString()
0b1.toString()
0n.toString()
1n.5
1n5
1 n
1n_
1_0.5
1_0.5_0
1_0.5__0
1_0e1_0
1_0e+1_0
1_0e-1_0
1_0e-_10
1_0E1_0
.1_0
._1
.1_
.1__0
.1_0e1_0
0.0_1
0._1
0.1_
0_.1
00_1
0_8
0_08
08_1
08.5
08.5_1
08e1
08n
09.5
09e1
010
010.5
010e1
0_10
01_0
07_7
00
000
0e1
0e+1
0.e1
.0e1
0e
0e+
0e-
1e
1e+
1e-
1ee1
1e1e1
1e1.5
1.5.5
1.5e1.5
5..a
5...a
5. .a
0x1.a
0b1.a
0o1.a
1.a
1.e
1.e1
1.E1
1.e+1
.e1
.1.e1
0.e
a.1
a.1a
a.1e1
a?.1
a?.1:2
a?.5:2
a ?.5:2
a ? .5 : 2
a?.5
a?.a:2
a?.[0]
a?.(0)
a?.b
a?.b.c
a?.b?.c
a?.b[c]
a?.b(c)
a?.[b](c)
a?.(b)(c)
a?.b\`c\`
a?.\`c\`
a?.b = 1
a?.[b] = 1
a?.() = 1
a?.b++
++a?.b
a?.b--
--a?.b
a?.b += 1
a?.b ||= 1
[a?.b] = 1
({a: b?.c} = 1)
({a: b?.c}) => 1
[a?.b] => 1
for (a?.b of c);
for (a?.b in c);
delete a?.b
delete a?.b.c
delete a?.[b]
delete a?.()
new a?.b
new a?.b()
new a?.()
new a?.[b]
new a()?.b
new (a?.b)
new (a?.b)()
new (a?.())
new a.b?.c
new a.b?.()
new a\`b\`?.c
a?.b.c = 1
a?.b.c++
a?.b.c\`d\`
a.b?.c\`d\`
a.b?.c\`d\`.e
a?.b\`c\`.d
(a?.b)\`c\`
(a?.b).c\`d\`
(a?.b)\`c\`.d
(a?.())\`c\`
(a?.b) = 1
(a?.b)++
(a?.b).c = 1
(a?.b).c++
((a?.b)) = 1
[(a?.b)] = 1
({a: (b?.c)} = 1)
a?.b?.
a?.
a?.b?.c?.
a?
a?.?
a??.b
a ?? b
a ?? b ?? c
a ?? b || c
a || b ?? c
a ?? b && c
a && b ?? c
a ?? (b || c)
(a || b) ?? c
a ?? (b && c)
(a && b) ?? c
a ?? b ? c : d
a ? b ?? c : d
a ?? b = c
a ??= b
a ??= b ??= c
a ??= b || c
a ||= b ?? c
a ??= b ?? c
a ?? = b
a ? ? b
a ??? b
a ?? ?? b
a ?.. b
a ?. . b
a?. b
a ?. b
a ?.b
a?.⏎b
a⏎?.b
a?⏎.b
a ??⏎b
a⏎?? b
a **= 2
a ** 2
a ** -2
-a ** 2
(-a) ** 2
+a ** 2
!a ** 2
~a ** 2
typeof a ** 2
void a ** 2
delete a ** 2
++a ** 2
--a ** 2
a++ ** 2
a-- ** 2
(++a) ** 2
-(a) ** 2
-(a ** 2)
- a ** 2
a ** b ** c
a ** -b ** c
a ** (-b) ** c
(a ** b) ** c
a ** b * c
a * b ** c
-a * b ** c
a ** await b
async function f(){ await a ** 2 }
async function f(){ (await a) ** 2 }
async function f(){ await (a ** 2) }
async function f(){ a ** await b }
async function f(){ a ** -await b }
async function f(){ -await a ** 2 }
function* g(){ yield a ** 2 }
function* g(){ (yield a) ** 2 }
function* g(){ yield ** 2 }
function* g(){ a ** yield }
function* g(){ a ** yield b }
a **
** a
a ** ** b
a ***b
a ** = b
a * * b
a * *= b
a *= *b
a ** a ** a ** a
a++ + ++b
a+++b
a---b
a+ ++b
a++ +b
a - --b
a-- -b
a++b
a--b
a++⏎b
a⏎++b
a⏎--b
a⏎++⏎b
a++⏎++b
a++⏎--b
++⏎a
--⏎a
++a++
--a--
++a--
--a++
(a++)++
(a++)
++(a)
++(a.b)
++(a?.b)
++(a())
++a()
a()++
a.b()++
++a.b()
++this
this++
++null
null++
++1
1++
++"a"
"a"++
++\`a\`
\`a\`++
++/a/
/a/++
++[a]
[a]++
++{a}
({a})++
++(a, b)
(a, b)++
++(a = b)
(a = b)++
++(a ? b : c)
(a ? b : c)++
++function(){}
(function(){})++
++class {}
(class {})++
++new a
new a++
++new a()
new a()++
++new.target
new.target++
++super.x
super.x++
++import.meta
import.meta++
++a\`b\`
a\`b\`++
++a.b\`c\`
a.b\`c\`++
++(a)\`b\`
++a?.b
a?.b++
++(a?.b)
(a?.b)++
++async
async++
++await
await++
++yield
yield++
++let
let++
++static
static++
++eval
eval++
++arguments
arguments++
++undefined
undefined++
++NaN
NaN++
++Infinity
Infinity++
typeof a++
typeof ++a
void a++
void ++a
delete a++
delete ++a
-a++
-++a
+a++
+(+a)
+ +a
+ + a
+ ++a
- --a
- -a
--a
-- a
- - a
a - - b
a + + b
a - -b
a + +b
a-- - b
a - --b
a+ +b
a+ + +b
a+++ +b
a--- -b
!a
! a
!!a
!-a
!+a
!~a
!typeof a
~a
~~a
~-a
~+a
~!a
typeof
typeof a
typeof typeof a
typeof (a)
typeof (a, b)
typeof a, b
typeof a.b
typeof a()
typeof new a
typeof new a()
typeof function(){}
typeof class {}
typeof () => 1
typeof async () => 1
typeof a => 1
typeof async a => 1
void
void a
void 0
void (0)
void void a
void typeof a
void () => 1
void a => 1
delete
delete a
delete a.b
delete a[b]
delete (a.b)
delete ((a.b))
delete (a)
delete ((a))
delete (a, b)
delete a, b
delete a()
delete new a
delete this
delete 1
delete "a"
delete \`a\`
delete /a/
delete []
delete {}
delete function(){}
delete () => 1
delete class {}
delete a?.b
delete a.b?.c
delete (a?.b)
delete super.a
delete super[a]
delete this.a
delete this[a]
delete import.meta
delete new.target
delete new.target.a
delete await a
delete yield
delete void a
delete typeof a
delete delete a
delete delete a.b
delete --a
delete a++
delete a = 1
delete a ? b : c
delete a || b
delete a ** b
delete (a ** b)
delete \`a\`.b
delete a\`b\`
delete a.b\`c\`
delete a.#b
delete this.#b
delete a?.#b
delete this?.#b
delete (this.#b)
delete ((this.#b))
delete a.b.#c
new
new a
new a()
new a.b
new a.b()
new a[b]
new a[b]()
new a()()
new a()()()
new new a
new new a()
new new a()()
new (a)
new (a)()
new (a, b)
new (a, b)()
new (a b)
new (a b)()
new ()
new ()()
new () => 1
new ()=>1
new a => 1
new (a) => 1
new async () => 1
new async a => 1
new function(){}
new function(){}()
new function(){}.a
new class {}
new class {}()
new class {}.a
new (class {})
new (function(){})
new (() => 1)
new (async () => 1)
new (a => 1)
new a\`b\`
new a\`b\`()
new a.b\`c\`
new a.b\`c\`()
new (a\`b\`)
new (a\`b\`)()
new a()\`b\`
new a\`b\`\`c\`
new a?.b
new a?.()
new a?.[b]
new a.b?.c
new a?.b.c
new (a?.b)
new (a?.b)()
new (a?.())
new a()?.b
new a().b
new a().b()
new a()[b]
new a()\`b\`
new a⏎()
new⏎a
new a⏎.b
new a.⏎b
new⏎.target
new.⏎target
new⏎.⏎target
new.target
new.target.a
new.target()
new.target\`a\`
new.target?.a
new.target?.()
new.target++
++new.target
new.target = 1
new.target += 1
[new.target] = 1
({a: new.target} = 1)
for (new.target of a);
for (new.target in a);
delete new.target
new new.target
new new.target()
new new.target.a
new.target.a = 1
new.target.a++
new.target⏎.a
new.foo
new.targe
new.targett
new.Target
new.\\u0074arget
new.t\\u0061rget
new.\\u{74}arget
new.target.\\u0061
new . target
new\ttarget
new.
new.1
new.target.
new.target..a
new..target
new...target
new.target...a
function f(){ new.target }
function f(){ new.target.a }
function f(){ new.target() }
function f(){ new.target = 1 }
function f(){ new.target++ }
function f(){ [new.target] = 1 }
function f(){ for (new.target of a); }
function f(){ () => new.target }
function f(){ async () => new.target }
function f(){ function g(){ new.target } }
function f(){ class A { x = new.target } }
function f(){ class A { static { new.target } } }
function f(){ class A { [new.target]() {} } }
function f(){ class A { static [new.target] = 1 } }
function f(){ ({ [new.target]: 1 }) }
function f(){ ({ m(){ new.target } }) }
function f(){ ({ m: function(){ new.target } }) }
function f(){ ({ m: () => new.target }) }
function f(){ ({ get a(){ new.target } }) }
function f(a = new.target){}
function f(a = () => new.target){}
function f({a = new.target}){}
function f([a = new.target]){}
function f(){ with (a) new.target }
function f(){ eval(new.target) }
function f(){ new.target\`a\` }
function f(){ new new.target }
function f(){ new new.target() }
function f(){ typeof new.target }
function f(){ void new.target }
function f(){ delete new.target }
function f(){ !new.target }
function f(){ new.target ? 1 : 2 }
function f(){ new.target || 1 }
function f(){ new.target ?? 1 }
function f(){ new.target ** 2 }
function f(){ 2 ** new.target }
function f(){ new.target instanceof f }
function f(){ new.target in a }
function f(){ a in new.target }
function f(){ new.target, a }
function f(){ (new.target, a) }
function f(){ (new.target) }
function f(){ ((new.target)) }
function f(){ (new.target)() }
function f(){ (new.target).a }
function f(){ (new.target)\`a\` }
function f(){ new (new.target) }
function f(){ new (new.target)() }
function f(){ new (new.target).a }
function f(){ new (new.target.a) }
function f(){ new (new.target.a)() }
function f(){ new new.target.a }
function f(){ new new.target.a() }
function f(){ new.target.a.b }
function f(){ new.target.a() }
function f(){ new.target.a\`b\` }
function f(){ new.target.a?.b }
function f(){ new.target?.a.b }
function f(){ new.target?.a() }
function f(){ new.target?.() }
function f(){ new.target?.[a] }
function f(){ new.target?.\`a\` }
function f(){ new.target.a\`b\`?.c }
function f(){ new.target[a] }
function f(){ new.target[a]() }
function f(){ new.target[a]\`b\` }
function f(){ new.target[a]?.b }
function f(){ new.target[a] = 1 }
function f(){ new.target[a]++ }
function f(){ ++new.target[a] }
function f(){ delete new.target[a] }
function f(){ [new.target[a]] = 1 }
function f(){ ({a: new.target[a]} = 1) }
function f(){ for (new.target[a] of b); }
function f(){ for (new.target[a] in b); }
function f(){ typeof new.target[a] }
function f(){ void new.target[a] }
function f(){ !new.target[a] }
function f(){ new.target[a] ? 1 : 2 }
function f(){ new new.target[a] }
function f(){ new new.target[a]() }
/a/
/a/g
/a/gg
/a/x
/a/dgimsuvy
/a/uv
/a/gimsuy
/a/dgimsuy
/a/dgimsvy
/a/\\u0067
/a/g\\u0067
/a/\\u{67}
/a/g_
/a/g1
/a/gi$
/a/_
/a/$
/a/1
/a/é
/a/ g
/a/ ;
/a/⏎
/a/⏎.test
/a/.test
/a/g.test
/a/gg.test
/a/x.test
/a/+1
/a/ +1
/a/⏎x
/a/;x
/a/,x
/a/ x
/a/ in b
/a/in b
/a/instanceof b
/a/\\u0069n b
/(/
/)/
/[/
/]/
/[]/
/[^]/
/[/]/
/[\\]/]/
/[\\\\]/
/\\/
/\\/a/
/\\\\/
/\\//
/\\
/a\\
/a\\/
/a\\\\/
/a\\⏎/
/a⏎/
/a\r/
/a /
/a /
/a[⏎]/
/a[ ]/
/\\⏎/
/*/
/**/
/***/
/*a*/
/ /
/ a /
/=/
/=a/
/==/
/=/g
/=/=1
a /= 1
a /=1
a/=1
a / = 1
a/ =1
a /⏎= 1
a = /=/
a = /=a/
a = / =/
a = /=/g
a = /[/]/
a = /[/]\\//
a = /\\//
a = /a/ / 2
a = /a/ /2
a = 1 / 2 / 3
a = 1 /2/ 3
a = 1/2/3
a = b /c/ d
a = b⏎/c/ d
a = (b) /c/ d
a = b++ /c/ d
a = b-- /c/ d
a = [b] /c/ d
a = {} /c/ d
a = ({}) /c/ d
a = function(){} /c/ d
a = function(){}⏎/c/ d
function f(){} /c/ d
function f(){}⏎/c/ d
{} /c/ d
{}⏎/c/ d
if (a) /c/ d
if (a) /c/.test(d)
if (a) b; else /c/.test(d)
while (a) /c/.test(d)
for (;;) /c/.test(d)
do /c/.test(d); while (a)
do ; while (a) /c/.test(d)
do ; while (a)⏎/c/.test(d)
with (a) /c/.test(d)
a: /c/.test(d)
return /c/.test(d)
function f(){ return /c/.test(d) }
function f(){ return⏎/c/.test(d) }
function f(){ return /c/ }
function f(){ return / c / }
function f(){ return /=/ }
function f(){ return /=/.test(d) }
function f(){ return /=/g }
function f(){ throw /c/ }
function f(){ typeof /c/ }
function f(){ void /c/ }
function f(){ delete /c/ }
function f(){ yield /c/ }
function* g(){ yield /c/ }
function* g(){ yield /=/ }
function* g(){ yield⏎/c/ }
function* g(){ yield /c/g }
function* g(){ yield / c }
function* g(){ yield /= c }
async function f(){ await /c/ }
async function f(){ await /=/ }
async function f(){ await⏎/c/ }
function f(){ await /c/ }
function f(){ await / c }
function f(){ x = await / c }
function f(){ (await) / c }
function f(){ case /c/: }
switch (a) { case /c/: }
switch (a) { case /=/: }
switch (a) { case a /c/ d: }
a ? /c/ : /d/
a ? /=/ : /=/
a ? b /c/ d : e
a = b ? /c/ : /d/
a = [/c/, /d/]
a = [/=/, /=/]
a = {b: /c/, d: /e/}
a = {b: /=/, d: /=/}
a = (/c/)
a = (/=/)
a = !/c/
a = !/=/
a = -/c/
a = +/c/
a = ~/c/
a = typeof /c/
a = void /c/
a = a in /c/
a = a instanceof /c/
a = /c/ in a
a = /c/ instanceof a
a = a / /c/
a = a /= /c/
a = a /=/c/
a /= /c/
a /=/c/
a = /c/ / /d/
a = /c/ /= /d/
a = /c/.exec(d)
a = /c/⏎.exec(d)
a = /c/⏎/d/.exec(e)
a = /c/⏎/d/g.exec(e)
a = /c/.source / /d/.source
a = \`\${/c/}\`
a = \`\${/=/}\`
a = \`\${a /c/ d}\`
a = \`\${a}\` /c/ d
a = \`\${a}\`⏎/c/ d
a = \`\${a}\`⏎/c/g
a = \`\${a} / \${b}\`
a = \`\${a}\` / \`\${b}\`
a = \`/\${a}/\`
a = \`/\${/c/}/\`
a = \`/\${/=/}/\`
a = \`\${\`\${/c/}\`}\`
a = \`\${\`\${/=/}\`}\`
a = \`\${\`\${a /c/ d}\`}\`
a = x\`/\${/c/}/\`
a = x\`/\${/=/}/\`
a = x\`\${a /c/ d}\`
a = x\`\${a}\` /c/ d
a = x\`\${a}\`⏎/c/ d
a = x\`\${a}\`⏎/c/g
a = 1⏎/c/ d
a = 1⏎/c/g
a = ++b⏎/c/ d
a = ++b⏎/c/g
a = b++⏎/c/ d
a = b++⏎/c/g
a = b--⏎/c/g
a = b⏎++⏎/c/g
a = b⏎++c⏎/d/g
a = b⏎--c⏎/d/g
a = (b⏎++c⏎/d/g)
a = [b⏎++c⏎/d/g]
a = {b⏎++c⏎/d/g}
x = {} / 1
x = {} / 1 / 2
x = {}⏎/ 1 / 2
x = {}⏎/ 1 /g
{}⏎/ 1 /g
{}⏎/ 1 / 2
{} / 1 /g
{} / 1 / 2
{}⏎/1/g
{}/1/g
{}/1/
{}/=/
{} /=/
{}⏎/=/
{}⏎/=/g
function f(){}⏎/=/g
function f(){} /=/g
function f(){}/=/g
function f(){}/1/g
if (a) {}⏎/1/g
if (a) {} /1/g
if (a) {}/1/g
if (a) {}/=/g
if (a) {} else {}/=/g
if (a) {} else {}⏎/=/g
try {} catch (e) {}⏎/=/g
try {} catch (e) {}/=/g
try {} finally {}⏎/=/g
try {} finally {}/=/g
for (;;) {}⏎/=/g
for (;;) {}/=/g
while (a) {}⏎/=/g
while (a) {}/=/g
switch (a) {}⏎/=/g
switch (a) {}/=/g
do {} while (a)⏎/=/g
do {} while (a)/=/g
do {} while (a) /=/g
do {} while (a); /=/g
class A {}⏎/=/g
class A {}/=/g
class A {} /=/g
class A {} /1/g
class A {}⏎/1/g
class A {}/1/g
(class A {})/1/g
(class A {})⏎/1/g
(class A {}) /1/g
(class A {}) /=/g
(function(){})/1/g
(function(){})⏎/1/g
(function(){}) /1/g
(function(){}) /=/g
(function(){}) / 1 /g
(function(){}) / 1 / 2
a⏎/1/g
a/1/g
a /1/g
a /=/g
a⏎/=/g
a/=/g
a /= /g
a⏎/= /g
a/= /g
a⏎/ /g
a / /g
a/ /g
a/ / /g
a⏎/ / /g
a⏎/ / / /g
a⏎/ / / / /g
a / / / / /g
a / / / /g
a / / /g
a / /
a / /⏎
a / /;
a / / /;
a / /=/;
a / /=/
a / /=/g
a / /=/g;
a /= /=/
a /= /=/g
a /= /= /g
a /=/=/g
a /=/=/
a /=/=
a /=/
a /=
a /=
a /=⏎
a /=;
a /= ;
a /=,
a /= ,
a /=)
a /= )
a /=]
a /= ]
a /=}
a /= }
a /=:
a /= :
a /=?
a /= ?
a /==
a /= =
a /===
a /= ==
a /==⏎
a /=/=
a /=/==
a /=/===
a /=/=/
a /=/=/g
a /=/==/g
a /=/===/g
`);

const strings = L(`
'abc
"abc
'abc\\
"abc\\
'abc\\⏎'
"abc\\⏎"
'abc\\\r⏎'
"abc\\\r⏎"
'abc\\\r'
"abc\\\r"
'abc\\ '
"abc\\ "
'abc\\ '
"abc\\ "
'abc⏎'
"abc⏎"
'abc\r'
"abc\r"
'abc\r⏎'
"abc\r⏎"
'abc '
"abc "
'abc '
"abc "
'\\u{110000}'
'\\u{10FFFF}'
'\\u{FFFFFFFF}'
'\\u{}'
'\\u{'
'\\u{1'
'\\u{1}'
'\\u{1g}'
'\\u{g}'
'\\u{ 1}'
'\\u{1 }'
'\\u{0000000000000000041}'
'\\u{00000000000000000000000000000000000000000000000000000000000041}'
'\\u'
'\\u1'
'\\u12'
'\\u123'
'\\u1234'
'\\u12345'
'\\u123g'
'\\ug123'
'\\u00g0'
'\\u 123'
'\\x'
'\\x1'
'\\x12'
'\\x123'
'\\xg'
'\\x1g'
'\\xg1'
'\\x 1'
'\\ud800'
'\\udc00'
'\\ud800\\udc00'
'\\udc00\\ud800'
'\\ud800\\u0041'
'\\u{d800}'
'\\u{dc00}'
'\\u{d800}\\u{dc00}'
'\\0'
'\\00'
'\\000'
'\\0000'
'\\01'
'\\07'
'\\08'
'\\09'
'\\1'
'\\7'
'\\8'
'\\9'
'\\10'
'\\18'
'\\377'
'\\400'
'\\777'
'\\a'
'\\b'
'\\c'
'\\d'
'\\e'
'\\f'
'\\g'
'\\n'
'\\r'
'\\t'
'\\v'
'\\z'
'\\é'
'\\\\'
'\\''
'\\"'
'\\\`'
'\\$'
'\\{'
'\\/'
'\u0000'
'\u0001'
'\u007f'
'\u0080'
' '
'﻿'
'￾'
'￿'
'\ud800'
'\udc00'
'é'
'😀'
"use strict"
'use strict'
"use strict";
'use strict';
"use strict"⏎
"use  strict"
"use strict "
" use strict"
"use\\x20strict"
"use\\u0020strict"
"use\\040strict"
"use\\ strict"
"use\\⏎strict"
"use strict\\n"
"use strict" + 1
("use strict")
("use strict");
"use strict".length
"use strict"[0]
"use strict"⏎+ 1
"use strict"⏎.length
"use strict"⏎[0]
"use strict"⏎(1)
"use strict"⏎\`a\`
"use strict" ? 1 : 2
"use strict", 1
1, "use strict"
"use strict" in a
"use strict" = 1
"use strict"++
++"use strict"
typeof "use strict"
void "use strict"
!"use strict"
-"use strict"
"use strict"; "use strict"
"use strict"; 'use strict'
"use strict"; "use asm"
"use asm"; "use strict"
"a"; "use strict"
"a"; "b"; "use strict"
"\\01"; "use strict"
"use strict"; "\\01"
"use strict"; "\\08"
"use strict"; "\\8"
"use strict"; "\\0"
"use strict"; "\\00"
"use strict"; '\\01'
"use strict"; 010
"use strict"; 08
"use strict"; 09.5
"use strict"; 01n
"use strict"; 0_1
"use strict"; 00
"use strict"; 0.5
"use strict"; 0e1
"use strict"; 0
"use strict"; 00.5
"use strict"; 01.5
"use strict"; 01e1
"use strict"; 08e1
"use strict"; 0x01
"use strict"; 0b01
"use strict"; 0o01
"use strict"; \`\\01\`
"use strict"; \`\\0\`
"use strict"; \`\\08\`
"use strict"; a\`\\01\`
"use strict"; a\`\\0\`
"use strict"; a\`\\08\`
"use strict"; "\\u{110000}"
"use strict"; "\\xg"
"use strict"; "\\ug"
"use strict"; with (a) b
"use strict"; delete a
"use strict"; delete a.b
"use strict"; delete (a)
"use strict"; delete ((a))
"use strict"; delete (a, b)
"use strict"; delete a?.b
"use strict"; delete a, b
"use strict"; delete this
"use strict"; delete 1
"use strict"; var eval
"use strict"; var arguments
"use strict"; var yield
"use strict"; var let
"use strict"; var static
"use strict"; var implements
"use strict"; var interface
"use strict"; var package
"use strict"; var private
"use strict"; var protected
"use strict"; var public
"use strict"; var await
"use strict"; var async
"use strict"; var of
"use strict"; var get
"use strict"; var set
"use strict"; eval = 1
"use strict"; arguments = 1
"use strict"; eval++
"use strict"; arguments++
"use strict"; ++eval
"use strict"; ++arguments
"use strict"; eval += 1
"use strict"; arguments += 1
"use strict"; [eval] = 1
"use strict"; [arguments] = 1
"use strict"; ({eval} = 1)
"use strict"; ({arguments} = 1)
"use strict"; ({a: eval} = 1)
"use strict"; ({a: arguments} = 1)
"use strict"; ({eval = 1} = 1)
"use strict"; ({arguments = 1} = 1)
"use strict"; [eval = 1] = 1
"use strict"; [arguments = 1] = 1
"use strict"; [...eval] = 1
"use strict"; [...arguments] = 1
"use strict"; ({...eval} = 1)
"use strict"; ({...arguments} = 1)
"use strict"; for (eval of a);
"use strict"; for (arguments of a);
"use strict"; for (eval in a);
"use strict"; for (arguments in a);
"use strict"; for (var eval of a);
"use strict"; for (var arguments of a);
"use strict"; for (let eval of a);
"use strict"; (eval) = 1
"use strict"; (arguments) = 1
"use strict"; (eval)++
"use strict"; (arguments)++
"use strict"; [(eval)] = 1
"use strict"; [(arguments)] = 1
"use strict"; ({a: (eval)} = 1)
"use strict"; ({a: (arguments)} = 1)
"use strict"; function eval(){}
"use strict"; function arguments(){}
"use strict"; (function eval(){})
"use strict"; (function arguments(){})
"use strict"; class eval {}
"use strict"; class arguments {}
"use strict"; (class eval {})
"use strict"; (class arguments {})
"use strict"; function f(eval){}
"use strict"; function f(arguments){}
"use strict"; function f(a, eval){}
"use strict"; function f(a, arguments){}
"use strict"; function f([eval]){}
"use strict"; function f({eval}){}
"use strict"; function f(...eval){}
"use strict"; function f(eval = 1){}
"use strict"; (eval) => 1
"use strict"; (arguments) => 1
"use strict"; eval => 1
"use strict"; arguments => 1
"use strict"; ([eval]) => 1
"use strict"; ({eval}) => 1
"use strict"; (...eval) => 1
"use strict"; (eval = 1) => 1
"use strict"; async (eval) => 1
"use strict"; async eval => 1
"use strict"; ({m(eval){}})
"use strict"; ({set a(eval){}})
"use strict"; ({eval(){}})
"use strict"; ({eval: 1})
"use strict"; ({eval})
"use strict"; a.eval
"use strict"; a.eval = 1
"use strict"; a.arguments = 1
"use strict"; try {} catch (eval) {}
"use strict"; try {} catch (arguments) {}
"use strict"; try {} catch ([eval]) {}
"use strict"; try {} catch ({eval}) {}
"use strict"; function f(a, a){}
"use strict"; function f(a, a = 1){}
"use strict"; function f(a, [a]){}
"use strict"; function f(a, {a}){}
"use strict"; function f(a, ...a){}
"use strict"; (a, a) => 1
"use strict"; ({m(a, a){}})
"use strict"; ({set a(b){}, m(a, a){}})
"use strict"; (function(a, a){})
"use strict"; (function*(a, a){})
"use strict"; (async function(a, a){})
"use strict"; async function f(a, a){}
"use strict"; function* g(a, a){}
"use strict"; class A { m(a, a){} }
"use strict"; class A { constructor(a, a){} }
"use strict"; class A { static m(a, a){} }
"use strict"; class A { get a(){} set a(b){} }
"use strict"; if (a) function f(){}
"use strict"; if (a) function f(){} else function g(){}
"use strict"; while (a) function f(){}
"use strict"; for (;;) function f(){}
"use strict"; a: function f(){}
"use strict"; { function f(){} function f(){} }
"use strict"; { function f(){} var f }
"use strict"; { var f; function f(){} }
"use strict"; function f(){ with (a) b }
"use strict"; function f(){ "use strict"; with (a) b }
"use strict"; function f(){ var yield }
"use strict"; function f(yield){}
"use strict"; function yield(){}
"use strict"; (function yield(){})
"use strict"; yield: 1
"use strict"; yield = 1
"use strict"; yield++
"use strict"; yield
"use strict"; yield => 1
"use strict"; (yield) => 1
"use strict"; let: 1
"use strict"; let = 1
"use strict"; let
"use strict"; let⏎let
"use strict"; let => 1
"use strict"; static: 1
"use strict"; static = 1
"use strict"; static
"use strict"; static => 1
"use strict"; implements: 1
"use strict"; implements = 1
"use strict"; implements
"use strict"; interface: 1
"use strict"; package: 1
"use strict"; private: 1
"use strict"; protected: 1
"use strict"; public: 1
"use strict"; ({yield})
"use strict"; ({yield: 1})
"use strict"; ({let})
"use strict"; ({static})
"use strict"; ({implements})
"use strict"; ({yield} = 1)
"use strict"; ({let} = 1)
"use strict"; ({static} = 1)
"use strict"; ({implements} = 1)
"use strict"; ({yield}) => 1
"use strict"; ({let}) => 1
"use strict"; ({static}) => 1
"use strict"; ({implements}) => 1
"use strict"; a.yield
"use strict"; a.let
"use strict"; a.static
"use strict"; a.implements
"use strict"; a.yield = 1
"use strict"; a.let = 1
"use strict"; ({yield(){}})
"use strict"; ({let(){}})
"use strict"; ({static(){}})
"use strict"; ({implements(){}})
"use strict"; class yield {}
"use strict"; class let {}
"use strict"; class static {}
"use strict"; class implements {}
"use strict"; (class yield {})
"use strict"; (class let {})
"use strict"; (class static {})
"use strict"; (class implements {})
"use strict"; class A { yield(){} }
"use strict"; class A { let(){} }
"use strict"; class A { static(){} }
"use strict"; class A { implements(){} }
"use strict"; class A { yield }
"use strict"; class A { let }
"use strict"; class A { static }
"use strict"; class A { implements }
"use strict"; class A { static static }
"use strict"; class A { static yield }
"use strict"; class A { static let }
"use strict"; class A { static implements }
"use strict"; label: while (1) break label
"use strict"; function f(){ return this }
"use strict"; this
"use strict"; function f(){ "use strict" }
"use strict"; function f(){ "use strict"; function g(){ with (a); } }
function f(){ "use strict"; with (a); }
function f(){ "use strict"; 010 }
function f(){ "use strict"; "\\01" }
function f(){ "\\01"; "use strict" }
function f(){ "\\01"; "use strict"; }
function f(){ 010; "use strict" }
function f(){ "use strict"; var a = function(){ with (b); } }
function f(){ "use strict"; var a = () => { with (b); } }
function f(){ "use strict"; class A { m(){ with (b); } } }
function f(){ "use strict"; ({ m(){ with (b); } }) }
function f(){ "use strict"; ({ get a(){ with (b); } }) }
function f(){ "use strict"; ({ set a(x){ with (b); } }) }
function f(){ "use strict"; ({ a: function(){ with (b); } }) }
function f(){ "use strict"; ({ a: () => { with (b); } }) }
function f(){ "use strict"; eval("with (b);") }
function f(){ "use strict" } with (a);
function f(){ "use strict" }; with (a);
function f(){ "use strict" }⏎with (a);
function f(a = 1){ "use strict" }
function f({a}){ "use strict" }
function f([a]){ "use strict" }
function f(...a){ "use strict" }
function f(a, b = 1){ "use strict" }
function f(a, {b}){ "use strict" }
function f(a, [b]){ "use strict" }
function f(a, ...b){ "use strict" }
function f(a, b){ "use strict" }
function f(a){ "use strict" }
function f(){ "use strict" }
(function(a = 1){ "use strict" })
(function({a}){ "use strict" })
(function([a]){ "use strict" })
(function(...a){ "use strict" })
(function*(a = 1){ "use strict" })
(async function(a = 1){ "use strict" })
(a = 1) => { "use strict" }
({a}) => { "use strict" }
([a]) => { "use strict" }
(...a) => { "use strict" }
(a, b = 1) => { "use strict" }
async (a = 1) => { "use strict" }
async ({a}) => { "use strict" }
async ([a]) => { "use strict" }
async (...a) => { "use strict" }
({ m(a = 1){ "use strict" } })
({ m({a}){ "use strict" } })
({ m([a]){ "use strict" } })
({ m(...a){ "use strict" } })
({ set a([b]){ "use strict" } })
({ set a({b}){ "use strict" } })
({ set a(b = 1){ "use strict" } })
({ set a(...b){ "use strict" } })
class A { m(a = 1){ "use strict" } }
class A { m({a}){ "use strict" } }
class A { m([a]){ "use strict" } }
class A { m(...a){ "use strict" } }
class A { constructor(a = 1){ "use strict" } }
class A { static m(a = 1){ "use strict" } }
class A { set a([b]){ "use strict" } }
class A { set a({b}){ "use strict" } }
class A { set a(b = 1){ "use strict" } }
class A { set a(...b){ "use strict" } }
function eval(){ "use strict" }
function arguments(){ "use strict" }
(function eval(){ "use strict" })
(function arguments(){ "use strict" })
function f(eval){ "use strict" }
function f(arguments){ "use strict" }
function f(a, eval){ "use strict" }
function f(a, arguments){ "use strict" }
function f(a, a){ "use strict" }
function f(a, a = 1){ "use strict" }
function f(a, [a]){ "use strict" }
(function(a, a){ "use strict" })
((a, a) => { "use strict" })
({ m(a, a){ "use strict" } })
class A { m(a, a){ "use strict" } }
function yield(){ "use strict" }
(function yield(){ "use strict" })
function f(yield){ "use strict" }
function f(a, yield){ "use strict" }
function let(){ "use strict" }
(function let(){ "use strict" })
function f(let){ "use strict" }
function static(){ "use strict" }
(function static(){ "use strict" })
function f(static){ "use strict" }
function implements(){ "use strict" }
(function implements(){ "use strict" })
function f(implements){ "use strict" }
function f(package){ "use strict" }
function f(interface){ "use strict" }
function f(private){ "use strict" }
function f(protected){ "use strict" }
function f(public){ "use strict" }
function f(await){ "use strict" }
function f(async){ "use strict" }
function f(of){ "use strict" }
function f(get){ "use strict" }
function f(set){ "use strict" }
function f(arguments, arguments){}
function f(eval, eval){}
function f(a, a, a){}
function f(a, b, a){}
function f(a, ...a){}
function f([a, a]){}
function f({a, b: a}){}
function f([a], [a]){}
function f({a}, {a}){}
function f(a, [b, a]){}
function f(a, {b: a}){}
function f(a = 1, a = 2){}
function f(a, a = 2){}
function f(a = 1, a){}
function f(...a, a){}
function f(a, ...a,){}
(a, a) => 1
(a, b, a) => 1
([a], a) => 1
({a}, a) => 1
(a, [a]) => 1
(a, {a}) => 1
(a, ...a) => 1
(a = 1, a) => 1
(a, a = 1) => 1
([a, a]) => 1
({a, b: a}) => 1
async (a, a) => 1
async ([a, a]) => 1
async ({a, b: a}) => 1
async (a, ...a) => 1
async (a = 1, a) => 1
({ m(a, a){} })
({ m(a, b, a){} })
({ m([a], a){} })
({ m({a}, a){} })
({ m(a, ...a){} })
({ m(a = 1, a){} })
({ m([a, a]){} })
({ m({a, b: a}){} })
({ *m(a, a){} })
({ async m(a, a){} })
({ async *m(a, a){} })
({ get a(){}, set a(b){} })
({ set a(b){}, set a(b){} })
({ set a(a, a){} })
class A { m(a, a){} }
class A { *m(a, a){} }
class A { async m(a, a){} }
class A { async *m(a, a){} }
class A { static m(a, a){} }
class A { constructor(a, a){} }
(function(a, a){})
(function(a, b, a){})
(function([a], a){})
(function({a}, a){})
(function(a, ...a){})
(function(a = 1, a){})
(function([a, a]){})
(function({a, b: a}){})
(function*(a, a){})
(async function(a, a){})
(async function*(a, a){})
function* g(a, a){}
async function f(a, a){}
async function* g(a, a){}
function f(a, a){ "use strict" }
function f(a, a){ "use asm" }
function f(a, a){ "ngInject" }
function f(a, a){ "use strict"; }
function f(a, a){ 'use strict' }
function f(a, a){ ("use strict") }
function f(a, a){ "use strict" + 1 }
function f(a, a){ "use  strict" }
function f(a, a){ "use\\x20strict" }
function f(a, a){ 1; "use strict" }
function f(a, a){ ; "use strict" }
function f(a, a){ "a"; "use strict" }
function f(a, a){ "a"⏎"use strict" }
function f(a, a){ "a"⏎+ 1 ⏎"use strict" }
function f(a, a){ "use strict"⏎+ 1 }
function f(a, a){ "use strict"⏎.a }
function f(a, a){ "use strict"⏎(1) }
function f(a, a){ "use strict"⏎\`a\` }
function f(a, a){ "use strict"⏎[0] }
function f(a, a){ "use strict"⏎? 1 : 2 }
function f(a, a){ "use strict"⏎, 1 }
function f(a, a){ "use strict"⏎= 1 }
function f(a, a){ "use strict"⏎in a }
function f(a, a){ "use strict"⏎++ }
function f(a, a){ "use strict"⏎/ 2 }
function f(a, a){ "use strict"⏎/ 2 / 3 }
function f(a, a){ "use strict"⏎/2/g }
`);

const misc = L(`
a⏎++b
a⏎--b
a++⏎++b
return
return 1
return⏎1
return;
{ return }
function f(){ return }
function f(){ return 1 }
function f(){ return⏎1 }
function f(){ return; 1 }
function f(){ return 1 2 }
function f(){ return, 1 }
function f(){ return = 1 }
function f(){ return in a }
function f(){ return in }
function f(){ return else }
function f(){ return } return
() => { return }
() => return
() => return 1
async () => { return }
a => { return }
class A { m(){ return } }
class A { static { return } }
class A { x = return }
class A { x = () => { return } }
class A { x = function(){ return } }
class A { static x = () => { return } }
({ m(){ return } })
({ get a(){ return } })
({ a: function(){ return } })
({ a: () => { return } })
if (a) return
if (a) { return }
while (a) return
for (;;) return
do return; while (a)
switch (a) { case 1: return }
try { return } catch (e) {}
try {} catch (e) { return }
try {} finally { return }
with (a) return
a: return
a: { return }
yield⏎* a
yield *a
yield⏎*a
function* g(){ yield⏎* a }
function* g(){ yield *a }
function* g(){ yield⏎*a }
function* g(){ yield* }
function* g(){ yield*; }
function* g(){ yield*⏎a }
function* g(){ yield *⏎a }
function* g(){ yield⏎*⏎a }
function* g(){ yield }
function* g(){ yield; }
function* g(){ yield⏎a }
function* g(){ yield 1 }
function* g(){ yield, 1 }
function* g(){ yield = 1 }
function* g(){ yield in a }
function* g(){ yield instanceof a }
function* g(){ yield ? 1 : 2 }
function* g(){ yield⏎? 1 : 2 }
function* g(){ (yield) ? 1 : 2 }
function* g(){ a ? yield : 2 }
function* g(){ a ? yield 1 : 2 }
function* g(){ a ? 1 : yield }
function* g(){ a ? 1 : yield 2 }
function* g(){ a = yield }
function* g(){ a = yield 1 }
function* g(){ a += yield }
function* g(){ a, yield }
function* g(){ a, yield 1 }
function* g(){ [yield] }
function* g(){ [yield 1] }
function* g(){ [...yield] }
function* g(){ [...yield 1] }
function* g(){ ({a: yield}) }
function* g(){ ({a: yield 1}) }
function* g(){ ({[yield]: 1}) }
function* g(){ ({[yield 1]: 1}) }
function* g(){ ({...yield}) }
function* g(){ ({...yield 1}) }
function* g(){ f(yield) }
function* g(){ f(yield 1) }
function* g(){ f(...yield) }
function* g(){ f(...yield 1) }
function* g(){ f(yield, yield) }
function* g(){ new yield }
function* g(){ new (yield) }
function* g(){ new (yield 1) }
function* g(){ new a(yield) }
function* g(){ yield.a }
function* g(){ yield()}
function* g(){ yield[0] }
function* g(){ yield\`a\` }
function* g(){ yield++ }
function* g(){ ++yield }
function* g(){ yield-- }
function* g(){ --yield }
function* g(){ yield+1 }
function* g(){ yield-1 }
function* g(){ yield+ +1 }
function* g(){ yield- -1 }
function* g(){ yield ++a }
function* g(){ yield --a }
function* g(){ yield !a }
function* g(){ yield ~a }
function* g(){ yield typeof a }
function* g(){ yield void a }
function* g(){ yield delete a }
function* g(){ yield new a }
function* g(){ yield await }
function* g(){ yield yield }
function* g(){ yield yield 1 }
function* g(){ yield (yield) }
function* g(){ yield (yield 1) }
function* g(){ (yield) (yield) }
function* g(){ (yield)\`a\` }
function* g(){ (yield).a }
function* g(){ (yield)() }
function* g(){ (yield)[0] }
function* g(){ (yield)++ }
function* g(){ ++(yield) }
function* g(){ (yield) = 1 }
function* g(){ [yield] = 1 }
function* g(){ [(yield)] = 1 }
function* g(){ ({a: yield} = 1) }
function* g(){ ({a: (yield)} = 1) }
function* g(){ for (yield of a); }
function* g(){ for (yield in a); }
function* g(){ for ((yield) of a); }
function* g(){ for ((yield) in a); }
function* g(){ for (a of yield); }
function* g(){ for (a of yield 1); }
function* g(){ for (a in yield); }
function* g(){ for (a in yield 1); }
function* g(){ for (var a = yield;;); }
function* g(){ for (var a = yield in b;;); }
function* g(){ for (var a = yield 1;;); }
function* g(){ for (a = yield;;); }
function* g(){ for (a = yield 1;;); }
function* g(){ for (;yield;); }
function* g(){ for (;;yield); }
function* g(){ if (yield); }
function* g(){ while (yield); }
function* g(){ do ; while (yield) }
function* g(){ with (yield); }
function* g(){ switch (yield) {} }
function* g(){ switch (a) { case yield: } }
function* g(){ throw yield }
function* g(){ return yield }
function* g(){ return yield 1 }
function* g(){ var a = yield }
function* g(){ var a = yield 1 }
function* g(){ var [a = yield] = b }
function* g(){ var {a = yield} = b }
function* g(){ var {[yield]: a} = b }
function* g(){ let a = yield }
function* g(){ const a = yield }
function* g(){ function h(a = yield){} }
function* g(){ function h(){ yield } }
function* g(){ function h(){ yield 1 } }
function* g(){ function* h(){ yield } }
function* g(){ function* h(){ yield 1 } }
function* g(){ (function(){ yield }) }
function* g(){ (function(){ yield 1 }) }
function* g(){ (function*(){ yield }) }
function* g(){ () => yield }
function* g(){ () => yield 1 }
function* g(){ () => { yield } }
function* g(){ () => { yield 1 } }
function* g(){ (a = yield) => 1 }
function* g(){ (a = yield 1) => 1 }
function* g(){ async () => yield }
function* g(){ async () => { yield } }
function* g(){ class A { [yield](){} } }
function* g(){ class A { [yield 1](){} } }
function* g(){ class A { m(a = yield){} } }
function* g(){ class A { x = yield } }
function* g(){ class A { static x = yield } }
function* g(){ class A { static { yield } } }
function* g(){ class A extends yield {} }
function* g(){ class A extends (yield) {} }
function* g(){ class A extends (yield 1) {} }
function* g(){ ({ m(){ yield } }) }
function* g(){ ({ m(){ yield 1 } }) }
function* g(){ ({ *m(){ yield } }) }
function* g(){ ({ m(a = yield){} }) }
function* g(){ ({ get a(){ yield } }) }
function* g(){ ({ set a(b = yield){} }) }
function* g(){ \`\${yield}\` }
function* g(){ \`\${yield 1}\` }
function* g(){ a\`\${yield}\` }
function* g(){ a\`\${yield 1}\` }
function* g(){ yield⏎\`a\` }
function* g(){ yield⏎/a/ }
function* g(){ yield⏎/a/g }
function* g(){ yield /a/ }
function* g(){ yield /a/g }
function* g(){ yield / a }
function* g(){ yield /= a }
function* g(){ yield /=/ }
function* g(){ yield⏎/=/ }
function* g(){ yield⏎/=/g }
function* g(){ yield /=/g }
function* g(){ yield⏎/ a }
function* g(){ yield⏎/= a }
function* g(){ var yield }
function* g(){ var yield = 1 }
function* g(){ let yield }
function* g(){ const yield = 1 }
function* g(){ function yield(){} }
function* g(){ (function yield(){}) }
function* g(){ (function* yield(){}) }
function* g(){ class yield {} }
function* g(){ (class yield {}) }
function* g(){ yield: 1 }
function* g(){ yield => 1 }
function* g(){ (yield) => 1 }
function* g(){ ({yield}) }
function* g(){ ({yield: 1}) }
function* g(){ ({yield(){}}) }
function* g(){ ({yield} = 1) }
function* g(){ [yield] = 1 }
function* g(){ a.yield }
function* g(){ a.yield = 1 }
function* g(){ try {} catch (yield) {} }
function* g(){ try {} catch ([yield]) {} }
function* g(){ try {} catch ({yield}) {} }
function* g(yield){}
function* g(a = yield){}
function* g(a = yield 1){}
function* g([yield]){}
function* g({yield}){}
function* g(...yield){}
function* g(a, yield){}
function* yield(){}
function* yield(){ yield }
(function* yield(){})
(function* yield(){ yield })
(function yield(){})
(function* (){ yield })
(function* (a = yield){})
(function* (yield){})
*a(){}
({ *a(){} })
({ *a(){ yield } })
({ *a(b = yield){} })
({ *a(yield){} })
({ *yield(){} })
({ *yield(){ yield } })
({ async *a(){ yield await 1 } })
({ async *a(){ await yield 1 } })
({ async *a(){ yield⏎await 1 } })
({ async *a(b = await 1){} })
({ async *a(b = yield){} })
({ async *a(await){} })
({ async *a(yield){} })
({ async *await(){} })
({ async *yield(){} })
({ async await(){} })
({ async yield(){} })
({ await(){} })
({ yield(){} })
({ async(){} })
({ async: 1 })
({ async })
({ async, a })
({ async = 1 } = 1)
({ async, ...a })
({ await })
({ await: 1 })
({ await = 1 } = 1)
({ yield })
({ yield: 1 })
({ yield = 1 } = 1)
({ get })
({ get: 1 })
({ get(){} })
({ get = 1 } = 1)
({ set })
({ set: 1 })
({ set(){} })
({ set = 1 } = 1)
({ static })
({ static: 1 })
({ static(){} })
({ static = 1 } = 1)
({ of })
({ let })
({ let = 1 } = 1)
({ arguments })
({ arguments = 1 } = 1)
({ eval })
({ eval = 1 } = 1)
({ if })
({ if: 1 })
({ if(){} })
({ class })
({ class: 1 })
({ class(){} })
({ function })
({ function: 1 })
({ function(){} })
({ this })
({ this: 1 })
({ this(){} })
({ null })
({ null: 1 })
({ null(){} })
({ true })
({ true: 1 })
({ true(){} })
({ new })
({ new: 1 })
({ new(){} })
({ super })
({ super: 1 })
({ super(){} })
({ import })
({ import: 1 })
({ import(){} })
({ export })
({ export: 1 })
({ export(){} })
({ enum })
({ enum: 1 })
({ enum(){} })
({ typeof })
({ typeof: 1 })
({ typeof(){} })
({ void })
({ void: 1 })
({ void(){} })
({ delete })
({ delete: 1 })
({ delete(){} })
({ in })
({ in: 1 })
({ in(){} })
({ instanceof })
({ instanceof: 1 })
({ instanceof(){} })
({ a })
({ a, })
({ a, b })
({ a: 1 })
({ a: 1, })
({ a: 1, b: 2 })
({ a() {} })
({ a() {}, })
({ a() {}, b() {} })
({ get a() {} })
({ set a(b) {} })
({ get a() {}, set a(b) {} })
({ get a() {}, get a() {} })
({ set a(b) {}, set a(b) {} })
({ a: 1, a: 2 })
({ a: 1, a() {} })
({ a: 1, get a() {} })
({ a: 1, set a(b) {} })
({ "a": 1, a: 2 })
({ 1: 1, 1: 2 })
({ __proto__: 1 })
({ __proto__: 1, __proto__: 2 })
({ __proto__: 1, "__proto__": 2 })
({ "__proto__": 1, __proto__: 2 })
({ "__proto__": 1, "__proto__": 2 })
({ __proto__: 1, ["__proto__"]: 2 })
({ __proto__: 1, __proto__ })
({ __proto__: 1, __proto__() {} })
({ __proto__: 1, get __proto__() {} })
({ __proto__: 1, set __proto__(a) {} })
({ __proto__: 1, async __proto__() {} })
({ __proto__: 1, *__proto__() {} })
({ __proto__, __proto__ })
({ __proto__() {}, __proto__() {} })
({ __proto__: 1, __proto__: 2 } = 1)
({ a: { __proto__: 1, __proto__: 2 } } = 1)
({ a: { __proto__: 1, __proto__: 2 } }) => 1
[{ __proto__: 1, __proto__: 2 }] = 1
[{ __proto__: 1, __proto__: 2 }] => 1
({ __proto__: a, __proto__: b }) => 1
({ __proto__: a, __proto__: b } = 1)
({ __proto__: a, __proto__: b }, c) => 1
({ __proto__: a, __proto__: b }, c)
({ __proto__: a, __proto__: b }.c)
({ __proto__: a, __proto__: b }.c = 1)
({ __proto__: a, __proto__: b })
f({ __proto__: a, __proto__: b })
f({ __proto__: a, __proto__: b }) => 1
f({ __proto__: a, __proto__: b }, c)
for ({ __proto__: a, __proto__: b } of c);
for ({ __proto__: a, __proto__: b } in c);
for ({ __proto__: a, __proto__: b };;);
var { __proto__: a, __proto__: b } = c
var [{ __proto__: a, __proto__: b }] = c
let { __proto__: a, __proto__: b } = c
function f({ __proto__: a, __proto__: b }){}
function f([{ __proto__: a, __proto__: b }]){}
function f(c = { __proto__: a, __proto__: b }){}
({ a = 1 })
({ a = 1 } = 1)
({ a = 1 }) => 1
({ a = 1 }, b) => 1
({ a = 1 }).b
({ a = 1 }.b)
({ a = 1 })()
({ a = 1 })\`b\`
({ a = 1 }) + 1
({ a = 1 }) ? 1 : 2
({ a = 1 }, 1)
(1, { a = 1 })
(1, { a = 1 }) => 1
f({ a = 1 })
f({ a = 1 }) => 1
f({ a = 1 }, b)
[{ a = 1 }]
[{ a = 1 }] = 1
[{ a = 1 }] => 1
x = { a = 1 }
x = { a = 1 } = 1
x = ({ a = 1 })
x = ({ a = 1 }) => 1
x = ({ a = 1 } = 1)
x = [{ a = 1 }]
x = [{ a = 1 }] = 1
x = f({ a = 1 })
x = f({ a = 1 }) => 1
x = async ({ a = 1 }) => 1
x = async ({ a = 1 })
x = async ({ a = 1 }).b
x = async ({ a = 1 })\`b\`
for ({ a = 1 } of b);
for ({ a = 1 } in b);
for ({ a = 1 };;);
for (x of { a = 1 });
for (x in { a = 1 });
for (x = { a = 1 };;);
var x = { a = 1 }
var { a = 1 } = 1
var [{ a = 1 }] = 1
var x = ({ a = 1 })
var x = ({ a = 1 }) => 1
function f({ a = 1 }){}
function f(x = { a = 1 }){}
function f(x = ({ a = 1 })){}
function f(x = ({ a = 1 }) => 1){}
return { a = 1 }
return ({ a = 1 })
return ({ a = 1 }) => 1
throw { a = 1 }
throw ({ a = 1 })
if ({ a = 1 });
if (({ a = 1 }));
if (({ a = 1 }) => 1);
while ({ a = 1 });
switch ({ a = 1 }) {}
switch (a) { case { a = 1 }: }
switch (a) { case ({ a = 1 }): }
\`\${{ a = 1 }}\`
\`\${({ a = 1 })}\`
\`\${({ a = 1 }) => 1}\`
a ? { b = 1 } : c
a ? ({ b = 1 }) : c
a ? ({ b = 1 }) => 1 : c
a ? b : { c = 1 }
a ? b : ({ c = 1 })
a ? b : ({ c = 1 }) => 1
a ? { b = 1 } = 1 : c
a ? b : { c = 1 } = 1
a || { b = 1 }
a || ({ b = 1 })
a || { b = 1 } = 1
a = { b = 1 } || c
a = ({ b = 1 }) || c
a = { b = 1 } = 1 || c
a, { b = 1 }
a, ({ b = 1 })
a, { b = 1 } = 1
{ b = 1 }, a
({ b = 1 }), a
({ b = 1 } = 1), a
async ({ a = 1 })
async ({ a = 1 }) => 1
async ({ a = 1 }).b
async ({ a = 1 })\`b\`
async ({ a = 1 }, b)
async (b, { a = 1 })
async (b, { a = 1 }) => 1
async ({ a = 1 }, { b = 2 })
async ({ a = 1 }, { b = 2 }) => 1
async ({ a = 1 } = {})
async ({ a = 1 } = {}) => 1
async ({ a = 1 } = {}, b) => 1
async (b, { a = 1 } = {}) => 1
async (x = { a = 1 })
async (x = { a = 1 }) => 1
async (x = ({ a = 1 })) => 1
async (x = ({ a = 1 }) => 1) => 1
new async ({ a = 1 })
new async ({ a = 1 }) => 1
await ({ a = 1 })
await ({ a = 1 }) => 1
async function f(){ await ({ a = 1 }) }
async function f(){ await ({ a = 1 }) => 1 }
async function f(){ await { a = 1 } }
async function f(){ await { a = 1 } = 1 }
`);

const templates = L(`
\`\`
\`a\`
\`\${a}\`
\`a\${b}\`
\`\${a}b\`
\`a\${b}c\`
\`\${a}\${b}\`
\`\${a}\${b}\${c}\`
\`\${\`\${a}\`}\`
\`\${\`\${\`\${a}\`}\`}\`
\`\${a\`\${b}\`}\`
\`\${{}}\`
\`\${{a: 1}}\`
\`\${{a: \`\${b}\`}}\`
\`\${function(){ return \`\${a}\` }}\`
\`\${() => \`\${a}\`}\`
\`\${a, b}\`
\`\${a = 1}\`
\`\${a ? b : c}\`
\`\${a b}\`
\`\${a;}\`
\`\${123 456}\`
\`\${123;}\`
\`\${;}\`
\`\${}\`
\`\${ }\`
\`\${⏎}\`
\`\${a\`
\`\${a
\`\${
\`\${a}\`\`
\`\${a}\`
\`\${a}
\`a
\`
\`\\\`
\`\\\`\`
\`\\\\\`
\`\\\\\\\`
\`$\`
\`$$\`
\`$$$\`
\`$\${a}\`
\`$$\${a}\`
\`\\\${a}\`
\`\\\\\${a}\`
\`\${a}$\`
\`\${a}\${\`
\`{\`
\`}\`
\`{}\`
\`}{\`
\`\${{\`
\`\${}}\`
\`\${a}}\`
\`\${a}}\${b}\`
\`\\u{110000}\`
\`\\u{}\`
\`\\u{\`
\`\\u{1\`
\`\\u{1}\`
\`\\u\`
\`\\u1\`
\`\\u12\`
\`\\u123\`
\`\\u1234\`
\`\\u123g\`
\`\\x\`
\`\\x1\`
\`\\x12\`
\`\\xg\`
\`\\0\`
\`\\00\`
\`\\01\`
\`\\07\`
\`\\08\`
\`\\1\`
\`\\8\`
\`\\9\`
\`\\a\`
\`\\é\`
\`\\⏎\`
\`\\\r⏎\`
\`\\ \`
\`⏎\`
\`\r\`
\`\r⏎\`
\` \`
\` \`
\`a⏎b\`
\`a\rb\`
\`a\r⏎b\`
\`a b\`
\`a b\`
a\`\`
a\`b\`
a\`\${b}\`
a\`b\${c}d\`
a\`\${b}\${c}\`
a\`\\u{110000}\`
a\`\\u{}\`
a\`\\u{\`
a\`\\u\`
a\`\\u1\`
a\`\\u123g\`
a\`\\x\`
a\`\\x1\`
a\`\\xg\`
a\`\\0\`
a\`\\00\`
a\`\\01\`
a\`\\08\`
a\`\\1\`
a\`\\8\`
a\`\\9\`
a\`\${b}\\u{110000}\`
a\`\\u{110000}\${b}\`
a\`\\u{110000}\${b}\\u{110000}\`
a\`\${b}\\xg\`
a\`\\xg\${b}\`
a\`\\xg\${b}\\xg\`
a\`\\01\${b}\\01\`
a\`\${b}\\01\`
a\`\\01\${b}\`
a.b\`c\`
a[b]\`c\`
a()\`c\`
a\`b\`\`c\`
a\`b\`.c
a\`b\`[c]
a\`b\`()
a\`b\`\`c\`\`d\`
a\`b\`⏎\`c\`
a⏎\`b\`
a⏎\`b\${c}\`
new a\`b\`
new a\`b\`()
new a.b\`c\`
new a.b\`c\`()
new (a\`b\`)
new (a\`b\`)()
new (a\`b\`).c
new a\`b\`.c
new a\`b\`.c()
new new a\`b\`
new new a\`b\`()
new new a\`b\`()()
new a()\`b\`
new a()\`b\`()
new a?.\`b\`
new a?.b\`c\`
a?.\`b\`
a?.b\`c\`
a?.b.c\`d\`
a?.()\`b\`
a?.[b]\`c\`
a?.b?.c\`d\`
a?.b\`c\`?.d
a?.b\`c\`.d
a?.b\`c\`()
a?.b\`c\`[d]
a?.b\`c\`\`d\`
a\`b\`?.c
a\`b\`?.()
a\`b\`?.[c]
a\`b\`?.c\`d\`
(a?.b)\`c\`
(a?.b).c\`d\`
(a?.())\`b\`
(a?.[b])\`c\`
(a?.b?.c)\`d\`
super\`a\`
super.a\`b\`
super[a]\`b\`
super()\`a\`
class A extends B { m(){ super\`a\` } }
class A extends B { m(){ super.a\`b\` } }
class A extends B { m(){ super[a]\`b\` } }
class A extends B { constructor(){ super()\`a\` } }
import(a)\`b\`
import.meta\`a\`
import.meta.a\`b\`
new.target\`a\`
new.target.a\`b\`
this\`a\`
this.a\`b\`
null\`a\`
true\`a\`
1\`a\`
"a"\`b\`
/a/\`b\`
[]\`a\`
{}\`a\`
({})\`a\`
(a)\`b\`
(a, b)\`c\`
(a = b)\`c\`
(a ? b : c)\`d\`
(function(){})\`a\`
(class {})\`a\`
(() => 1)\`a\`
(async () => 1)\`a\`
(a => 1)\`a\`
(async a => 1)\`a\`
() => 1\`a\`
a => 1\`a\`
async () => 1\`a\`
async a => 1\`a\`
function(){}\`a\`
class {}\`a\`
function f(){}\`a\`
class A {}\`a\`
function f(){}⏎\`a\`
class A {}⏎\`a\`
{}\`a\`
{}⏎\`a\`
if (a) {}\`a\`
if (a) {}⏎\`a\`
while (a) {}\`a\`
while (a) {}⏎\`a\`
function* g(){ yield\`a\` }
function* g(){ yield⏎\`a\` }
function* g(){ (yield)\`a\` }
function* g(){ yield\`\${a}\` }
function* g(){ yield⏎\`\${a}\` }
function* g(){ (yield)\`\${a}\` }
function* g(){ a\`\${yield}\` }
function* g(){ a\`\${yield 1}\` }
function* g(){ \`\${yield}\` }
function* g(){ \`\${yield 1}\` }
function* g(){ \`\${yield⏎1}\` }
function* g(){ \`\${yield*1}\` }
function* g(){ \`\${yield* 1}\` }
function* g(){ \`\${yield *1}\` }
function* g(){ \`\${yield⏎*1}\` }
function* g(){ \`\${yield⏎* 1}\` }
function* g(){ \`\${yield⏎ *1}\` }
function* g(){ \`\${(yield)}\` }
function* g(){ \`\${(yield 1)}\` }
function* g(){ \`\${yield, 1}\` }
function* g(){ \`\${1, yield}\` }
function* g(){ \`\${a = yield}\` }
function* g(){ \`\${a ? yield : 1}\` }
function* g(){ \`\${[yield]}\` }
function* g(){ \`\${{a: yield}}\` }
function* g(){ \`\${f(yield)}\` }
function* g(){ \`\${yield}\${yield}\` }
function* g(){ \`\${\`\${yield}\`}\` }
function* g(){ \`\${a\`\${yield}\`}\` }
function* g(){ \`a\${yield}b\` }
function* g(){ \`a\${yield 1}b\` }
async function f(){ \`\${await a}\` }
async function f(){ \`\${await⏎a}\` }
async function f(){ \`\${await}\` }
async function f(){ \`\${await 1}\` }
async function f(){ \`\${(await 1)}\` }
async function f(){ \`\${await a, await b}\` }
async function f(){ \`\${a = await b}\` }
async function f(){ \`\${[await a]}\` }
async function f(){ \`\${{a: await b}}\` }
async function f(){ \`\${f(await a)}\` }
async function f(){ \`\${await a}\${await b}\` }
async function f(){ \`\${\`\${await a}\`}\` }
async function f(){ a\`\${await b}\` }
async function f(){ await a\`b\` }
async function f(){ await⏎a\`b\` }
async function f(){ (await a)\`b\` }
async function f(){ await (a)\`b\` }
async function f(){ await (a\`b\`) }
async function f(){ await\`a\` }
async function f(){ await⏎\`a\` }
async function f(){ (await)\`a\` }
async function f(){ \`a\${b}c\${await d}e\` }
function f(){ \`\${await}\` }
function f(){ \`\${await 1}\` }
function f(){ \`\${await⏎1}\` }
function f(){ \`\${await a}\` }
function f(){ \`\${await a, 1}\` }
function f(){ await\`a\` }
function f(){ await⏎\`a\` }
function f(){ (await)\`a\` }
function f(){ await a\`b\` }
function f(){ \`\${yield}\` }
function f(){ \`\${yield 1}\` }
function f(){ \`\${yield⏎1}\` }
function f(){ yield\`a\` }
function f(){ yield⏎\`a\` }
function f(){ yield a\`b\` }
\`\${await}\`
\`\${await 1}\`
\`\${yield}\`
\`\${yield 1}\`
await\`a\`
yield\`a\`
await a\`b\`
yield a\`b\`
(await)\`a\`
(yield)\`a\`
async function f(){ await\`a\` }
async function f(){ yield\`a\` }
async function f(){ \`\${yield}\` }
async function f(){ \`\${yield 1}\` }
function* g(){ await\`a\` }
function* g(){ \`\${await}\` }
function* g(){ \`\${await 1}\` }
async function* g(){ await\`a\` }
async function* g(){ yield\`a\` }
async function* g(){ \`\${await 1}\` }
async function* g(){ \`\${yield 1}\` }
async function* g(){ \`\${yield await 1}\` }
async function* g(){ \`\${await yield 1}\` }
async function* g(){ yield await\`a\` }
async function* g(){ await yield\`a\` }
async function* g(){ yield⏎\`a\` }
async function* g(){ await⏎\`a\` }
`);

// Characters and escape sequences in each place the tokenizer reads them differently.
const char_pool = [
    "a", "$", "_", "é", "ǅ", "\u00aa", "\u02b0", "\u0300", "\u200c", "\u200d", "\u2118", "\u212e", "\u309b", "\u1c80", "\u{1e900}", "😀", "𐊀", "𝒜",
    "\u0000", "\u0001", "\u001f", "\u007f", "\u0080", "\u00a0", "\u180e", "\u1680", "\u2000", "\u200b", "\u2028", "\u2029", "\u202f", "\u205f", "\u3000", "\ufeff", "\ufffe", "\uffff",
    "\n", "\r", "\r\n", "\t", "\v", "\f", " ", "'", '"', "`", "\\", "/", "*", "{", "}", "$", "${", "#", "@", "<!--", "-->", "-", "+", ".", "..", "...", "0", "1", "9", "_", "e", "E", "n", "x", "X", "b", "o", "u", "ud800", "u{", "u{}",
    "\\a", "\\n", "\\r", "\\v", "\\0", "\\00", "\\01", "\\07", "\\08", "\\1", "\\8", "\\9", "\\x", "\\x4", "\\x41", "\\xg1", "\\u", "\\u4", "\\u0041", "\\u00g1", "\\u{", "\\u{}", "\\u{41}", "\\u{110000}", "\\u{10ffff}", "\\u{0000000041}", "\\ud800", "\\udc00", "\\ud83d\\ude00", "\\u{d800}", "\\\n", "\\\r\n", "\\\u2028", "\\\u2029", "\\\\", "\\'", '\\"', "\\`", "\\$", "\\/", "\\é", "\\😀",
];
const char_ctx = [
    (c) => `'${c}'`, (c) => `"${c}"`, (c) => `\`${c}\``, (c) => `\`a\${${c}}\``, (c) => `a\`${c}\``, (c) => `/${c}/`, (c) => `/[${c}]/`, (c) => `/a/${c}`, (c) => `/*${c}*/`, (c) => `//${c}\nx`,
    (c) => `var ${c}`, (c) => `var a${c}`, (c) => `var a${c}b`, (c) => `x.${c}`, (c) => `x.a${c}`, (c) => `({${c}: 1})`, (c) => `({a${c}})`, (c) => `0${c}`, (c) => `1${c}`, (c) => `1.${c}`, (c) => `.5${c}`, (c) => `0x${c}`, (c) => `1e${c}`,
    (c) => `a${c}b`, (c) => `a ${c} b`, (c) => `${c}`, (c) => `x = ${c}`, (c) => `class A { ${c} }`, (c) => `class A { #${c} }`, (c) => `class A { #a${c} }`, (c) => `<!--${c}\nx`, (c) => `x\n-->${c}`, (c) => `#!${c}\nx`, (c) => `"use strict"; '${c}'`,
    (c) => `import {${c}} from 'a'`, (c) => `import {a as ${c}} from 'a'`, (c) => `export {${c}}`, (c) => `export {a as ${c}}`, (c) => `import a from '${c}'`, (c) => `"${c}"; "use strict"`, (c) => `'use ${c}strict'`,
];
const chars = char_pool.flatMap((c) => char_ctx.map((f) => f(c)));

// A switch with two `default` branches: the parser accepts it, terser's compressor does not always.
const dup_bodies = ["", "x();", "break;", "x(); break;", "return 1;"];
const dupdefault = dup_bodies.flatMap((b1) =>
    dup_bodies.flatMap((b2) => [
        `switch (a) { default: ${b1} default: ${b2} }`,
        `switch (a) { case 1: y(); default: ${b1} default: ${b2} }`,
        `switch (a) { default: ${b1} case 1: y(); default: ${b2} }`,
        `function f(){ switch (a) { default: ${b1} default: ${b2} } }`,
    ]),
);

export const classes = {
    chars,
    dupdefault,
    sensitive: sensitive.flatMap((s) => contexts.map((c) => c(s))),
    arrows: arrows.flatMap((s, i) => (i % 3 === 0 ? contexts : contexts.slice(0, 6)).map((c) => c(s))),
    syntax: syntax.flatMap((s, i) => contexts.slice(0, 3).map((c) => c(s))),
    modules: exports_.flatMap((s) => [s, `"use strict"; ${s}`]),
    lexical: lexical.flatMap((s) => [s, `"use strict"; ${s}`, `function* g(){ ${s} }`, `async function f(){ ${s} }`]),
    strings: strings.flatMap((s) => [s, `function f(){ ${s} }`]),
    misc: misc.flatMap((s) => [s, `"use strict"; ${s}`]),
    templates: templates.flatMap((s) => [s, `"use strict"; ${s}`]),
};
