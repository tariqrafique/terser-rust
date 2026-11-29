export let x;
x = () => 1;
export const { a = () => 1 } = o;
export function f({ b = () => 2 }, [c = async () => 3], d = async (x) => x) { return [a, b, c, d]; }
export const g = (e = () => 4) => e;
