/* Reactive SolidJS wrapper over pure-TS core/i18n.ts so live locale switches re-render text */

import { createSignal } from "solid-js";
import { onI18nChange, t as rawT, tp as rawTp } from "./i18n";

const [i18nVersion, setI18nVersion] = createSignal(0);

onI18nChange(() => {
  setI18nVersion((v) => v + 1);
});

export function t(key: string, ...args: unknown[]): string {
  void i18nVersion();
  return rawT(key, ...args);
}

export function tp(key: string, count: number, ...args: unknown[]): string {
  void i18nVersion();
  return rawTp(key, count, ...args);
}
