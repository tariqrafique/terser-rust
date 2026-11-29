import { LightningElement, api } from 'lwc';
export default class NullishLabel extends LightningElement {
  @api record;
  @api fallbackName;
  get label() {
    return (this.record == null ? null : this.record.Name) ?? this.fallbackName ? 'Named' : 'Unnamed';
  }
  get hasOwner() {
    if ((this.record ? this.record.OwnerId : null) ?? this.fallbackName) return true;
    return false;
  }
}
