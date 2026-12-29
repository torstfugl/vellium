// SPDX-License-Identifier: MIT

/** Gives interfaces what Web IDL gives them: members that can be enumerated and a @@toStringTag. */
export function webInterfaces(...types: Function[]): void {
  for (const type of types) {
    for (const [target, skipped] of [[type.prototype, "constructor"], [type, "prototype"]] as const) {
      for (const [key, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(target))) {
        if (key === skipped || key === "name" || key === "length" || !descriptor.configurable) continue;
        Object.defineProperty(target, key, { ...descriptor, enumerable: true });
      }
    }
    Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
  }
}
