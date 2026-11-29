import { LightningElement, api } from 'lwc';
function resolveValue(value, getter = () => value) {
  value = String(value).trim();
  return getter();
}
export default class DefaultArgsClosure extends LightningElement {
  @api value = ' x ';
  get label() { return resolveValue(this.value); }
}
