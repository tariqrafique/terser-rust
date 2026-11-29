class A { normalize(value, read = () => value) { if (!value) value = 'n/a'; return read(); } }
console.log(new A().normalize(''));
