import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { LoadingArc, NuvioChip, NuvioScreen, primitiveStyles, showToast } from "../components/Primitives";
import { IconEye, IconEyeOff, IconRefresh } from "../core/icons";
import { t } from "../core/i18nReactive";
import { isTauriRuntime, normalizeError } from "../core/ipc";
import {
  librarySourcesIpc,
  resolveArtworkUrl,
  type CalendarEntryDto,
  type CalendarStateDto,
  type CalendarViewModeDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./CalendarScreen.module.css";

const WEEKDAYS_MON = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const IconAgendaToggle = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <rect x="4" y="4" width="16" height="6.5" rx="2" />
    <rect x="4" y="13.5" width="16" height="6.5" rx="2" />
  </svg>
);

const IconChevronLeft = () => (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="m15 18-6-6 6-6" />
  </svg>
);

const IconChevronRight = () => (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="m9 18 6-6-6-6" />
  </svg>
);

function parseAgendaDate(iso: string): { weekday: string; day: string; monthYear: string } {
  const d = new Date(`${iso}T00:00:00Z`);
  if (Number.isNaN(d.getTime())) {
    return { weekday: "", day: iso.slice(8, 10), monthYear: iso.slice(0, 7) };
  }
  return {
    weekday: d.toLocaleDateString(undefined, { weekday: "short", timeZone: "UTC" }),
    day: String(d.getUTCDate()).padStart(2, "0"),
    monthYear: d.toLocaleDateString(undefined, { month: "short", year: "numeric", timeZone: "UTC" }),
  };
}

function monthLabel(year: number, month: number): string {
  const d = new Date(Date.UTC(year, month - 1, 1));
  return d.toLocaleDateString(undefined, { month: "long", year: "numeric", timeZone: "UTC" });
}

function episodeBadge(entry: CalendarEntryDto): { label: string; cls: string } | null {
  if (entry.badge === "PREMIERE" || (entry.episode.season === 1 && entry.episode.episode === 1)) {
    return { label: "Premiere", cls: styles.badgePremiere };
  }
  if (entry.badge === "NEW_SEASON" || entry.episode.episode === 1) {
    return { label: "New Season", cls: styles.badgeNewSeason };
  }
  if (entry.badge === "UPCOMING_DAYS" && entry.days_until != null && entry.days_until >= 0) {
    return {
      label: entry.days_until === 0 ? "Today" : `In ${entry.days_until}d`,
      cls: entry.days_until === 0 ? styles.badgeToday : styles.badgeUpcoming,
    };
  }
  return null;
}

