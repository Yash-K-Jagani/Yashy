const { load } = require('./yashy_bridge.js');

const functions = load(process.argv[2]);
console.log(String(functions.twice(21)));
console.log(functions.isEven(4));
console.log(functions.negate(false));
functions.close();
