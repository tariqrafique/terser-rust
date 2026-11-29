import { LightningElement, api } from 'lwc';
export default class YieldTag extends LightningElement {
  @api label = '';
  *steps(tag) {
    const r = (yield tag)`step`;
    return r;
  }
}
