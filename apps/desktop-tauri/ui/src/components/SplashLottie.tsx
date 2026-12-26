import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { IconBrandMark } from "../core/icons";
import { ipc } from "../core/ipc";
import { applySplashColorway } from "../core/splashColorway";
import type { AppIconOption } from "../core/types";
import styles from "./Shell.module.css";

interface SplashLottieProps {
  iconKey: AppIconOption;
  onDone: () => void;
}

export function SplashLottie(props: SplashLottieProps) {
  let stageRef: HTMLDivElement | undefined;
  const [exiting, setExiting] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  let finishTimer: number | undefined;
  let exitTimer: number | undefined;
  let animDestroy: (() => void) | undefined;
  let cancelled = false;

  const finish = () => {
    if (cancelled || exiting()) return;
    setExiting(true);
    exitTimer = window.setTimeout(() => {
      if (!cancelled) props.onDone();
    }, 320);
  };

  onCleanup(() => {
    cancelled = true;
    animDestroy?.();
    animDestroy = undefined;
    if (finishTimer !== undefined) window.clearTimeout(finishTimer);
    if (exitTimer !== undefined) window.clearTimeout(exitTimer);
  });

  onMount(() => {
    const reducedMotion =
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

    // Hard safety cap so splash never blocks shell startup.
    finishTimer = window.setTimeout(finish, reducedMotion ? 260 : 2200);

    if (reducedMotion) return;

    void (async () => {
      try {
        const data = await ipc.getSplashData();
        if (cancelled || !stageRef) return;
        const patched = applySplashColorway(
          data.lottie_json,
          data.colorways,
          props.iconKey,
        );
        const mod = await import("lottie-web/build/player/lottie_light");
        if (cancelled || !stageRef) return;
        const lottie = mod.default ?? mod;
        const anim = lottie.loadAnimation({
          container: stageRef,
          renderer: "svg",
          loop: false,
          autoplay: true,
          animationData: patched,
        });
        if (cancelled) {
          anim.destroy();
          return;
        }
        animDestroy = () => anim.destroy();
        setLoaded(true);
        anim.addEventListener("complete", finish);
      } catch {
        // Fallback SVG wordmark stays visible and finishes cleanly via timer.
      }
    })();
  });

  return (
    <div
      class={`${styles.splashBackdrop} ${exiting() ? styles.splashExiting : ""}`}
      role="status"
      aria-label="Launching nuvioAir"
      onClick={finish}
    >
      <div class={styles.splashStage} ref={stageRef}>
        <Show when={!loaded()}>
          <div class={styles.splashWordmark}>
            <IconBrandMark size={40} />
            <span>nuvioAir</span>
          </div>
        </Show>
      </div>
    </div>
  );
}
