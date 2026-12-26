import styles from "./Shell.module.css";

interface ProfileMeshBackgroundProps {
  color?: string;
  paused?: boolean;
}

export function ProfileMeshBackground(props: ProfileMeshBackgroundProps) {
  return (
    <div
      class={styles.meshRoot}
      data-mesh-paused={props.paused ? "true" : "false"}
      aria-hidden="true"
      style={props.color ? { "--mesh-color": props.color } : undefined}
    >
      <div class={`${styles.meshLayer} ${styles.meshLayer1}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer2}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer3}`} />
      <div class={`${styles.meshLayer} ${styles.meshLayer4}`} />
    </div>
  );
}
