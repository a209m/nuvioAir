import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { LoadingArc, NuvioDialog, NuvioScreen, primitiveStyles, showToast, Switch } from "../components/Primitives";
import {
  IconCheck,
  IconPlay,
  IconRefresh,
  IconSettings,
  IconShield,
  IconTrash,
} from "../core/icons";
import { normalizeError } from "../core/ipc";
import {
  librarySourcesIpc,
  type PluginScraperDto,
  type PluginSettingsResponseDto,
  type PluginsStateDto,
  type PluginTestResultDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./PluginsScreen.module.css";

const PLUGINS_GLOBAL_ENABLED_KEY = "nuvio_plugins_enabled_globally";
const PLUGINS_GROUP_BY_REPO_KEY = "nuvio_plugins_group_by_repo";
const PLUGINS_SAVED_ENABLED_IDS_KEY = "nuvio_plugins_saved_enabled_ids";

function readSavedEnabledIds(): string[] | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(PLUGINS_SAVED_ENABLED_IDS_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string") : null;
  } catch {
    return null;
  }
}

function writeSavedEnabledIds(ids: string[]): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(PLUGINS_SAVED_ENABLED_IDS_KEY, JSON.stringify(ids));
    }
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}

function readPluginBoolPref(key: string, fallback: boolean): boolean {
  try {
    if (typeof localStorage === "undefined") return fallback;
    const raw = localStorage.getItem(key);
    return raw === null ? fallback : raw === "true";
  } catch {
    return fallback;
  }
}

