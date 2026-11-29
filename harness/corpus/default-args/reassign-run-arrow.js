function normalize(value, read = () => value) { value = 'n/a'; return read(); }
console.log(normalize(''));
