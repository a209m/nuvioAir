import { activeBrandIcon, resolveAeroWingPalette } from "../core/brandLogo";
import styles from "./Shell.module.css";

interface ProfileMeshBackgroundProps {
  color?: string;
  paused?: boolean;
}

export function ProfileMeshBackground(props: ProfileMeshBackgroundProps) {
  const palette = () => resolveAeroWingPalette(activeBrandIcon());
  const meshStyle = () => {
    if (props.color) {
      return {
        "--mesh-color": props.color,
        "--mesh-accent": props.color,
        "--mesh-deep": props.color,
      };
    }
    const pal = palette();
    return {
      "--mesh-color": pal.c2,
      "--mesh-accent": pal.c1,
      "--mesh-deep": pal.c3,
    };
  };

  return (
    <div
      class={styles.meshRoot}
      data-mesh-paused={props.paused ? "true" : "false"}
      aria-hidden="true"
      style={meshStyle()}
    >
      <div class={`${styles.meshLayer} ${styles.meshLayer1}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer2}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer3}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer4}`} />
    </div>
  );
}
