import { LightningElement, api } from 'lwc';
const GLYPHS = { é: 'e acute', ж: 'zhe', 名前: 'name' };
export default class UnicodeOldProps extends LightningElement {
  @api key = 'x';
  get label() { return GLYPHS[this.key] + GLYPHS.é + GLYPHS.名前; }
}
