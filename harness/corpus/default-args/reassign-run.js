function f(a, b = function () { return a; }) { a = 2; return b(); }
console.log(f(1));
