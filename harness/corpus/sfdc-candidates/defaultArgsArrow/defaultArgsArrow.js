import { LightningElement, api } from 'lwc';
export default class DefaultArgsArrow extends LightningElement {
  @api items = [];
  sortItems(items, compare = (a, b) => a.label.localeCompare(b.label)) {
    return [...items].sort(compare);
  }
  get label() { return this.sortItems(this.items).map(i => i.label).join(', '); }
}