export function CalendarScreen(props: { onToggleFullscreen?: () => void }) {
  const now = new Date();
  const currentYear = now.getUTCFullYear();
  const currentMonth = now.getUTCMonth() + 1;
  const todayIso = now.toISOString().slice(0, 10);
  const [mode, setMode] = createSignal<CalendarViewModeDto>("MONTH");
  const [year, setYear] = createSignal(currentYear);
  const [month, setMonth] = createSignal(currentMonth);
  const [state, setState] = createSignal<CalendarStateDto | null>(null);
  const [selectedIso, setSelectedIso] = createSignal<string>(todayIso);
  const [blurSpoilers, setBlurSpoilers] = createSignal(true);
  const [loading, setLoading] = createSignal(true);
  const [refreshing, setRefreshing] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let reqSeq = 0;
  let mounted = true;
  let didAutoRefresh = false;
  onCleanup(() => {
    mounted = false;
  });

  const handleRefresh = async (showNotification = true) => {
    const seq = ++reqSeq;
    setRefreshing(true);
    setError(null);
    try {
      const res = await librarySourcesIpc.calendarRefresh(mode(), year(), month());
      if (!mounted || seq !== reqSeq) return;
      setState(res);
      if (res.today_iso && !res.cells.some((c) => c.date_iso === selectedIso())) {
        setSelectedIso(res.today_iso);
      }
      if (showNotification) showToast("Calendar refreshed");
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) {
        setRefreshing(false);
        setLoading(false);
      }
    }
  };

  const loadCalendar = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const res = await librarySourcesIpc.calendarGet(mode(), year(), month());
      if (!mounted || seq !== reqSeq) return;
      setState(res);
      if (res.today_iso && !res.cells.some((c) => c.date_iso === selectedIso())) {
        setSelectedIso(res.today_iso);
      }
      if (isTauriRuntime() && !res.has_refreshed && !didAutoRefresh) {
        didAutoRefresh = true;
        void handleRefresh(false);
      }
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  createEffect(() => {
    void mode();
    void year();
    void month();
    void loadCalendar();
  });

  const shiftMonth = (delta: -1 | 1) => {
    const next = new Date(Date.UTC(year(), month() - 1 + delta, 1));
    setYear(next.getUTCFullYear());
    setMonth(next.getUTCMonth() + 1);
  };

  const weekdayHeaders = createMemo(() => {
    const first = state()?.first_day_of_week ?? 1; // 1=Mon..7=Sun
    const offset = (first - 1 + 7) % 7;
    return [...WEEKDAYS_MON.slice(offset), ...WEEKDAYS_MON.slice(0, offset)];
  });

  const selectedDayEntries = createMemo(() => {
    const cell = state()?.cells.find((c) => c.date_iso === selectedIso());
    return cell?.entries ?? [];
  });

  const isEmptyCalendar = createMemo(
    () =>
      !loading() &&
      !error() &&
      year() === currentYear &&
      month() === currentMonth &&
      (state()?.agenda_days.length ?? 0) === 0 &&
      !(state()?.cells ?? []).some((c) => c.entries.length > 0),
  );

  const jumpToToday = () => {
    setYear(currentYear);
    setMonth(currentMonth);
    setSelectedIso(state()?.today_iso || todayIso);
  };

  const openEpisode = (entry: CalendarEntryDto) => {
    router.push({
      name: "Detail",
      type: entry.content_type || "series",
      id: entry.content_id,
      title: entry.name,
      episodeFocus: {
        videoId: entry.episode.video_id,
        seasonNumber: entry.episode.season,
        episodeNumber: entry.episode.episode,
      },
    });
  };

  const renderEntryCard = (entry: CalendarEntryDto) => {
    const thumb = resolveArtworkUrl(entry.episode.thumbnail ?? entry.background ?? entry.poster);
    const shouldBlur = () => blurSpoilers() && !entry.watched;
    const badge = () => episodeBadge(entry);
    return (
      <button
        type="button"
        class={`${styles.entryCard} nuvio-card-depth`}
        data-focus-id={`cal-ep-${entry.key}`}
        onClick={() => openEpisode(entry)}
      >
        <Show
          when={thumb}
          fallback={
            <div class={styles.thumbFallback}>
              S{String(entry.episode.season).padStart(2, "0")} · E{String(entry.episode.episode).padStart(2, "0")}
            </div>
          }
        >
          {(src) => (
            <img
              class={`${styles.thumbImg} ${shouldBlur() ? styles.thumbBlurred : ""}`}
              src={src()}
              alt={entry.episode.title ?? entry.name}
              loading="lazy"
            />
          )}
        </Show>
        <div class={styles.entryScrim} aria-hidden="true" />
        <Show when={badge()}>
          {(b) => <span class={`${styles.badge} ${b().cls}`}>{b().label}</span>}
        </Show>
        <div class={styles.entryText}>
          <span class={styles.entryCode}>
            S{String(entry.episode.season).padStart(2, "0")} · E{String(entry.episode.episode).padStart(2, "0")}
          </span>
          <span class={styles.entryTitle}>{entry.name}</span>
          <Show when={entry.episode.title}>
            <span class={styles.entryEpTitle}>
              {shouldBlur() ? "Spoiler blur active" : entry.episode.title}
            </span>
          </Show>
        </div>
      </button>
    );
  };

  return (
    <NuvioScreen
      title={t("calendar_title")}
      onBack={() => router.pop()}
      onToggleFullscreen={props.onToggleFullscreen}
      actions={
        <button
          type="button"
          class={primitiveStyles.iconActionBtn}
          data-focus-id="cal-agenda-toggle"
          aria-label={mode() === "MONTH" ? "Switch to agenda view" : "Switch to month view"}
          title={mode() === "MONTH" ? "Agenda view" : "Month view"}
          aria-pressed={mode() === "AGENDA"}
          onClick={() => {
            if (isEmptyCalendar() && isTauriRuntime()) {
              void handleRefresh();
            } else {
              setMode((m) => (m === "MONTH" ? "AGENDA" : "MONTH"));
            }
          }}
        >
          <IconAgendaToggle />
        </button>
      }
    >
      <div class={styles.root} data-focus-group="calendar_root">
        <Show when={!isEmptyCalendar()}>
          <div class={styles.toolbar}>
          <div class={styles.row}>
            <div class={styles.row} role="tablist" aria-label="Calendar view mode">
              <NuvioChip focusId="cal-mode-month" active={mode() === "MONTH"} onClick={() => setMode("MONTH")}>
                Month
              </NuvioChip>
              <NuvioChip focusId="cal-mode-agenda" active={mode() === "AGENDA"} onClick={() => setMode("AGENDA")}>
                Agenda
              </NuvioChip>
            </div>
            <NuvioChip
              focusId="cal-spoiler-blur"
              active={blurSpoilers()}
              onClick={() => setBlurSpoilers((v) => !v)}
            >
              <Show when={blurSpoilers()} fallback={<IconEye size={15} />}>
                <IconEyeOff size={15} />
              </Show>
              <span>Spoiler blur</span>
            </NuvioChip>
            <button
              type="button"
              class={styles.navIconBtn}
              data-focus-id="cal-refresh"
              aria-label="Refresh calendar"
              title="Refresh"
              disabled={refreshing()}
              onClick={() => void handleRefresh()}
            >
              <IconRefresh size={16} />
            </button>
          </div>

          <Show when={mode() === "MONTH"}>
            <div class={styles.row}>
              <button
                type="button"
                class={styles.navIconBtn}
                aria-label="Previous month"
                onClick={() => shiftMonth(-1)}
              >
                <span class={styles.dirIcon}><IconChevronLeft /></span>
              </button>
              <NuvioChip
                focusId="cal-today"
                active={year() === currentYear && month() === currentMonth}
                onClick={jumpToToday}
              >
                Today
              </NuvioChip>
              <span class={`type-title-large ${styles.monthTitle}`}>
                {monthLabel(year(), month())}
              </span>
              <button
                type="button"
                class={styles.navIconBtn}
                aria-label="Next month"
                onClick={() => shiftMonth(1)}
              >
                <span class={styles.dirIcon}><IconChevronRight /></span>
              </button>
            </div>
          </Show>
        </div>
        </Show>

        <Show when={error()}>
          {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
        </Show>

        <Show when={!loading()} fallback={<LoadingArc size={28} />}>
          <Show
            when={!isEmptyCalendar()}
            fallback={
              <div class={styles.emptyCard}>
                <span class={styles.emptyTitle}>No upcoming episodes</span>
                <span class={styles.emptySubtitle}>
                  New episodes of series in your library and the shows you are watching appear here
                </span>
              </div>
            }
          >
          <Show
            when={mode() === "MONTH"}
            fallback={
              <div class={styles.agendaList}>
                <Show
                  when={(state()?.agenda_days.length ?? 0) > 0}
                  fallback={
                    <div class={styles.detailPanel}>
                      <span class="type-title-medium">No scheduled episodes</span>
                      <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                        Add TV series to your Library or refresh the calendar.
                      </span>
                    </div>
                  }
                >
                  <For each={state()?.agenda_days ?? []}>
                    {(day) => {
                      const parts = parseAgendaDate(day.date_iso);
                      const isToday = () => day.date_iso === state()?.today_iso;
                      return (
                        <section class={styles.agendaDay}>
                          <div class={styles.dateBadge}>
                            <span class={styles.dateWeekday}>{parts.weekday}</span>
                            <span class={`${styles.dateDayNum} ${isToday() ? styles.dateDayNumToday : ""}`}>
                              {parts.day}
                            </span>
                            <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                              {parts.monthYear}
                            </span>
                          </div>
                          <div class={styles.agendaCards}>
                            <For each={day.entries}>{(entry) => renderEntryCard(entry)}</For>
                          </div>
                        </section>
                      );
                    }}
                  </For>
                </Show>
              </div>
            }
          >
            <div class={styles.monthLayout}>
              <div class={styles.calendarCard}>
                <div class={styles.weekdayRow}>
                  <For each={weekdayHeaders()}>
                    {(w) => <span class={styles.weekdayLabel}>{w}</span>}
                  </For>
                </div>
                <div class={styles.grid42}>
                  <For each={(state()?.cells ?? []).slice(0, 42)}>
                    {(cell) => {
                      const bg = resolveArtworkUrl(cell.background ?? cell.poster);
                      const isSelected = () => selectedIso() === cell.date_iso;
                      return (
                        <button
                          type="button"
                          data-focus-id={`cal-day-${cell.date_iso}`}
                          class={`${styles.cell} ${!cell.in_month ? styles.cellOutside : ""} ${
                            isSelected() ? styles.cellSelected : ""
                          }`}
                          onClick={() => setSelectedIso(cell.date_iso)}
                        >
                          <Show when={bg}>
                            {(src) => (
                              <>
                                <img
                                  class={`${styles.cellBg} ${!cell.in_month ? styles.cellBgOutside : ""}`}
                                  src={src()}
                                  alt=""
                                  loading="lazy"
                                />
                                <div class={styles.cellTopScrim} aria-hidden="true" />
                              </>
                            )}
                          </Show>
                          <span class={`${styles.dayNum} ${cell.is_today ? styles.dayNumToday : ""}`}>
                            {cell.day_of_month}
                          </span>
                          <Show when={cell.overflow > 0}>
                            <span class={styles.overflowPill}>+{cell.overflow}</span>
                          </Show>
                        </button>
                      );
                    }}
                  </For>
                </div>
              </div>

              <aside class={styles.detailPanel} aria-label="Selected day details">
                <h2 class="type-title-large">{selectedIso()}</h2>
                <Show
                  when={selectedDayEntries().length > 0}
                  fallback={
                    <p class="nuvio-body-sm" style={{ margin: 0, color: "var(--text-muted)" }}>
                      No episodes airing on this date.
                    </p>
                  }
                >
                  <For each={selectedDayEntries()}>{(entry) => renderEntryCard(entry)}</For>
                </Show>
              </aside>
            </div>
          </Show>
          </Show>
        </Show>
      </div>
    </NuvioScreen>
  );
}
