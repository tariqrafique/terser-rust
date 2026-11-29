import { LightningElement, api } from 'lwc';
export default class BigIntModZero extends LightningElement {
  @api bytes = '0';
  get label() { return String(BigInt(this.bytes)); }
  badMod() { return 1n % 0n; }
}
