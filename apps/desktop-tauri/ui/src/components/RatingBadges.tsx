import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import {
  DEFAULT_RATING_ORDER,
  type MetaExternalRatingDto,
} from "../core/discoveryIpc";
import { acquireOverlay, releaseOverlay } from "./Primitives";
import { IconStar, IconStarOutline } from "../core/icons";
import { router } from "../core/router";
import styles from "./RatingBadges.module.css";

export type RottenTomatoesBadge = "CERTIFIED_FRESH" | "FRESH" | "ROTTEN";
export type AudienceBadge = "VERIFIED_HOT" | "POPCORN" | "SPILLED";

export const RATING_ASSET_PATHS = {
  imdb: "/ratings/rating_imdb.png",
  tmdb: "/ratings/rating_tmdb.png",
  tmdb_small: "/ratings/rating_tmdb_small.png",
  rotten_tomatoes: "/ratings/rating_rotten_tomatoes.png",
  rotten_tomatoes_certified: "/ratings/rating_rotten_tomatoes_certified.png",
  rotten_tomatoes_rotten: "/ratings/rating_rotten_tomatoes_rotten.png",
  audience_score: "/ratings/rating_audience_score.png",
  audience_stale: "/ratings/rating_audience_stale.png",
  audience_verified_hot: "/ratings/rating_audience_verified_hot.png",
  metacritic: "/ratings/rating_metacritic.png",
  trakt: "/ratings/rating_trakt.png",
  letterboxd: "/ratings/rating_letterboxd.png",
  mal: "/ratings/rating_mal.png",
} as const;

export function normalizeRatingSource(raw: string): string {
  const s = raw.trim().toLowerCase();
  if (s === "popcorn" || s === "audience" || s === "tomatoesaudience") return "audience";
  if (s === "myanimelist" || s === "mal") return "mal";
  if (s === "rt" || s === "rotten_tomatoes" || s === "tomatoes") return "tomatoes";
  if (s === "roger_ebert" || s === "ebert" || s === "rogerebert") return "rogerebert";
  if (s === "mdblist" || s === "mdb") return "mdblist";
  return s;
}

export function getTomatoesStatus(value: number, isCertified: boolean): RottenTomatoesBadge {
  if (isCertified && value >= 70) return "CERTIFIED_FRESH";
  if (value >= 60) return "FRESH";
  return "ROTTEN";
}

export function getAudienceStatus(value: number, isCertified: boolean): AudienceBadge {
  if (isCertified && value >= 80) return "VERIFIED_HOT";
  if (value >= 60) return "POPCORN";
  return "SPILLED";
}

function formatRatingValue(source: string, value: number): string {
  switch (source) {
    case "imdb":
    case "mal":
      return value.toFixed(1);
    case "letterboxd": {
      const normalized = value > 5.01 ? value / 20 : value;
      return normalized.toFixed(1);
    }
    case "tomatoes":
    case "audience":
      return `${Math.round(value)}%`;
    case "tmdb":
    case "metacritic":
    case "trakt":
    default:
      return `${Math.round(value)}`;
  }
}

function labelForSource(source: string, rtStatus?: RottenTomatoesBadge, audStatus?: AudienceBadge): string {
  if (source === "tomatoes") {
    return rtStatus === "CERTIFIED_FRESH"
      ? "Certified Fresh"
      : rtStatus === "FRESH"
        ? "Fresh"
        : "Rotten";
  }
  if (source === "audience") {
    return audStatus === "VERIFIED_HOT"
      ? "Verified Hot"
      : audStatus === "POPCORN"
        ? "Audience Score"
        : "Stale";
  }
  const map: Record<string, string> = {
    imdb: "IMDb",
    tmdb: "TMDB",
    metacritic: "Metacritic",
    trakt: "Trakt",
    letterboxd: "Letterboxd",
    mal: "MyAnimeList",
  };
  return map[source] ?? source.toUpperCase();
}

function assetForRating(
  source: string,
  rtStatus?: RottenTomatoesBadge,
  audStatus?: AudienceBadge,
  useLargeTmdbLogo?: boolean,
): string | null {
  switch (source) {
    case "imdb":
      return RATING_ASSET_PATHS.imdb;
    case "tmdb":
      return useLargeTmdbLogo ? RATING_ASSET_PATHS.tmdb : RATING_ASSET_PATHS.tmdb_small;
    case "trakt":
      return RATING_ASSET_PATHS.trakt;
    case "letterboxd":
      return RATING_ASSET_PATHS.letterboxd;
    case "mal":
      return RATING_ASSET_PATHS.mal;
    case "metacritic":
      return RATING_ASSET_PATHS.metacritic;
    case "tomatoes":
      if (rtStatus === "CERTIFIED_FRESH") return RATING_ASSET_PATHS.rotten_tomatoes_certified;
      if (rtStatus === "ROTTEN") return RATING_ASSET_PATHS.rotten_tomatoes_rotten;
      return RATING_ASSET_PATHS.rotten_tomatoes;
    case "audience":
      if (audStatus === "VERIFIED_HOT") return RATING_ASSET_PATHS.audience_verified_hot;
      if (audStatus === "SPILLED") return RATING_ASSET_PATHS.audience_stale;
      return RATING_ASSET_PATHS.audience_score;
    default:
      return null;
  }
}

function sourceValueClass(source: string): string {
  switch (source) {
    case "imdb":
      return styles.valImdb;
    case "tmdb":
      return styles.valTmdb;
    case "trakt":
      return styles.valTrakt;
    case "letterboxd":
      return styles.valLetterboxd;
    case "mal":
      return styles.valMal;
    case "tomatoes":
      return styles.valTomato;
    case "audience":
      return styles.valAudience;
    case "metacritic":
      return styles.valMetacritic;
    default:
      return styles.valueText;
  }
}

