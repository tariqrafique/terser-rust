import { LightningElement, api } from 'lwc';
export default class BuiltinsPure extends LightningElement {
  @api text = 'abc';
  get label() {
    new Set([1, 2]); new Map(); Math.floor(this.text.length); Object.keys(this);
    const unused = 'abc'.endsWith('c') && [1, 2].includes(1) && 'x'.padStart(3);
    return 'abc'.includes('b') + String(Math.trunc(2.5)) + Number.isInteger(3) + globalThis.Math.PI;
  }
}
