import { LightningElement, api } from 'lwc';
import defer * as fmt from 'c/formatter';
export default class ImportDefer extends LightningElement {
  @api value = '';
  get label() { return fmt.format(this.value); }
}