export function RatingBadges(props: {
  ratings: readonly MetaExternalRatingDto[];
  ratingOrder?: readonly string[];
  maxItems?: number;
  compact?: boolean;
  useLargeTmdbLogo?: boolean;
}) {
  const ordered = createMemo(() => {
    const order = props.ratingOrder && props.ratingOrder.length > 0
      ? props.ratingOrder.map(normalizeRatingSource)
      : [...DEFAULT_RATING_ORDER];
    const rank = new Map(order.map((k, idx) => [k, idx]));
    const normalized = props.ratings
      .filter((r) => Number.isFinite(r.value) && r.value > 0)
      .map((r) => ({ ...r, normSource: normalizeRatingSource(r.source) }))
      .filter((r) => assetForRating(r.normSource) !== null);
    normalized.sort(
      (a, b) => (rank.get(a.normSource) ?? 99) - (rank.get(b.normSource) ?? 99),
    );
    return props.maxItems ? normalized.slice(0, props.maxItems) : normalized;
  });

  return (
    <Show when={ordered().length > 0}>
      <div
        class={`${styles.row} ${props.compact ? styles.compactRow : ""}`}
        aria-label="External ratings"
      >
        <For each={ordered()}>
          {(entry) => {
            const rtStatus =
              entry.normSource === "tomatoes"
                ? getTomatoesStatus(entry.value, entry.is_certified)
                : undefined;
            const audStatus =
              entry.normSource === "audience"
                ? getAudienceStatus(entry.value, entry.is_certified)
                : undefined;
            const certified = rtStatus === "CERTIFIED_FRESH" || audStatus === "VERIFIED_HOT";
            const label = labelForSource(entry.normSource, rtStatus, audStatus);
            const iconSrc = assetForRating(
              entry.normSource,
              rtStatus,
              audStatus,
              props.useLargeTmdbLogo,
            );
            return (
              <span
                class={styles.badge}
                title={`${label}: ${formatRatingValue(entry.normSource, entry.value)}`}
                data-rating-source={entry.normSource}
                data-rating-status={rtStatus ?? audStatus ?? "standard"}
              >
                <Show when={iconSrc}>
                  {(src) => (
                    <img
                      src={src()}
                      alt={label}
                      loading="lazy"
                      decoding="async"
                      class={`${styles.badgeIcon} ${
                        entry.normSource === "imdb" ? styles.badgeIconImdb : ""
                      } ${certified ? styles.badgeIconLarge : ""}`}
                    />
                  )}
                </Show>
                <span class={`${styles.valueText} ${sourceValueClass(entry.normSource)}`}>
                  {formatRatingValue(entry.normSource, entry.value)}
                </span>
              </span>
            );
          }}
        </For>
      </div>
    </Show>
  );
}

/* Interactive personal RatingChip (RatingChip.kt:79-151 — r 6dp, 8x4dp padding, borderless, 144deg twirl) */
export function RatingChip(props: {
  rating: number | null;
  title?: string;
  disabled?: boolean;
  focusId?: string;
  onRate: (rating: number | null) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [burstKey, setBurstKey] = createSignal(0);

  createEffect(() => {
    if (!open()) return;
    acquireOverlay();
    const unreg = router.registerBackHandler(() => {
      setOpen(false);
      return true;
    });
    onCleanup(() => {
      unreg();
      releaseOverlay();
    });
  });

  const applyRating = (value: number | null) => {
    setBurstKey((k) => k + 1);
    props.onRate(value);
    setOpen(false);
  };

  return (
    <>
      <button
        type="button"
        data-focus-id={props.focusId}
        disabled={props.disabled}
        class={`${styles.ratingChip} ${props.rating != null ? styles.ratingChipRated : ""}`}
        aria-label={props.rating != null ? `Your rating ${props.rating} out of 10` : "Rate title"}
        onClick={() => setOpen(true)}
      >
        <span
          class={`${styles.ratingStarWrap} ${burstKey() > 0 ? styles.ratingStarBurst : ""}`}
          data-burst={burstKey()}
          aria-hidden="true"
        >
          <Show when={props.rating != null} fallback={<IconStarOutline size={14} />}>
            <IconStar size={14} />
          </Show>
        </span>
        <span>{props.rating != null ? `${props.rating}` : "Rate"}</span>
      </button>

      <Show when={open()}>
        <div
          class={styles.pickerBackdrop}
          data-focus-zone="overlay"
          onClick={(e) => {
            if (e.target === e.currentTarget) setOpen(false);
          }}
        >
          <div class={`${styles.pickerCard} nuvio-surface-edge`} role="dialog" aria-modal="true" aria-label="Rate this title">
            <h3 class={styles.pickerTitle}>{props.title ? `Rate ${props.title}` : "Your rating"}</h3>
            <div class={styles.pickerGrid}>
              <For each={[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]}>
                {(n) => (
                  <button
                    type="button"
                    class={`${styles.pickerNum} ${props.rating === n ? styles.pickerNumActive : ""}`}
                    onClick={() => applyRating(n)}
                  >
                    {n}
                  </button>
                )}
              </For>
            </div>
            <div class={styles.pickerFooter}>
              <Show when={props.rating != null}>
                <button
                  type="button"
                  class={styles.ratingChip}
                  onClick={() => applyRating(null)}
                >
                  Clear
                </button>
              </Show>
              <button
                type="button"
                class={styles.ratingChip}
                onClick={() => setOpen(false)}
              >
                Close
              </button>
            </div>
          </div>
        </div>
      </Show>
    </>
  );
}
