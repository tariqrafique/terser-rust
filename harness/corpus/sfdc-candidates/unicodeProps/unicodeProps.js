import { LightningElement, api } from 'lwc';
const GLYPHS = { ᲀ: 'Cyrillic rounded ve', ࡠ: 'Syriac', Ꟁ: 'Old Polish o' };
export default class UnicodeProps extends LightningElement {
  @api key = 'ᲀ';
  get label() { return GLYPHS[this.key] + GLYPHS.ᲀ + GLYPHS.ࡠ; }
}
