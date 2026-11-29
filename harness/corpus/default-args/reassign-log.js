export function f(a, b = () => a) { a = 2; console.log(a); return b(); }
