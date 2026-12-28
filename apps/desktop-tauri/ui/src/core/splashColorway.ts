/* Single-template Lottie colorway slot substitution (~25 lines core logic, pure TS) */

interface ColorwaySlot {
  id: string;
  path: Array<string | number>;
  offsets?: number[];
  stops?: number;
}

interface ColorwayStopSet {
  rgba?: number[][];
}

interface ColorwaysManifest {
  master?: string;
  slots?: ColorwaySlot[];
  colorways?: Record<string, Record<string, ColorwayStopSet>>;
}

function setAtPath(
  root: Record<string, unknown>,
  path: Array<string | number>,
  rgba: number[][],
  offsets?: number[],
): boolean {
  let cursor: unknown = root;
  for (let i = 0; i < path.length - 1; i++) {
    if (cursor === null || typeof cursor !== "object") return false;
    cursor = (cursor as Record<string | number, unknown>)[path[i]];
  }
  const leafKey = path[path.length - 1];
  if (cursor === null || typeof cursor !== "object") return false;
  const arr = (cursor as Record<string | number, unknown>)[leafKey];
  if (!Array.isArray(arr) || arr.length < rgba.length * 4) return false;

  for (let s = 0; s < rgba.length; s++) {
    const base = s * 4;
    const stop = rgba[s];
    if (!Array.isArray(stop) || stop.length < 3) continue;
    arr[base] = offsets && offsets[s] !== undefined ? offsets[s] : arr[base];
    arr[base + 1] = stop[0];
    arr[base + 2] = stop[1];
    arr[base + 3] = stop[2];
  }
  return true;
}

export function applySplashColorway(
  lottieJson: Record<string, unknown>,
  colorwaysData: Record<string, unknown>,
  iconKey: string,
): Record<string, unknown> {
  const cloned = structuredClone(lottieJson);
  const manifest = colorwaysData as ColorwaysManifest;
  const colorways = manifest.colorways;
  const slots = manifest.slots;
  if (!colorways || !Array.isArray(slots)) return cloned;

  const masterKey = manifest.master ?? "arctic_blue";
  const palette = Object.prototype.hasOwnProperty.call(colorways, iconKey)
    ? colorways[iconKey]
    : Object.prototype.hasOwnProperty.call(colorways, masterKey)
      ? colorways[masterKey]
      : undefined;
  if (!palette) return cloned;

  for (const slot of slots) {
    if (!Object.prototype.hasOwnProperty.call(palette, slot.id)) continue;
    const stopSet = palette[slot.id];
    if (!stopSet?.rgba || !Array.isArray(slot.path) || slot.path.length === 0) continue;
    setAtPath(cloned, slot.path, stopSet.rgba, slot.offsets);
  }
  return cloned;
}
