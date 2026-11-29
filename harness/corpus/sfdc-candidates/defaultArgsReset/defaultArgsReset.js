import { LightningElement, api } from 'lwc';
function resetState(state, snapshot = () => state) {
  state = {};
  return snapshot();
}
export default class DefaultArgsReset extends LightningElement {
  @api filters = {};
  @api sort = {};
  get label() { return JSON.stringify([resetState(this.filters), resetState(this.sort)]); }
}
