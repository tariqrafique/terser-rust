import { LightningElement, api } from 'lwc';
export default class AwaitTag extends LightningElement {
  @api formatterPromise;
  label = '';
  async connectedCallback() {
    this.label = (await this.formatterPromise)`Hello ${this.label}`;
  }
}
