export type PosterActionId =
  | "open_details"
  | "add_library"
  | "toggle_watched"
  | "remove_library";

export type PosterActionTone = "default" | "danger";

export interface PosterActionItem {
  id: PosterActionId;
  label: string;
  tone: PosterActionTone;
  active?: boolean;
}

export interface BuildPosterActionsInput {
  inLibrary: boolean;
  watched: boolean;
  canOpenDetails: boolean;
  canAddToLibrary: boolean;
  canToggleWatched: boolean;
  canRemoveFromLibrary: boolean;
}

export function buildPosterOverlayActions(
  input: BuildPosterActionsInput,
): PosterActionItem[] {
  const actions: PosterActionItem[] = [];
  if (input.canOpenDetails) {
    actions.push({ id: "open_details", label: "Open details", tone: "default" });
  }
  if (!input.inLibrary && input.canAddToLibrary) {
    actions.push({ id: "add_library", label: "Add to Library", tone: "default" });
  }
  if (input.canToggleWatched) {
    actions.push({
      id: "toggle_watched",
      label: input.watched ? "Mark as unwatched" : "Mark as watched",
      tone: "default",
      active: input.watched,
    });
  }
  if (input.inLibrary && input.canRemoveFromLibrary) {
    actions.push({
      id: "remove_library",
      label: "Remove from Library",
      tone: "danger",
    });
  }
  return actions;
}

export function formatPosterOverlaySubtitle(
  type: string,
  releaseInfo: string | null | undefined,
  imdbRating: string | null | undefined,
): string {
  const parts: string[] = [];
  const normType = type.trim().toUpperCase();
  if (normType) parts.push(normType);

  const release = releaseInfo?.trim() ?? "";
  if (release) parts.push(release);

  const rating = imdbRating?.trim() ?? "";
  if (rating) {
    parts.push(/^imdb\b/i.test(rating) ? rating : `IMDb ${rating}`);
  }
  return parts.join(" · ");
}

