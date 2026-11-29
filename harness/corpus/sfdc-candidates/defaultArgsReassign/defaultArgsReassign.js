import { LightningElement, api } from 'lwc';
export default class DefaultArgsReassign extends LightningElement {
  @api value = ' x ';
  normalize(value, read = () => value) {
    value = String(value).trim();
    return read();
  }
  get label() { return this.normalize(this.value); }
}
