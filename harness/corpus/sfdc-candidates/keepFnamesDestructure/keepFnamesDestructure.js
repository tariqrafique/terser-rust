import { LightningElement, api } from 'lwc';
const { handler = function () { return 1; } } = {};
const [first = () => 2] = [];
export default class KeepFnamesDestructure extends LightningElement {
  @api x;
  get label() { return handler() + first(); }
}
