import { LightningElement, api } from 'lwc';
const easeOut = (t) => 1 - (1 - t) * (1 - t);
function animate(easing = easeOut) {
  const easeOut = easing(0.5);
  return easeOut;
}
export default class DefaultArgsShadow extends LightningElement {
  @api value = 1;
  get label() { return animate() * this.value; }
}
