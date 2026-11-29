import { LightningElement, api } from 'lwc';
const MAX_U64 = 2n ** 64n - 1n;
const KIB = 2n ** 10n;
export default class BigIntConst extends LightningElement {
  @api bytes = '0';
  get label() { return String(BigInt(this.bytes) / KIB) + ' KiB of ' + MAX_U64; }
}
