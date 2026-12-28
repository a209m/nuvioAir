import { createUniqueId } from "solid-js";
import {
  activeBrandIcon,
  AERO_WING_LOWER_PATH,
  AERO_WING_UPPER_PATH,
  resolveAeroWingPalette,
} from "../core/brandLogo";
import type { AppIconOption } from "../core/types";
import styles from "./BrandWordmark.module.css";

export interface BrandWordmarkProps {
  class?: string;
  themeReactive?: boolean;
  colorway?: AppIconOption;
}

export function BrandWordmark(props: BrandWordmarkProps) {
  const uid = createUniqueId();
  const upperGradId = `aero-u-${uid}`;
  const lowerGradId = `aero-l-${uid}`;
  const palette = () =>
    resolveAeroWingPalette(
      props.colorway ?? (props.themeReactive === false ? "arctic_blue" : activeBrandIcon()),
    );

  return (
    <span
      class={`${styles.lockup} ${props.class ?? ""}`}
      dir="ltr"
      role="img"
      aria-label="nuvioAir"
    >
      <svg
        viewBox="0 0 64 64"
        fill="none"
        aria-hidden="true"
        class={styles.mark}
      >
        <defs>
          <linearGradient id={upperGradId} x1="10%" y1="10%" x2="92%" y2="90%">
            <stop offset="0%" stop-color={palette().c1} />
            <stop offset="52%" stop-color={palette().c2} />
            <stop offset="100%" stop-color={palette().c3} />
          </linearGradient>
          <linearGradient id={lowerGradId} x1="0%" y1="35%" x2="100%" y2="65%">
            <stop offset="0%" stop-color={palette().c3} />
            <stop offset="55%" stop-color={palette().c2} />
            <stop offset="100%" stop-color={palette().c1} />
          </linearGradient>
        </defs>
        <path d={AERO_WING_LOWER_PATH} fill={`url(#${lowerGradId})`} opacity="0.80" />
        <path d={AERO_WING_UPPER_PATH} fill={`url(#${upperGradId})`} />
      </svg>
      <span class={styles.word}>
        <span class={styles.nuvio}>nuvio</span>
        <span class={styles.air}>Air</span>
      </span>
    </span>
  );
}
