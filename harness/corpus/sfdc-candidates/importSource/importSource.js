import { LightningElement, api } from 'lwc';
import source wasmMod from 'c/wasmlib';
export default class ImportSource extends LightningElement {
  @api label = String(wasmMod);
}
