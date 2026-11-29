export function f(a, b = () => a) { a = 2; return b(); }