export function resolvePosterOverlayCandidates(
  primary?: string | null,
  fallback?: string | null,
): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of [primary, fallback]) {
    const trimmed = raw?.trim() ?? "";
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export interface AnchorRectLike {
  left: number;
  top: number;
  width: number;
  height: number;
}

export type PosterMenuPlacement = "right" | "left" | "bottom" | "top";

export interface AnchoredPosterLayoutInput {
  anchor: AnchorRectLike;
  viewportWidth: number;
  viewportHeight: number;
  scale: number;
  sidebarInset: number;
  isRtl: boolean;
  aspect: "poster" | "square" | "landscape";
  menuWidth: number;
  menuHeight: number;
}

export interface AnchoredPosterLayout {
  posterLeft: number;
  posterTop: number;
  posterWidth: number;
  posterHeight: number;
  menuLeft: number;
  menuTop: number;
  menuWidth: number;
  menuPlacement: PosterMenuPlacement;
  fromDx: number;
  fromDy: number;
  fromScale: number;
}

const clamp = (val: number, min: number, max: number) => Math.max(min, Math.min(max, val));

export function computeAnchoredPosterOverlayLayout(
  input: AnchoredPosterLayoutInput,
): AnchoredPosterLayout {
  const { anchor, viewportWidth, viewportHeight, scale, sidebarInset, isRtl, aspect } = input;
  const margin = 16 * scale;
  const gap = 18 * scale;
  const minLeft = margin + (isRtl ? 0 : sidebarInset);
  const maxRight = Math.max(minLeft + 120, viewportWidth - margin - (isRtl ? sidebarInset : 0));
  const availableW = Math.max(120, maxRight - minLeft);
  const availableH = Math.max(160, viewportHeight - margin * 2);
  const ratio = aspect === "square" ? 1 : aspect === "landscape" ? 1.77 : 0.675;

  let posterW =
    aspect === "square"
      ? clamp(anchor.width * 1.12, 196 * scale, 232 * scale)
      : aspect === "landscape"
        ? clamp(anchor.width * 1.1, 260 * scale, Math.min(332 * scale, availableW))
        : clamp(anchor.width * 1.12, 184 * scale, 224 * scale);
  posterW = Math.min(posterW, availableW);
  let posterH = posterW / ratio;
  if (posterH > availableH) {
    posterH = availableH;
    posterW = posterH * ratio;
  }

  const menuW = Math.min(input.menuWidth, availableW);
  const menuH = Math.min(input.menuHeight, availableH);
  const cx = anchor.left + anchor.width / 2;
  const cy = anchor.top + anchor.height / 2;

  let posterLeft = clamp(cx - posterW / 2, minLeft, Math.max(minLeft, maxRight - posterW));
  let posterTop = clamp(cy - posterH / 2, margin, Math.max(margin, viewportHeight - margin - posterH));
  let menuPlacement: PosterMenuPlacement;
  let menuLeft: number;
  let menuTop: number;

  if (posterW + gap + menuW <= availableW) {
    const spaceRight = maxRight - (posterLeft + posterW + gap);
    const spaceLeft = posterLeft - gap - minLeft;
    if (isRtl) {
      menuPlacement =
        spaceLeft >= menuW ? "left" : spaceRight >= menuW ? "right" : spaceRight > spaceLeft ? "right" : "left";
    } else {
      menuPlacement =
        spaceRight >= menuW ? "right" : spaceLeft >= menuW ? "left" : spaceLeft > spaceRight ? "left" : "right";
    }
    if (menuPlacement === "left") {
      posterLeft = Math.max(posterLeft, minLeft + menuW + gap);
      menuLeft = posterLeft - gap - menuW;
    } else {
      posterLeft = Math.min(posterLeft, maxRight - menuW - gap - posterW);
      menuLeft = posterLeft + posterW + gap;
    }
    menuTop = clamp(posterTop + (posterH - menuH) / 2, margin, Math.max(margin, viewportHeight - margin - menuH));
  } else {
    const maxStackPosterH = availableH - gap - menuH;
    if (posterH > maxStackPosterH && maxStackPosterH >= 96 * scale) {
      const targetH = Math.max(maxStackPosterH, (132 * scale) / ratio);
      posterH = Math.min(posterH, targetH);
      posterW = Math.min(availableW, posterH * ratio);
      posterH = posterW / ratio;
    }
    posterLeft = clamp(cx - posterW / 2, minLeft, Math.max(minLeft, maxRight - posterW));
    posterTop = clamp(cy - posterH / 2, margin, Math.max(margin, viewportHeight - margin - posterH));
    const spaceBottom = viewportHeight - margin - (posterTop + posterH + gap);
    const spaceTop = posterTop - gap - margin;
    menuPlacement =
      spaceBottom >= menuH
        ? "bottom"
        : spaceTop >= menuH
          ? "top"
          : cy <= viewportHeight / 2
            ? "bottom"
            : "top";
    if (menuPlacement === "bottom") {
      posterTop = clamp(posterTop, margin, Math.max(margin, viewportHeight - margin - menuH - gap - posterH));
      menuTop = clamp(posterTop + posterH + gap, margin, Math.max(margin, viewportHeight - margin - menuH));
    } else {
      posterTop = clamp(posterTop, Math.min(viewportHeight - margin - posterH, margin + menuH + gap), Math.max(margin, viewportHeight - margin - posterH));
      menuTop = clamp(posterTop - gap - menuH, margin, Math.max(margin, viewportHeight - margin - menuH));
    }
    menuLeft = clamp(posterLeft + (posterW - menuW) / 2, minLeft, Math.max(minLeft, maxRight - menuW));
  }

  return {
    posterLeft: Math.round(posterLeft),
    posterTop: Math.round(posterTop),
    posterWidth: Math.round(posterW),
    posterHeight: Math.round(posterH),
    menuLeft: Math.round(menuLeft),
    menuTop: Math.round(menuTop),
    menuWidth: Math.round(menuW),
    menuPlacement,
    fromDx: Math.round(cx - (posterLeft + posterW / 2)),
    fromDy: Math.round(cy - (posterTop + posterH / 2)),
    fromScale: clamp(anchor.width / Math.max(1, posterW), 0.75, 1.05),
  };
}
