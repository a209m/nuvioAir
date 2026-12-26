import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  NuvioScreen,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import { IconCopy, IconEdit, IconFolder, IconPlus, IconTrash } from "../core/icons";
import { ipc, normalizeError } from "../core/ipc";
import {
  enforcePinnedAtTop,
  librarySourcesIpc,
  resolveArtworkUrl,
  TMDB_COLLECTION_PRESETS,
  TRAKT_LIST_SORTS,
  type CollectionFolderDto,
  type CollectionImportResultDto,
  type CollectionModelDto,
  type CollectionSourceDto,
  type FolderTileShapeDto,
  type FolderViewModeDto,
  type TmdbCollectionFiltersDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./CollectionsScreen.module.css";

const IconChevronUp = () => (
  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="m18 15-6-6-6 6" />
  </svg>
);

const IconChevronDown = () => (
  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="m6 9 6 6 6-6" />
  </svg>
);

const EMPTY_FILTERS: TmdbCollectionFiltersDto = {};

function formatSourceCount(count: number): string {
  return `${count} ${count === 1 ? "source" : "sources"}`;
}

function formatTileShape(shape: string): string {
  if (!shape) return "";
  return shape.charAt(0).toUpperCase() + shape.slice(1);
}

export function CollectionsScreen(props: { onToggleFullscreen?: () => void }) {
  const [collections, setCollections] = createSignal<CollectionModelDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);

  // Create / Edit modal
  const [editorOpen, setEditorOpen] = createSignal(false);
  const [editId, setEditId] = createSignal<string | null>(null);
  const [title, setTitle] = createSignal("");
  const [backdropUrl, setBackdropUrl] = createSignal("");
  const [pinToTop, setPinToTop] = createSignal(false);
  const [viewMode, setViewMode] = createSignal<FolderViewModeDto>("TABBED_GRID");
  const [showAllTab, setShowAllTab] = createSignal(true);
  const [folders, setFolders] = createSignal<CollectionFolderDto[]>([]);

  // Active folder/source draft
  const [draftFolderTitle, setDraftFolderTitle] = createSignal("New Folder");
  const [draftFolderShape, setDraftFolderShape] = createSignal<FolderTileShapeDto>("poster");
  const [draftFolderCover, setDraftFolderCover] = createSignal("");
  const [draftSources, setDraftSources] = createSignal<CollectionSourceDto[]>([]);
  const [showDiscoverFilters, setShowDiscoverFilters] = createSignal(false);
  const [discoverFilters, setDiscoverFilters] = createSignal<TmdbCollectionFiltersDto>({ ...EMPTY_FILTERS });
  const [traktListIdInput, setTraktListIdInput] = createSignal("");
  const [traktMediaType, setTraktMediaType] = createSignal<"movie" | "tv">("movie");
  const [traktSortBy, setTraktSortBy] = createSignal<string>("rank");
  const [traktSortHow, setTraktSortHow] = createSignal<"asc" | "desc">("asc");
  const [addonSrcId, setAddonSrcId] = createSignal("");
  const [addonSrcType, setAddonSrcType] = createSignal("movie");
  const [addonSrcCatalog, setAddonSrcCatalog] = createSignal("");

  // Export / Import modal
  const [jsonModalOpen, setJsonModalOpen] = createSignal(false);
  const [jsonText, setJsonText] = createSignal("");
  const [importResult, setImportResult] = createSignal<CollectionImportResultDto | null>(null);

  let reqSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  const loadCollections = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const list = await librarySourcesIpc.collectionsList();
      if (!mounted || seq !== reqSeq) return;
      setCollections(enforcePinnedAtTop(list));
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  createEffect(() => {
    void loadCollections();
  });

  const openCreateModal = () => {
    setEditId(null);
    setTitle("");
    setBackdropUrl("");
    setPinToTop(false);
    setViewMode("TABBED_GRID");
    setShowAllTab(true);
    setFolders([]);
    setDraftFolderTitle("Featured");
    setDraftFolderShape("poster");
    setDraftFolderCover("");
    setDraftSources([]);
    setDiscoverFilters({});
    setEditorOpen(true);
  };

  const openEditModal = (col: CollectionModelDto) => {
    setEditId(col.id);
    setTitle(col.title);
    setBackdropUrl(col.backdropImageUrl ?? "");
    setPinToTop(col.pinToTop);
    setViewMode(col.viewMode);
    setShowAllTab(col.showAllTab);
    setFolders(structuredClone(col.folders));
    setDraftSources([]);
    setDiscoverFilters({});
    setEditorOpen(true);
  };

  const addPresetSource = (preset: (typeof TMDB_COLLECTION_PRESETS)[number]) => {
    setDraftSources((prev) => [
      ...prev,
      {
        provider: "tmdb",
        tmdbSourceType: preset.sourceType,
        title: preset.label,
        tmdbId: preset.tmdbId,
        mediaType: preset.mediaType,
        sortBy: "popularity.desc",
        filters: Object.keys(discoverFilters()).length > 0 ? { ...discoverFilters() } : undefined,
      },
    ]);
  };

  const addDiscoverSource = () => {
    setDraftSources((prev) => [
      ...prev,
      {
        provider: "tmdb",
        tmdbSourceType: "DISCOVER",
        title: "TMDB Discover",
        mediaType: "MOVIE",
        sortBy: "popularity.desc",
        filters: { ...discoverFilters() },
      },
    ]);
    showToast("Discover filter source queued");
  };

  const addTraktSource = () => {
    const id = Number(traktListIdInput().trim());
    if (!Number.isFinite(id) || id <= 0) {
      setError("Enter a positive numeric Trakt list ID.");
      return;
    }
    setDraftSources((prev) => [
      ...prev,
      {
        provider: "trakt",
        title: `Trakt List #${id}`,
        traktListId: id,
        mediaType: traktMediaType(),
        sortBy: traktSortBy(),
        sortHow: traktSortHow(),
      },
    ]);
    setTraktListIdInput("");
  };

  const addAddonSource = () => {
    if (!addonSrcId().trim() || !addonSrcCatalog().trim()) return;
    setDraftSources((prev) => [
      ...prev,
      {
        provider: "addon",
        addonId: addonSrcId().trim(),
        type: addonSrcType().trim() || "movie",
        catalogId: addonSrcCatalog().trim(),
        title: addonSrcCatalog().trim(),
      },
    ]);
    setAddonSrcCatalog("");
  };

  const commitDraftFolder = () => {
    const name = draftFolderTitle().trim();
    if (!name) return;
    const folder: CollectionFolderDto = {
      id: `fld-${Date.now()}`,
      title: name,
      coverImageUrl: draftFolderCover().trim() || null,
      tileShape: draftFolderShape(),
      sources: draftSources(),
    };
    setFolders((prev) => [...prev, folder]);
    setDraftFolderTitle("New Folder");
    setDraftFolderCover("");
    setDraftSources([]);
  };

  const handleSaveCollection = async (e: Event) => {
    e.preventDefault();
    const trimmed = title().trim();
    if (!trimmed) return;
    const model: CollectionModelDto = {
      id: editId() ?? `col-${Date.now()}`,
      title: trimmed,
      backdropImageUrl: backdropUrl().trim() || null,
      pinToTop: pinToTop(),
      viewMode: viewMode(),
      showAllTab: showAllTab(),
      folders: folders(),
    };
    try {
      const next = await librarySourcesIpc.collectionsSave(model);
      if (!mounted) return;
      setCollections(enforcePinnedAtTop(next));
      setEditorOpen(false);
      showToast("Collection saved");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleTogglePin = async (col: CollectionModelDto) => {
    try {
      const next = await librarySourcesIpc.collectionsSave({ ...col, pinToTop: !col.pinToTop });
      if (!mounted) return;
      setCollections(enforcePinnedAtTop(next));
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleMove = async (index: number, delta: -1 | 1) => {
    const list = collections();
    const target = index + delta;
    if (target < 0 || target >= list.length) return;
    // Enforce pinned collections remain partitioned above unpinned
    if (list[index]!.pinToTop !== list[target]!.pinToTop) return;
    const next = [...list];
    const [moved] = next.splice(index, 1);
    next.splice(target, 0, moved!);
    try {
      const saved = await librarySourcesIpc.collectionsReorder(next.map((c) => c.id));
      if (!mounted) return;
      setCollections(enforcePinnedAtTop(saved));
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleDelete = async (id: string) => {
    try {
      const next = await librarySourcesIpc.collectionsDelete(id);
      if (!mounted) return;
      setCollections(enforcePinnedAtTop(next));
      showToast("Collection deleted");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleOpenExportImport = async () => {
    setImportResult(null);
    setJsonModalOpen(true);
    try {
      const exported = await librarySourcesIpc.collectionsExportJson();
      if (!mounted) return;
      setJsonText(exported);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleCopyJson = async () => {
    try {
      await ipc.copyClipboard(jsonText());
      showToast("Collections JSON copied");
    } catch {
      try {
        if (!navigator.clipboard?.writeText) {
          throw new Error("Clipboard API unavailable.");
        }
        await navigator.clipboard.writeText(jsonText());
        showToast("Collections JSON copied");
      } catch (err) {
        if (mounted) setError(normalizeError(err));
      }
    }
  };

  const handleImportJson = async () => {
    try {
      const res = await librarySourcesIpc.collectionsImportJson(jsonText());
      if (!mounted) return;
      setImportResult(res);
      if (res.ok) {
        setCollections(enforcePinnedAtTop(res.collections));
        showToast(`Imported ${res.imported_count} collections`);
      }
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const setFilterField = <K extends keyof TmdbCollectionFiltersDto>(
    key: K,
    raw: string,
    asNum: "none" | "int" | "float" = "none",
  ) => {
    const trimmed = raw.trim();
    setDiscoverFilters((prev) => {
      if (!trimmed) {
        const next = { ...prev };
        delete next[key];
        return next;
      }
      if (asNum === "int") {
        const n = Number.parseInt(trimmed, 10);
        return Number.isFinite(n) ? { ...prev, [key]: n } : prev;
      }
      if (asNum === "float") {
        const n = Number.parseFloat(trimmed);
        return Number.isFinite(n) ? { ...prev, [key]: n } : prev;
      }
      return { ...prev, [key]: trimmed };
    });
  };

  return (
    <NuvioScreen
      title="Collections"
      subtitle="Pinned collections always stay above unpinned rows"
      onBack={() => router.pop()}
      onToggleFullscreen={props.onToggleFullscreen}
      actions={
        <>
          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="collections-json-io"
            onClick={() => void handleOpenExportImport()}
          >
            <IconCopy size={15} />
            <span>Export / Import</span>
          </button>
          <button
            type="button"
            class={primitiveStyles.btnPrimary}
            data-focus-id="collections-create"
            onClick={openCreateModal}
          >
            <IconPlus size={15} />
            <span>New Collection</span>
          </button>
        </>
      }
    >
      <Show when={error()}>
        {(msg) => <div class={styles.errorBox} role="alert" style={{ "margin-block-end": "14px" }}>{msg()}</div>}
      </Show>

      <Show when={!loading()} fallback={<LoadingArc size={28} />}>
        <Show
          when={collections().length > 0}
          fallback={
            <div class={styles.emptyState}>
              <span class={styles.emptyIconBox}>
                <IconFolder size={24} />
              </span>
              <span class="type-title-large">No collections yet</span>
              <span class="nuvio-body-sm" style={{ "max-width": "520px" }}>
                Create a collection using TMDB presets, 18 Discover filters, Trakt public lists, or addon catalogs.
              </span>
              <button type="button" class={primitiveStyles.btnPrimary} onClick={openCreateModal}>
                Create Collection
              </button>
            </div>
          }
        >
          <div class={styles.list} data-focus-group="collections_list">
            <For each={collections()}>
              {(col, idx) => (
                <article
                  class={`${styles.card} ${
                    col.pinToTop ? styles.cardPinned : ""
                  }`}
                >
                  <div class={styles.cardHeader}>
                    <div class={styles.badges}>
                      <h2 class="type-title-large">{col.title}</h2>
                      <Show when={col.pinToTop}>
                        <span class={styles.pinBadge}>Pinned</span>
                      </Show>
                      <span class={styles.metaBadge}>{col.viewMode}</span>
                      <Show when={col.showAllTab}>
                        <span class={styles.metaBadge}>All tab</span>
                      </Show>
                    </div>

                    <div class={styles.actions}>
                      <NuvioChip
                        focusId={`col-pin-${col.id}`}
                        active={col.pinToTop}
                        onClick={() => void handleTogglePin(col)}
                      >
                        {col.pinToTop ? "Unpin" : "Pin to Top"}
                      </NuvioChip>
                      <button
                        type="button"
                        class={styles.iconBtn}
                        disabled={idx() === 0 || collections()[idx() - 1]?.pinToTop !== col.pinToTop}
                        aria-label={`Move ${col.title} up`}
                        title="Move up"
                        onClick={() => void handleMove(idx(), -1)}
                      >
                        <IconChevronUp />
                      </button>
                      <button
                        type="button"
                        class={styles.iconBtn}
                        disabled={
                          idx() === collections().length - 1 ||
                          collections()[idx() + 1]?.pinToTop !== col.pinToTop
                        }
                        aria-label={`Move ${col.title} down`}
                        title="Move down"
                        onClick={() => void handleMove(idx(), 1)}
                      >
                        <IconChevronDown />
                      </button>
                      <button
                        type="button"
                        class={styles.iconBtn}
                        aria-label={`Edit ${col.title}`}
                        title="Edit"
                        onClick={() => openEditModal(col)}
                      >
                        <IconEdit size={16} />
                      </button>
                      <button
                        type="button"
                        class={`${styles.iconBtn} ${styles.iconBtnDanger}`}
                        aria-label={`Delete ${col.title}`}
                        title="Delete"
                        onClick={() => void handleDelete(col.id)}
                      >
                        <IconTrash size={16} />
                      </button>
                    </div>
                  </div>

                  <div class={styles.folderGrid}>
                    <For each={col.folders}>
                      {(folder) => {
                        const cover = resolveArtworkUrl(folder.coverImageUrl);
                        return (
                          <button
                            type="button"
                            class={`${styles.folderTile} nuvio-card-depth`}
                            data-focus-id={`col-folder-${col.id}-${folder.id}`}
                            onClick={() =>
                              router.push({
                                name: "FolderDetail",
                                collectionId: col.id,
                                folderId: folder.id,
                                title: folder.title,
                              })
                            }
                          >
                            <Show when={cover}>
                              {(src) => <img class={styles.folderBg} src={src()} alt="" loading="lazy" />}
                            </Show>
                            <div class={styles.folderScrim} aria-hidden="true" />
                            <div class={styles.folderContent}>
                              <span class={styles.folderMeta}>
                                {formatTileShape(folder.tileShape)} · {formatSourceCount(folder.sources.length)}
                              </span>
                              <span class="type-title-medium">
                                {folder.coverEmoji ? `${folder.coverEmoji} ` : ""}
                                {folder.title}
                              </span>
                            </div>
                          </button>
                        );
                      }}
                    </For>
                  </div>
                </article>
              )}
            </For>
          </div>
        </Show>
      </Show>

      {/* Collection Create/Edit Dialog */}
      <NuvioDialog
        open={editorOpen()}
        title={editId() ? "Edit Collection" : "New Collection"}
        onClose={() => setEditorOpen(false)}
      >
        <form class={styles.formCol} onSubmit={(e) => void handleSaveCollection(e)}>
          <label class={styles.fieldLabel}>
            <span>Title</span>
            <input
              type="text"
              class={styles.input}
              required
              value={title()}
              onInput={(e) => setTitle(e.currentTarget.value)}
            />
          </label>
          <label class={styles.fieldLabel}>
            <span>Backdrop URL (optional)</span>
            <input
              type="url"
              class={styles.input}
              placeholder="https://..."
              value={backdropUrl()}
              onInput={(e) => setBackdropUrl(e.currentTarget.value)}
            />
          </label>

          <div class={styles.fieldRow}>
            <label class={styles.fieldLabel}>
              <span>Display mode</span>
              <select
                class={styles.select}
                value={viewMode()}
                onChange={(e) => setViewMode(e.currentTarget.value as FolderViewModeDto)}
              >
                <option value="TABBED_GRID">TABBED_GRID</option>
                <option value="ROWS">ROWS</option>
                <option value="FOLLOW_LAYOUT">FOLLOW_LAYOUT</option>
              </select>
            </label>
            <div class={styles.formCol} style={{ "justify-content": "center" }}>
              <label class={styles.checkboxRow}>
                <input type="checkbox" checked={pinToTop()} onChange={(e) => setPinToTop(e.currentTarget.checked)} />
                <span>Pin to top</span>
              </label>
              <label class={styles.checkboxRow}>
                <input type="checkbox" checked={showAllTab()} onChange={(e) => setShowAllTab(e.currentTarget.checked)} />
                <span>Show round-robin All tab</span>
              </label>
            </div>
          </div>

          <div class={styles.sectionBox}>
            <span class="type-label-large">Folders ({folders().length})</span>
            <For each={folders()}>
              {(f, i) => (
                <div class={styles.cardHeader}>
                  <span class="nuvio-body-sm">
                    {f.title} ({formatTileShape(f.tileShape)}, {formatSourceCount(f.sources.length)})
                  </span>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={() => setFolders((prev) => prev.filter((_, idx) => idx !== i()))}
                  >
                    Remove
                  </button>
                </div>
              )}
            </For>

            <div class={styles.fieldRow}>
              <label class={styles.fieldLabel}>
                <span>Folder title</span>
                <input
                  type="text"
                  class={styles.input}
                  value={draftFolderTitle()}
                  onInput={(e) => setDraftFolderTitle(e.currentTarget.value)}
                />
              </label>
              <label class={styles.fieldLabel}>
                <span>Tile shape</span>
                <select
                  class={styles.select}
                  value={draftFolderShape()}
                  onChange={(e) => setDraftFolderShape(e.currentTarget.value as FolderTileShapeDto)}
                >
                  <option value="poster">Poster</option>
                  <option value="landscape">Landscape</option>
                  <option value="square">Square</option>
                </select>
              </label>
            </div>

            <label class={styles.fieldLabel}>
              <span>Folder cover URL</span>
              <input
                type="url"
                class={styles.input}
                placeholder="https://..."
                value={draftFolderCover()}
                onInput={(e) => setDraftFolderCover(e.currentTarget.value)}
              />
            </label>

            <span class="nuvio-label-sm">TMDB Presets (11)</span>
            <div class={styles.presetRow}>
              <For each={TMDB_COLLECTION_PRESETS}>
                {(p) => (
                  <NuvioChip onClick={() => addPresetSource(p)}>{p.label}</NuvioChip>
                )}
              </For>
            </div>

            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setShowDiscoverFilters((v) => !v)}
            >
              {showDiscoverFilters() ? "Hide" : "Show"} 18 TMDB Discover Filters
            </button>

            <Show when={showDiscoverFilters()}>
              <div class={styles.fieldRow}>
                <label class={styles.fieldLabel}><span>withGenres</span><input class={styles.input} onInput={(e) => setFilterField("withGenres", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withoutGenres</span><input class={styles.input} onInput={(e) => setFilterField("withoutGenres", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>releaseDateGte</span><input type="date" class={styles.input} onInput={(e) => setFilterField("releaseDateGte", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>releaseDateLte</span><input type="date" class={styles.input} onInput={(e) => setFilterField("releaseDateLte", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>voteAverageGte</span><input type="number" step="0.1" class={styles.input} onInput={(e) => setFilterField("voteAverageGte", e.currentTarget.value, "float")} /></label>
                <label class={styles.fieldLabel}><span>voteAverageLte</span><input type="number" step="0.1" class={styles.input} onInput={(e) => setFilterField("voteAverageLte", e.currentTarget.value, "float")} /></label>
                <label class={styles.fieldLabel}><span>voteCountGte</span><input type="number" class={styles.input} onInput={(e) => setFilterField("voteCountGte", e.currentTarget.value, "int")} /></label>
                <label class={styles.fieldLabel}><span>withOriginalLanguage</span><input class={styles.input} placeholder="en" onInput={(e) => setFilterField("withOriginalLanguage", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withOriginCountry</span><input class={styles.input} placeholder="US" onInput={(e) => setFilterField("withOriginCountry", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withKeywords</span><input class={styles.input} onInput={(e) => setFilterField("withKeywords", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withoutKeywords</span><input class={styles.input} onInput={(e) => setFilterField("withoutKeywords", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withCompanies</span><input class={styles.input} onInput={(e) => setFilterField("withCompanies", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withoutCompanies</span><input class={styles.input} onInput={(e) => setFilterField("withoutCompanies", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withNetworks</span><input class={styles.input} onInput={(e) => setFilterField("withNetworks", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>year</span><input type="number" class={styles.input} onInput={(e) => setFilterField("year", e.currentTarget.value, "int")} /></label>
                <label class={styles.fieldLabel}><span>watchRegion</span><input class={styles.input} placeholder="US" onInput={(e) => setFilterField("watchRegion", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withWatchProviders</span><input class={styles.input} onInput={(e) => setFilterField("withWatchProviders", e.currentTarget.value)} /></label>
                <label class={styles.fieldLabel}><span>withoutWatchProviders</span><input class={styles.input} onInput={(e) => setFilterField("withoutWatchProviders", e.currentTarget.value)} /></label>
              </div>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={addDiscoverSource}>
                Add TMDB Discover Source
              </button>
            </Show>

            <span class="nuvio-label-sm">Trakt Public List Source</span>
            <div class={styles.fieldRow}>
              <input
                type="number"
                class={styles.input}
                placeholder="Trakt list ID"
                value={traktListIdInput()}
                onInput={(e) => setTraktListIdInput(e.currentTarget.value)}
              />
              <select
                class={styles.select}
                value={traktMediaType()}
                onChange={(e) => setTraktMediaType(e.currentTarget.value as "movie" | "tv")}
              >
                <option value="movie">movie</option>
                <option value="tv">tv</option>
              </select>
              <select
                class={styles.select}
                value={traktSortBy()}
                onChange={(e) => setTraktSortBy(e.currentTarget.value)}
              >
                <For each={TRAKT_LIST_SORTS}>{(s) => <option value={s}>{s}</option>}</For>
              </select>
              <select
                class={styles.select}
                value={traktSortHow()}
                onChange={(e) => setTraktSortHow(e.currentTarget.value as "asc" | "desc")}
              >
                <option value="asc">asc</option>
                <option value="desc">desc</option>
              </select>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={addTraktSource}>
                Add Trakt List
              </button>
            </div>

            <span class="nuvio-label-sm">Addon Catalog Source</span>
            <div class={styles.fieldRow}>
              <input class={styles.input} placeholder="Addon ID" value={addonSrcId()} onInput={(e) => setAddonSrcId(e.currentTarget.value)} />
              <input class={styles.input} placeholder="Type (movie/series)" value={addonSrcType()} onInput={(e) => setAddonSrcType(e.currentTarget.value)} />
              <input class={styles.input} placeholder="Catalog ID" value={addonSrcCatalog()} onInput={(e) => setAddonSrcCatalog(e.currentTarget.value)} />
              <button type="button" class={primitiveStyles.btnSecondary} onClick={addAddonSource}>
                Add Addon Source
              </button>
            </div>

            <div class={styles.cardHeader}>
              <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                Queued sources for folder: {draftSources().length}
              </span>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={commitDraftFolder}>
                Add Folder to Collection
              </button>
            </div>
          </div>

          <div class={styles.actions} style={{ "justify-content": "flex-end" }}>
            <button type="button" class={primitiveStyles.btnSecondary} onClick={() => setEditorOpen(false)}>
              Cancel
            </button>
            <button type="submit" class={primitiveStyles.btnPrimary} disabled={!title().trim()}>
              Save Collection
            </button>
          </div>
        </form>
      </NuvioDialog>

      {/* JSON Export / Import Dialog */}
      <NuvioDialog
        open={jsonModalOpen()}
        title="Export / Import Collections JSON"
        onClose={() => setJsonModalOpen(false)}
      >
        <div class={styles.formCol}>
          <textarea
            class={styles.textarea}
            aria-label="Collections JSON"
            value={jsonText()}
            onInput={(e) => setJsonText(e.currentTarget.value)}
          />
          <Show when={importResult()}>
            {(res) => (
              <>
                <Show when={res().warnings.length > 0}>
                  <div class={styles.warningBox}>
                    <strong>Warnings:</strong> {res().warnings.join(" · ")}
                  </div>
                </Show>
                <Show when={res().errors.length > 0}>
                  <div class={styles.errorBox} role="alert">
                    <strong>Validation errors:</strong> {res().errors.join(" · ")}
                  </div>
                </Show>
              </>
            )}
          </Show>
          <div class={styles.actions} style={{ "justify-content": "flex-end" }}>
            <button type="button" class={primitiveStyles.btnSecondary} onClick={() => void handleCopyJson()}>
              <IconCopy size={14} />
              <span>Copy JSON</span>
            </button>
            <button type="button" class={primitiveStyles.btnPrimary} onClick={() => void handleImportJson()}>
              Validate & Import
            </button>
          </div>
        </div>
      </NuvioDialog>
    </NuvioScreen>
  );
}