function writePluginBoolPref(key: string, value: boolean): void {
  try {
    if (typeof localStorage !== "undefined") localStorage.setItem(key, String(value));
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}

export function PluginsScreen(props: {
  onToggleFullscreen?: () => void;
  embedded?: boolean;
}) {
  const [state, setState] = createSignal<PluginsStateDto>({ repositories: [], scrapers: [] });
  const [pluginsEnabledGlobally, setPluginsEnabledGlobally] = createSignal(
    readPluginBoolPref(PLUGINS_GLOBAL_ENABLED_KEY, true),
  );
  const [groupByRepo, setGroupByRepo] = createSignal(
    readPluginBoolPref(PLUGINS_GROUP_BY_REPO_KEY, false),
  );
  const [repoUrl, setRepoUrl] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [testingId, setTestingId] = createSignal<string | null>(null);
  const [testResults, setTestResults] = createSignal<Record<string, PluginTestResultDto>>({});

  // Settings modal state
  const [settingsResp, setSettingsResp] = createSignal<PluginSettingsResponseDto | null>(null);
  const [draftValues, setDraftValues] = createSignal<Record<string, unknown>>({});
  const [clearedSecrets, setClearedSecrets] = createSignal<Set<string>>(new Set());
  const [allowTmdbKey, setAllowTmdbKey] = createSignal(false);
  const [allowPrivateNetwork, setAllowPrivateNetwork] = createSignal(false);
  const [savingSettings, setSavingSettings] = createSignal(false);

  let reqSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  const loadPlugins = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const next = await librarySourcesIpc.pluginsList();
      if (!mounted || seq !== reqSeq) return;
      setState(next);
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  createEffect(() => {
    void loadPlugins();
  });

  const scrapersByRepo = createMemo(() => {
    const map = new Map<string, PluginScraperDto[]>();
    for (const s of state().scrapers) {
      const list = map.get(s.repository_url) ?? [];
      list.push(s);
      map.set(s.repository_url, list);
    }
    return map;
  });

  const handleAddRepo = async (e: Event) => {
    e.preventDefault();
    const url = repoUrl().trim();
    if (!url) return;
    setBusy(true);
    setError(null);
    try {
      const next = await librarySourcesIpc.pluginsAddRepo(url);
      if (!mounted) return;
      setState(next);
      setRepoUrl("");
      showToast("Plugin repository added");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setBusy(false);
    }
  };

  const handleRefreshRepo = async (manifestUrl: string) => {
    setError(null);
    try {
      const next = await librarySourcesIpc.pluginsRefresh(manifestUrl);
      if (!mounted) return;
      setState(next);
      showToast("Repository refreshed");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleRemoveRepo = async (manifestUrl: string) => {
    setError(null);
    try {
      const next = await librarySourcesIpc.pluginsRemoveRepo(manifestUrl);
      if (!mounted) return;
      setState(next);
      showToast("Repository removed");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleToggleScraper = async (scraperId: string, enabled: boolean) => {
    try {
      const next = await librarySourcesIpc.pluginsSetScraperEnabled(scraperId, enabled);
      if (!mounted) return;
      setState(next);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleToggleGlobalEnabled = async (checked: boolean) => {
    setPluginsEnabledGlobally(checked);
    writePluginBoolPref(PLUGINS_GLOBAL_ENABLED_KEY, checked);
    const scrapers = state().scrapers;
    if (scrapers.length === 0) return;

    setError(null);
    try {
      let latest: PluginsStateDto | null = null;
      if (!checked) {
        const enabledIds = scrapers.filter((s) => s.enabled).map((s) => s.id);
        writeSavedEnabledIds(enabledIds);
        for (const id of enabledIds) {
          latest = await librarySourcesIpc.pluginsSetScraperEnabled(id, false);
        }
      } else {
        const saved = readSavedEnabledIds();
        const savedSet = saved && saved.length > 0 ? new Set(saved) : null;
        const matchingIds = savedSet
          ? scrapers.filter((s) => savedSet.has(s.id)).map((s) => s.id)
          : [];
        const targetIds = matchingIds.length > 0 ? matchingIds : scrapers.map((s) => s.id);
        for (const id of targetIds) {
          const cur = scrapers.find((s) => s.id === id);
          if (cur && !cur.enabled) {
            latest = await librarySourcesIpc.pluginsSetScraperEnabled(id, true);
          }
        }
      }
      if (mounted && latest) setState(latest);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleTestScraper = async (scraperId: string) => {
    setTestingId(scraperId);
    setError(null);
    try {
      const res = await librarySourcesIpc.pluginsTestScraper(scraperId);
      if (!mounted) return;
      setTestResults((prev) => ({ ...prev, [scraperId]: res }));
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setTestingId(null);
    }
  };

  const openSettings = async (scraper: PluginScraperDto) => {
    setError(null);
    try {
      const resp = await librarySourcesIpc.pluginsGetSettings(scraper.id);
      if (!mounted) return;
      const initial: Record<string, unknown> = {};
      for (const item of resp.items) {
        if (item.is_password || item.field.isPassword) {
          // NEVER populate raw secret value in input state [`P0-06`]
          initial[item.field.key] = "";
        } else if (item.field.type === "toggle") {
          initial[item.field.key] = Boolean(item.value ?? item.field.defaultValue ?? false);
        } else if (item.field.key) {
          initial[item.field.key] = item.value ?? item.field.defaultValue ?? "";
        }
      }
      setDraftValues(initial);
      setClearedSecrets(new Set<string>());
      setAllowTmdbKey(Boolean(resp.allow_tmdb_key));
      setAllowPrivateNetwork(Boolean(resp.allow_private_network));
      setSettingsResp(resp);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleSaveSettings = async (e: Event) => {
    e.preventDefault();
    const current = settingsResp();
    if (!current) return;
    setSavingSettings(true);
    setError(null);
    try {
      const payloadValues: Record<string, unknown> = {};
      for (const item of current.items) {
        const key = item.field.key;
        if (!key || item.field.type === "header" || item.field.type === "info") continue;
        const val = draftValues()[key];
        if (item.is_password || item.field.isPassword) {
          // Send secret only if user entered a replacement value
          if (typeof val === "string" && val.trim().length > 0) {
            payloadValues[key] = val.trim();
          }
        } else {
          payloadValues[key] = val;
        }
      }
      await librarySourcesIpc.pluginsSaveSettings({
        scraper_id: current.scraper_id,
        values: payloadValues,
        cleared_secret_keys: Array.from(clearedSecrets()),
        allow_tmdb_key: allowTmdbKey(),
        allow_private_network: allowPrivateNetwork(),
      });
      if (!mounted) return;
      setSettingsResp(null);
      setDraftValues({});
      await loadPlugins();
      showToast("Scraper settings saved");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setSavingSettings(false);
    }
  };

  const renderScraperRow = (scraper: PluginScraperDto) => {
    const testRes = () => testResults()[scraper.id];
    const isTesting = () => testingId() === scraper.id;
    return (
      <article
        class={styles.scraperRow}
        style={{ opacity: pluginsEnabledGlobally() ? undefined : "0.6" }}
      >
        <div class={styles.scraperTop}>
          <div class={styles.scraperIdentity}>
            <div class={styles.scraperLogo} aria-hidden="true">
              {scraper.name.slice(0, 2).toUpperCase()}
            </div>
            <div style={{ "min-width": 0 }}>
              <h3 class="type-title-medium">{scraper.name}</h3>
              <div class={styles.metaRow}>
                <span class={styles.versionPill}>v{scraper.version}</span>
                <For each={scraper.supported_types}>
                  {(t) => <span class={styles.tag}>{t}</span>}
                </For>
                <Show when={scraper.allow_tmdb_key}>
                  <span class={styles.permBadge}>TMDB Key</span>
                </Show>
                <Show when={scraper.allow_private_network}>
                  <span class={styles.permBadge}>Private LAN</span>
                </Show>
                <Show when={!pluginsEnabledGlobally()}>
                  <span class={styles.permBadge}>Paused globally</span>
                </Show>
              </div>
            </div>
          </div>

          <div class={styles.actionsRow}>
            <Switch
              checked={scraper.enabled}
              ariaLabel={`${scraper.enabled ? "Disable" : "Enable"} ${scraper.name}`}
              onChange={(checked) => void handleToggleScraper(scraper.id, checked)}
            />
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              data-focus-id={`plugin-test-${scraper.id}`}
              disabled={isTesting()}
              onClick={() => void handleTestScraper(scraper.id)}
            >
              <Show when={isTesting()} fallback={<IconPlay size={14} />}>
                <LoadingArc size={14} />
              </Show>
              <span>Test (Matrix 603)</span>
            </button>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              data-focus-id={`plugin-settings-${scraper.id}`}
              onClick={() => void openSettings(scraper)}
            >
              <IconSettings size={14} />
              <span>Settings</span>
            </button>
          </div>
        </div>

        <Show when={scraper.description}>
          <p class="nuvio-body-sm" style={{ margin: 0, color: "var(--text-secondary)" }}>
            {scraper.description}
          </p>
        </Show>

        <Show when={testRes()}>
          {(res) => (
            <div
              class={`${styles.testResult} ${
                res().passed ? styles.testPass : styles.testFail
              }`}
            >
              <span>
                <Show when={res().passed}>
                  <IconCheck size={14} />{" "}
                </Show>
                {res().passed ? "Passed" : "Failed"} · {res().duration_ms}ms ·{" "}
                {res().stream_count} streams (TMDB {res().test_tmdb_id})
              </span>
              <Show when={res().error_message}>
                <span>{res().error_message}</span>
              </Show>
            </div>
          )}
        </Show>
      </article>
    );
  };

  const body = () => (
    <div class={styles.root} data-focus-group="plugins_root">
      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>OVERVIEW</span>
        <section class={styles.overviewCard}>
          <div class={styles.overviewBadges}>
            <span class={primitiveStyles.infoBadge}>
              {state().repositories.length} repos
            </span>
            <span class={primitiveStyles.infoBadge}>
              {state().scrapers.length} providers
            </span>
            <span class={primitiveStyles.infoBadge}>
              {pluginsEnabledGlobally() ? "Plugins enabled" : "Plugins disabled"}
            </span>
          </div>

          <div class={styles.overviewRow}>
            <div class={styles.overviewRowText}>
              <span class={styles.overviewRowTitle}>Enable plugin providers globally</span>
              <span class={styles.overviewRowDesc}>
                Use plugin providers during stream discovery.
              </span>
            </div>
            <Switch
              checked={pluginsEnabledGlobally()}
              ariaLabel="Enable plugin providers globally"
              onChange={(checked) => void handleToggleGlobalEnabled(checked)}
            />
          </div>

          <div class={styles.divider} aria-hidden="true" />

          <div class={styles.overviewRow}>
            <div class={styles.overviewRowText}>
              <span class={styles.overviewRowTitle}>Group plugin providers by repository</span>
              <span class={styles.overviewRowDesc}>
                In Streams, show one provider per repository instead of one per source.
              </span>
            </div>
            <Switch
              checked={groupByRepo()}
              ariaLabel="Group plugin providers by repository"
              onChange={(checked) => {
                setGroupByRepo(checked);
                writePluginBoolPref(PLUGINS_GROUP_BY_REPO_KEY, checked);
              }}
            />
          </div>
        </section>
      </div>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>ADD REPOSITORY</span>
        <section class={styles.addCard}>
          <form class={styles.addForm} onSubmit={(e) => void handleAddRepo(e)}>
            <input
              type="url"
              class={`${styles.input} ${styles.addInput}`}
              aria-label="Plugin manifest URL"
              placeholder="Plugin manifest URL"
              value={repoUrl()}
              onInput={(e) => setRepoUrl(e.currentTarget.value)}
            />
            <button
              type="submit"
              class={`${primitiveStyles.btnPrimary} ${primitiveStyles.btnPrimaryBlock} ${styles.installBtn}`}
              data-focus-id="plugins-add-repo"
              disabled={busy() || !repoUrl().trim()}
            >
              <span>{busy() ? "Installing…" : "Install Plugin Repository"}</span>
            </button>
          </form>
        </section>
      </div>

      <Show when={error()}>
        {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
      </Show>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>INSTALLED REPOSITORIES</span>
        <Show when={!loading()} fallback={<LoadingArc size={28} />}>
          <Show
            when={state().repositories.length > 0}
            fallback={
              <section class={styles.emptyCard}>
                <h3 class={styles.emptyTitle}>No plugin repositories installed yet.</h3>
                <p class={styles.emptyDesc}>
                  Add a repository URL to install provider plugins for stream discovery.
                </p>
              </section>
            }
          >
          <For each={state().repositories}>
            {(repo) => (
              <section class={styles.repoCard}>
                <div class={styles.repoHeader}>
                  <div style={{ "min-width": 0 }}>
                    <h2 class="type-title-large">{repo.name}</h2>
                    <div class={styles.metaRow}>
                      <Show when={repo.version}><span>v{repo.version}</span></Show>
                      <Show when={repo.author}><span>by {repo.author}</span></Show>
                      <span>{repo.scraper_count} scrapers</span>
                    </div>
                  </div>
                  <div class={styles.actionsRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={() => void handleRefreshRepo(repo.manifest_url)}
                    >
                      <IconRefresh size={14} />
                      <span>Refresh</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnDanger}
                      onClick={() => void handleRemoveRepo(repo.manifest_url)}
                    >
                      <IconTrash size={14} />
                      <span>Remove</span>
                    </button>
                  </div>
                </div>
              </section>
            )}
          </For>
          </Show>
        </Show>
      </div>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>
          {groupByRepo() ? "PROVIDERS BY REPOSITORY" : "PROVIDERS"}
        </span>
        <Show
          when={state().scrapers.length > 0}
          fallback={
            <section class={styles.emptyCard}>
              <p class={styles.emptyDesc}>No providers available yet.</p>
            </section>
          }
        >
          <Show
            when={groupByRepo()}
            fallback={<For each={state().scrapers}>{(scraper) => renderScraperRow(scraper)}</For>}
          >
            <For each={state().repositories}>
              {(repo) => {
                const repoScrapers = () => scrapersByRepo().get(repo.manifest_url) ?? [];
                return (
                  <Show when={repoScrapers().length > 0}>
                    <div class={styles.sectionBlock}>
                      <div class={styles.metaRow}>
                        <span class="type-label-large">{repo.name}</span>
                        <span>{repoScrapers().length} providers</span>
                      </div>
                      <For each={repoScrapers()}>{(scraper) => renderScraperRow(scraper)}</For>
                    </div>
                  </Show>
                );
              }}
            </For>
          </Show>
        </Show>
      </div>
    </div>
  );

  return (
    <>
      <Show
        when={props.embedded}
        fallback={
          <NuvioScreen
            title="Plugins"
            subtitle="Sandboxed QuickJS scrapers with per-plugin permissions"
            onBack={() => router.pop()}
            onToggleFullscreen={props.onToggleFullscreen}
          >
            {body()}
          </NuvioScreen>
        }
      >
        {body()}
      </Show>

      {/* Scraper Settings & Security Permissions Dialog */}
      <NuvioDialog
        open={settingsResp() != null}
        title={`${settingsResp()?.scraper_name ?? "Scraper"} Settings`}
        onClose={() => {
          setSettingsResp(null);
          setDraftValues({});
        }}
      >
        <form class={styles.settingsForm} onSubmit={(e) => void handleSaveSettings(e)}>
          <For each={settingsResp()?.items ?? []}>
            {(item) => {
              const isSecret = () => Boolean(item.is_password || item.field.isPassword);
              const isCleared = () => clearedSecrets().has(item.field.key);
              return (
                <Show
                  when={item.field.type !== "header" && item.field.type !== "info"}
                  fallback={
                    <div class={styles.fieldBlock}>
                      <span class="type-label-large">{item.field.label}</span>
                      <Show when={item.field.description}>
                        <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                          {item.field.description}
                        </span>
                      </Show>
                    </div>
                  }
                >
                  <div class={styles.fieldBlock}>
                    <Show when={item.field.type === "toggle"}>
                      <label class={styles.toggle}>
                        <input
                          type="checkbox"
                          checked={Boolean(draftValues()[item.field.key])}
                          onChange={(e) =>
                            setDraftValues((prev) => ({
                              ...prev,
                              [item.field.key]: e.currentTarget.checked,
                            }))
                          }
                        />
                        <span>{item.field.label}</span>
                      </label>
                    </Show>

                    <Show when={item.field.type === "select"}>
                      <label class={styles.fieldBlock}>
                        <span class="nuvio-label-sm" style={{ color: "var(--text-secondary)" }}>
                          {item.field.label}
                        </span>
                        <select
                          class={styles.select}
                          value={String(draftValues()[item.field.key] ?? "")}
                          onChange={(e) =>
                            setDraftValues((prev) => ({
                              ...prev,
                              [item.field.key]: e.currentTarget.value,
                            }))
                          }
                        >
                          <For each={item.field.options ?? []}>
                            {(opt) => <option value={opt.value}>{opt.label}</option>}
                          </For>
                        </select>
                      </label>
                    </Show>

                    <Show when={item.field.type === "text" || (item.field.type !== "toggle" && item.field.type !== "select")}>
                      <label class={styles.fieldBlock}>
                        <span class="nuvio-label-sm" style={{ color: "var(--text-secondary)" }}>
                          {item.field.label}
                        </span>
                        <input
                          type={isSecret() ? "password" : "text"}
                          autocomplete="off"
                          class={styles.input}
                          placeholder={
                            isSecret()
                              ? item.has_value && !isCleared()
                                ? `Saved (${item.secret_hint ?? "••••"}) — enter to replace`
                                : item.field.placeholder ?? "Enter secret value"
                              : item.field.placeholder ?? ""
                          }
                          value={String(draftValues()[item.field.key] ?? "")}
                          onInput={(e) => {
                            const val = e.currentTarget.value;
                            setDraftValues((prev) => ({ ...prev, [item.field.key]: val }));
                            if (isSecret() && val.length > 0 && isCleared()) {
                              setClearedSecrets((prev) => {
                                const next = new Set(prev);
                                next.delete(item.field.key);
                                return next;
                              });
                            }
                          }}
                        />
                      </label>
                      <Show when={isSecret() && item.has_value && !isCleared()}>
                        <button
                          type="button"
                          class={primitiveStyles.btnSecondary}
                          style={{ width: "fit-content" }}
                          onClick={() =>
                            setClearedSecrets((prev) => new Set(prev).add(item.field.key))
                          }
                        >
                          Clear saved secret
                        </button>
                      </Show>
                    </Show>

                    <Show when={item.field.description}>
                      <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                        {item.field.description}
                      </span>
                    </Show>
                  </div>
                </Show>
              );
            }}
          </For>

          {/* Explicit P0-05 opt-in plugin permissions (both default false) */}
          <div class={styles.permBox}>
            <div class={styles.permTitle}>
              <IconShield size={16} />
              <span>Sandbox Permissions</span>
            </div>
            <label class={styles.toggle}>
              <input
                type="checkbox"
                checked={allowTmdbKey()}
                onChange={(e) => setAllowTmdbKey(e.currentTarget.checked)}
              />
              <span>Allow TMDB API Key</span>
            </label>
            <label class={styles.toggle}>
              <input
                type="checkbox"
                checked={allowPrivateNetwork()}
                onChange={(e) => setAllowPrivateNetwork(e.currentTarget.checked)}
              />
              <span>Allow Private/LAN Network</span>
            </label>
          </div>

          <div class={styles.actionsRow} style={{ "justify-content": "flex-end" }}>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => {
                setSettingsResp(null);
                setDraftValues({});
              }}
            >
              Cancel
            </button>
            <button type="submit" class={primitiveStyles.btnPrimary} disabled={savingSettings()}>
              {savingSettings() ? "Saving…" : "Save Settings"}
            </button>
          </div>
        </form>
      </NuvioDialog>
    </>
  );
}
