import { createSignal, onCleanup, onMount } from "solid-js";
import styles from "./BrandWordmark.module.css";

function resolveWordmarkSrc(): string {
  if (typeof document === "undefined") return "/brand/app_logo_wordmark_original.png";
  const theme = document.documentElement.getAttribute("data-theme") ?? "";
  switch (theme) {
    case "gold":
      return "/brand/app_logo_wordmark_gold.png";
    case "jade":
      return "/brand/app_logo_wordmark_emerald.png";
    case "rose_gold":
      return "/brand/app_logo_wordmark_rose_gold.png";
    case "arctic_blue":
      return "/brand/app_logo_wordmark_arctic_blue.png";
    case "graphite":
      return "/brand/app_logo_wordmark_graphite.png";
    default:
      return "/brand/app_logo_wordmark_original.png";
  }
}

export interface BrandWordmarkProps {
  class?: string;
  themeReactive?: boolean;
}

export function BrandWordmark(props: BrandWordmarkProps) {
  const isThemeReactive = () => props.themeReactive !== false;
  const [src, setSrc] = createSignal(
    isThemeReactive() ? resolveWordmarkSrc() : "/brand/app_logo_wordmark.png",
  );

  onMount(() => {
    if (!isThemeReactive()) {
      setSrc("/brand/app_logo_wordmark.png");
      return;
    }
    setSrc(resolveWordmarkSrc());
    const observer = new MutationObserver(() => setSrc(resolveWordmarkSrc()));
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
    onCleanup(() => observer.disconnect());
  });

  return (
    <span
      class={`${styles.lockup} ${props.class ?? ""}`}
      dir="ltr"
      role="img"
      aria-label="nuvioAir"
    >
      <img src={src()} alt="" aria-hidden="true" class={styles.mark} />
      <span class={styles.word}>
        <span class={styles.nuvio}>nuvio</span>
        <span class={styles.air}>Air</span>
      </span>
    </span>
  );
}
