import { LightningElement, api } from 'lwc';
const GLYPHS = { ᲀ: 'Cyrillic rounded ve', ࡠ: 'Syriac' };
export default class UnicodeEscProps extends LightningElement {
  @api key = 'x';
  get label() { return GLYPHS[this.key] + GLYPHS.ᲀ + GLYPHS.ࡠ; }
}
