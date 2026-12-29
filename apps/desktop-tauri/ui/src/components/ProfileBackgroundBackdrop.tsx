import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import { protocolUrl } from "../core/ipc";
import { hasEntitlement, resolveMediaAssetUrl } from "../core/phase2Helpers";
import type {
  MemberAccessDto,
  ProfileBackgroundItemDto,
  ProfileSummary,
} from "../core/types";
import { ProfileMeshBackground } from "./ProfileMeshBackground";
import styles from "./ProfileBackgroundBackdrop.module.css";

interface ProfileBackgroundBackdropProps {
  profile: ProfileSummary | null;
  colorOverride?: string | null;
  memberAccess?: MemberAccessDto | null;
  backgrounds?: readonly ProfileBackgroundItemDto[];
  paused?: boolean;
}

export function ProfileBackgroundBackdrop(props: ProfileBackgroundBackdropProps) {
  let rootRef: HTMLDivElement | undefined;
  const [isPortrait, setIsPortrait] = createSignal(false);
  const [failedUrl, setFailedUrl] = createSignal<string | null>(null);

  createEffect(() => {
    const el = rootRef;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (!rect || rect.width <= 0 || rect.height <= 0) return;
      setIsPortrait(rect.height > rect.width);
    });
    ro.observe(el);
    onCleanup(() => ro.disconnect());
  });

  const canShowBackground = createMemo(() =>
    hasEntitlement(props.memberAccess, "PROFILE_BACKGROUNDS"),
  );

  const backgroundSrc = createMemo(() => {
    if (!canShowBackground()) return null;
    const p = props.profile;
    if (!p) return null;
    if (p.profile_background_id && props.backgrounds?.length) {
      const item = props.backgrounds.find((b) => b.id === p.profile_background_id);
      if (item) {
        const path =
          isPortrait() && item.portrait_asset_path
            ? item.portrait_asset_path
            : item.asset_path;
        return protocolUrl("nuvio-asset", path);
      }
    }
    if (p.profile_background_url) {
      return resolveMediaAssetUrl(p.profile_background_url, (path) =>
        protocolUrl("nuvio-asset", path),
      );
    }
    return null;
  });

  createEffect(() => {
    // Reset failed URL whenever target background changes.
    backgroundSrc();
    setFailedUrl(null);
  });

  const effectiveColor = createMemo(
    () => props.colorOverride ?? props.profile?.avatar_color_hex ?? "#1E88E5",
  );
  const visibleImageSrc = createMemo(() => {
    const src = backgroundSrc();
    return src && src !== failedUrl() ? src : null;
  });

  return (
    <div ref={(el) => (rootRef = el)} class={styles.backdrop} aria-hidden="true">
      <ProfileMeshBackground color={effectiveColor()} paused={props.paused} />
      <div
        class={`${styles.imageLayer} ${
          visibleImageSrc() ? styles.imageLayerVisible : ""
        }`}
      >
        <Show when={visibleImageSrc()}>
          {(src) => (
            <img
              src={src()}
              alt=""
              class={styles.bgImage}
              onError={() => setFailedUrl(src())}
            />
          )}
        </Show>
      </div>
      <div class={styles.scrim} />
    </div>
  );
}
