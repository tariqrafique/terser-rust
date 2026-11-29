import { LightningElement, api } from 'lwc';
function classFor(strings) { return class { constructor() { this.s = strings.join(''); } }; }
export default class NewTagged extends LightningElement {
  @api name = 'x';
  get label() {
    const a = new (classFor`row-${this.name}`)();
    const b = new (classFor`cell`)();
    return a.s + b.s;
  }
}
