import { LightningElement, api } from 'lwc';
export default class DynImportThen extends LightningElement {
  @api label = '';
  connectedCallback() {
    import('c/formatter').then(({ default: fmt }) => { this.label = fmt(this.label ?? ''); });
  }
}
