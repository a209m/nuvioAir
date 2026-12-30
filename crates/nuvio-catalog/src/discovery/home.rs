//! Home Screen Engine: Hero Carousel, Desktop Home Rows (`completeDesktopRows`),
//! pinned collections, `FollowAddonsOrder` block drag, FNV-1a invariant cache key,
//! `HideUnreleased` filter, and bounded 200-key LRU prefetch tracker.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;
use lru::LruCache;
use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::discovery::catalog::{CatalogTarget, merge_catalog_items};
use crate::discovery::port::{
    AddonCatalogSource, CatalogDescriptor, CatalogExtraValue, stable_meta_key,
};
use crate::discovery::release::filter_released_items;
use crate::mdblist::{MdbListRatingsCredential, MdbListRatingsService, extract_imdb_id};
use crate::models::{CatalogPage, MetaDetails, MetaExternalRating, MetaPreview};
use crate::tmdb::images::original_tmdb_image_url;

// ─── Hero Carousel Constants ───
pub const HOME_HERO_ITEM_LIMIT: usize = 8;
pub const HERO_SOURCE_SELECTION_LIMIT: usize = 2;
pub const HOME_COLLECTION_HERO_SOURCE_LIMIT: usize = 6;
pub const HOME_COLLECTION_HERO_SOURCE_ITEM_LIMIT: usize = 8;
pub const HERO_AUTO_SCROLL_INTERVAL_MS: u64 = 8_000;
pub const HERO_SWIPE_THRESHOLD_FRACTION: f32 = 0.16;
pub const HERO_SWIPE_VELOCITY_THRESHOLD: f32 = 300.0;
pub const HERO_META_LOAD_DEBOUNCE_MS: u64 = 400;
pub const HERO_META_FETCH_CONCURRENCY: usize = 4;
pub const HERO_RATINGS_TIMEOUT_MS: u64 = 5_000;
pub const HERO_TRAILER_START_DELAY_MS: u64 = 800;
pub const HERO_DOMINANT_COLOR_BLEND_ALPHA: f32 = 0.42;

// ─── Home Rows & Prefetch Constants ───
pub const HOME_CATALOG_FETCH_BATCH_SIZE: usize = 4;
pub const HOME_CATALOG_FETCH_CONCURRENCY: usize = 6;
pub const HOME_LOAD_ROWS_BUDGET: Duration = Duration::from_secs(12);
pub const HOME_CATALOG_PUBLISH_INTERVAL: usize = 2;
pub const HOME_CATALOG_PREVIEW_FETCH_LIMIT: usize = 18;
pub const DESKTOP_HOME_ROW_ITEM_LIMIT: usize = 64;
pub const DESKTOP_HOME_ROW_MAX_PAGES: usize = 4;
pub const HOME_VERTICAL_PREFETCH_SETTLE_MS: u64 = 80;
pub const HOME_HORIZONTAL_PREFETCH_SETTLE_MS: u64 = 60;
pub const DESKTOP_PREFETCH_LRU_CAPACITY: usize = 200;
pub const HOME_CACHE_NAMESPACE: &str = "home_catalog_rows";
pub const HOME_CACHE_TTL_MS: i64 = 6 * 60 * 60 * 1_000;

const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV1A_64_PRIME: u64 = 0x100000001b3;

// ─── Hero Carousel Types & Logic ───

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeroBackgroundMode {
    Normal,
    Cinematic,
    #[default]
    DominantColor,
}

impl HeroBackgroundMode {
    pub fn dominant_color_blend_alpha(self) -> f32 {
        match self {
            Self::DominantColor => HERO_DOMINANT_COLOR_BLEND_ALPHA,
            Self::Normal | Self::Cinematic => 0.0,
        }
    }
}

/// Blends `dominant_rgb` over `base_rgb` at `HERO_DOMINANT_COLOR_BLEND_ALPHA` (42%).
pub fn blend_dominant_color(base_rgb: [u8; 3], dominant_rgb: [u8; 3]) -> [u8; 3] {
    let a = HERO_DOMINANT_COLOR_BLEND_ALPHA;
    let inv = 1.0 - a;
    [
        (f32::from(base_rgb[0]) * inv + f32::from(dominant_rgb[0]) * a)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f32::from(base_rgb[1]) * inv + f32::from(dominant_rgb[1]) * a)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f32::from(base_rgb[2]) * inv + f32::from(dominant_rgb[2]) * a)
            .round()
            .clamp(0.0, 255.0) as u8,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HeroPauseState {
    pub trailer_active: bool,
    pub pager_dragging: bool,
    pub list_scrolling: bool,
    pub first_visible_item_index: usize,
}

impl HeroPauseState {
    /// Pauses 8,000ms auto-rotate on trailer active, pager drag, list scroll, or `index > 0`.
    pub fn should_pause(&self) -> bool {
        self.trailer_active
            || self.pager_dragging
            || self.list_scrolling
            || self.first_visible_item_index > 0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeroCarouselConfig {
    pub max_items: usize,
    pub auto_rotate_interval_ms: u64,
    pub meta_debounce_ms: u64,
    pub ratings_timeout_ms: u64,
    pub trailer_start_delay_ms: u64,
    pub background_mode: HeroBackgroundMode,
    pub dominant_color_blend: f32,
}

impl Default for HeroCarouselConfig {
    fn default() -> Self {
        Self {
            max_items: HOME_HERO_ITEM_LIMIT,
            auto_rotate_interval_ms: HERO_AUTO_SCROLL_INTERVAL_MS,
            meta_debounce_ms: HERO_META_LOAD_DEBOUNCE_MS,
            ratings_timeout_ms: HERO_RATINGS_TIMEOUT_MS,
            trailer_start_delay_ms: HERO_TRAILER_START_DELAY_MS,
            background_mode: HeroBackgroundMode::default(),
            dominant_color_blend: HERO_DOMINANT_COLOR_BLEND_ALPHA,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeroEnrichedItem {
    pub preview: MetaPreview,
    pub backdrop_original_url: Option<String>,
    pub genres: Vec<String>,
    pub imdb_rating: Option<String>,
    pub runtime: Option<String>,
    pub status: Option<String>,
    pub age_rating: Option<String>,
    pub language: Option<String>,
    pub external_ratings: Vec<MetaExternalRating>,
}

impl HeroEnrichedItem {
    pub fn from_preview(preview: MetaPreview) -> Self {
        let backdrop_original_url = select_hero_backdrop_url(&preview);
        let imdb_rating = preview.imdb_rating.clone();
        Self {
            preview,
            backdrop_original_url,
            genres: Vec::new(),
            imdb_rating,
            runtime: None,
            status: None,
            age_rating: None,
            language: None,
            external_ratings: Vec::new(),
        }
    }

    pub fn with_details(mut self, details: &MetaDetails, ratings: Vec<MetaExternalRating>) -> Self {
        if !details.genres.is_empty() {
            self.genres = details.genres.clone();
        }
        if details
            .imdb_rating
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
        {
            self.imdb_rating = details.imdb_rating.clone();
        }
        if details
            .runtime
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
        {
            self.runtime = details.runtime.clone();
        }
        if details
            .status
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            self.status = details.status.clone();
        }
        if details
            .age_rating
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty())
        {
            self.age_rating = details.age_rating.clone();
        }
        if details
            .language
            .as_deref()
            .is_some_and(|l| !l.trim().is_empty())
        {
            self.language = details.language.clone();
        }
        self.external_ratings = ratings;
        self
    }
}

/// Selects hero artwork (`banner ?: poster`) and upgrades TMDB `w1280/` URLs to `original/`.
pub fn select_hero_backdrop_url(item: &MetaPreview) -> Option<String> {
    let source = item
        .banner
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| item.poster.as_deref().filter(|s| !s.trim().is_empty()));
    original_tmdb_image_url(source)
}

/// Builds hero items from up to `HERO_SOURCE_SELECTION_LIMIT` (2) catalog sources with
/// deterministic seed shuffling and `keep_hero_items` preservation.
pub fn build_catalog_hero_items(
    source_lists: &[Vec<MetaPreview>],
    request_key: &str,
    previous_hero: &[MetaPreview],
    keep_hero_items: bool,
) -> Vec<MetaPreview> {
    if keep_hero_items && !previous_hero.is_empty() {
        return previous_hero.iter().take(HOME_HERO_ITEM_LIMIT).cloned().collect();
    }
    let mut combined = Vec::new();
    let mut seen = HashSet::new();
    for list in source_lists.iter().take(HERO_SOURCE_SELECTION_LIMIT) {
        for item in list {
            if seen.insert(stable_meta_key(&item.content_type, &item.id)) {
                combined.push(item.clone());
            }
        }
    }
    let seed = fnv1a_64(request_key.as_bytes()).wrapping_add(1);
    deterministic_shuffle(&mut combined, seed);
    combined.truncate(HOME_HERO_ITEM_LIMIT);
    combined
}

/// Builds hero items from up to `6` collection sources × `8` items each, merged round-robin,
/// deduplicated, deterministically shuffled (`+7` seed offset), capped at `8`.
pub fn build_collection_hero_items(
    source_lists: &[Vec<MetaPreview>],
    request_key: &str,
    previous_hero: &[MetaPreview],
    keep_hero_items: bool,
) -> Vec<MetaPreview> {
    if keep_hero_items && !previous_hero.is_empty() {
        return previous_hero.iter().take(HOME_HERO_ITEM_LIMIT).cloned().collect();
    }
    let capped_sources: Vec<&[MetaPreview]> = source_lists
        .iter()
        .take(HOME_COLLECTION_HERO_SOURCE_LIMIT)
        .map(|s| &s[..s.len().min(HOME_COLLECTION_HERO_SOURCE_ITEM_LIMIT)])
        .filter(|s| !s.is_empty())
        .collect();
    let max_total = HOME_COLLECTION_HERO_SOURCE_LIMIT * HOME_COLLECTION_HERO_SOURCE_ITEM_LIMIT;
    let mut merged = Vec::new();
    let mut round = 0usize;
    while merged.len() < max_total {
        let mut progressed = false;
        for src in &capped_sources {
            if let Some(item) = src.get(round) {
                merged.push(item.clone());
                progressed = true;
                if merged.len() >= max_total {
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
        round += 1;
    }
    let mut seen = HashSet::new();
    merged.retain(|item| seen.insert(stable_meta_key(&item.content_type, &item.id)));
    let seed = fnv1a_64(request_key.as_bytes()).wrapping_add(7);
    deterministic_shuffle(&mut merged, seed);
    merged.truncate(HOME_HERO_ITEM_LIMIT);
    merged
}

/// Enriches hero items after `HERO_META_LOAD_DEBOUNCE_MS` (400ms) with `4`-way concurrent meta
/// lookups and `5s`-timed MDBList ratings enrichment (when credentials & providers are active).
pub async fn enrich_hero_items(
    items: &[MetaPreview],
    source: Arc<dyn AddonCatalogSource>,
    mdblist: Option<(&MdbListRatingsService, MdbListRatingsCredential, &[String])>,
    apply_debounce: bool,
) -> Vec<HeroEnrichedItem> {
    if apply_debounce && !items.is_empty() {
        tokio::time::sleep(Duration::from_millis(HERO_META_LOAD_DEBOUNCE_MS)).await;
    }
    let sem = Arc::new(Semaphore::new(HERO_META_FETCH_CONCURRENCY));
    let mut join_set = JoinSet::new();
    for (idx, item) in items.iter().cloned().enumerate() {
        let src = Arc::clone(&source);
        let sem = Arc::clone(&sem);
        let mdb = mdblist
            .as_ref()
            .map(|(svc, cred, providers)| ((*svc).clone(), cred.clone(), providers.to_vec()));
        join_set.spawn(async move {
            let mut enriched = HeroEnrichedItem::from_preview(item.clone());
            let details_opt = {
                let Ok(_permit) = sem.acquire().await else {
                    return (idx, enriched);
                };
                src.fetch_meta_from_addons(&item.content_type, &item.id)
                    .await
                    .ok()
                    .and_then(|list| list.into_iter().next())
            };
            let imdb_id = details_opt
                .as_ref()
                .and_then(|d| d.imdb_id.as_deref())
                .or(Some(item.id.as_str()))
                .and_then(extract_imdb_id);
            let ratings = match (mdb, imdb_id) {
                (Some((svc, cred, providers)), Some(imdb)) if !providers.is_empty() => {
                    tokio::time::timeout(
                        Duration::from_millis(HERO_RATINGS_TIMEOUT_MS),
                        svc.get_ratings(&item.content_type, &imdb, cred, &providers),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            if let Some(d) = details_opt {
                let meta = MetaDetails {
                    id: d.id,
                    imdb_id: d.imdb_id,
                    content_type: d.content_type,
                    name: d.name,
                    genres: d.genres,
                    imdb_rating: d.imdb_rating,
                    runtime: d.runtime,
                    status: d.status,
                    age_rating: d.age_rating,
                    language: d.language,
                    ..Default::default()
                };
                enriched = enriched.with_details(&meta, ratings);
            } else if !ratings.is_empty() {
                enriched.external_ratings = ratings;
            }
            (idx, enriched)
        });
    }
    let mut slots: Vec<Option<HeroEnrichedItem>> = vec![None; items.len()];
    while let Some(res) = join_set.join_next().await {
        if let Ok((idx, item)) = res {
            if idx < slots.len() {
                slots[idx] = Some(item);
            }
        }
    }
    slots.into_iter().flatten().collect()
}

/// Deterministic SplitMix64 Fisher-Yates shuffle (stable across platforms & Rust versions).
pub fn deterministic_shuffle<T>(slice: &mut [T], seed: u64) {
    if slice.len() < 2 {
        return;
    }
    let mut state = seed;
    for i in (1..slice.len()).rev() {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        let j = (z as usize) % (i + 1);
        slice.swap(i, j);
    }
}

// ─── FNV-1a 64-bit Invariant Cache Key ───

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

/// Builder mirroring `CatalogDescriptorSignature` in `HomeCatalogDefinitions.kt`.
/// Excludes addon display name and refresh/error state so renames don't invalidate cached rows.
pub struct HomeCatalogDescriptorSignature {
    hash: u64,
}

impl Default for HomeCatalogDescriptorSignature {
    fn default() -> Self {
        Self::new()
    }
}

impl HomeCatalogDescriptorSignature {
    pub fn new() -> Self {
        Self {
            hash: FNV1A_64_OFFSET_BASIS,
        }
    }

    pub fn add_str(&mut self, value: Option<&str>) {
        let text = value.unwrap_or("");
        self.mix_i64(text.len() as i64);
        for b in text.bytes() {
            self.mix_i64(i64::from(b));
        }
    }

    pub fn add_bool(&mut self, value: bool) {
        self.mix_i64(if value { 1 } else { 0 });
    }

    pub fn add_opt_i32(&mut self, value: Option<i32>) {
        self.mix_i64(i64::from(value.unwrap_or(i32::MIN)));
    }

    pub fn add_descriptor(&mut self, desc: &CatalogDescriptor) {
        self.add_str(Some(&desc.manifest_url));
        // Manifest identity/hints (intentionally skips `addon_name`!).
        self.add_str(Some(&desc.addon_id));
        self.add_str(Some(&desc.manifest_version));
        self.add_str(desc.manifest_description.as_deref());
        self.add_str(desc.manifest_logo_url.as_deref());
        for t in &desc.manifest_types {
            self.add_str(Some(t));
        }
        for p in &desc.manifest_id_prefixes {
            self.add_str(Some(p));
        }
        self.add_bool(desc.configurable);
        self.add_bool(desc.configuration_required);
        self.add_bool(desc.adult);
        self.add_bool(desc.p2p);
        // Catalog fields.
        self.add_str(Some(&desc.content_type));
        self.add_str(Some(&desc.catalog_id));
        self.add_str(Some(&desc.name));
        self.add_bool(desc.supports_pagination());
        for extra in &desc.extra {
            self.add_str(Some(&extra.name));
            self.add_bool(extra.is_required);
            for opt in &extra.options {
                self.add_str(Some(opt));
            }
            self.add_opt_i32(extra.options_limit);
            self.add_str(extra.default_value.as_deref());
        }
        for req in &desc.extra_required {
            self.add_str(Some(req));
        }
        self.add_opt_i32(desc.show_in_home.map(|b| if b { 1 } else { 0 }));
    }

    pub fn finish_hex(&self) -> String {
        format!("{:016x}", self.hash)
    }

    pub fn finish_u64(&self) -> u64 {
        self.hash
    }

    fn mix_i64(&mut self, value: i64) {
        self.hash ^= value as u64;
        self.hash = self.hash.wrapping_mul(FNV1A_64_PRIME);
    }
}

pub fn home_catalog_cache_key(desc: &CatalogDescriptor) -> String {
    let mut sig = HomeCatalogDescriptorSignature::new();
    sig.add_descriptor(desc);
    format!("{}|{}", desc.key(), sig.finish_hex())
}

// ─── Home Settings, Pinning & FollowAddonsOrder ───

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeCatalogPreference {
    pub key: String,
    pub custom_title: Option<String>,
    pub enabled: bool,
    pub hero_source_enabled: bool,
    pub order: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeCatalogSettings {
    pub hero_enabled: bool,
    pub show_catalog_type: bool,
    pub hide_unreleased_content: bool,
    pub follow_addons_order: bool,
    pub preferences: HashMap<String, HomeCatalogPreference>,
}

impl Default for HomeCatalogSettings {
    fn default() -> Self {
        Self {
            hero_enabled: true,
            show_catalog_type: true,
            hide_unreleased_content: false,
            follow_addons_order: false,
            preferences: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeCatalogSection {
    pub key: String,
    pub title: String,
    pub addon_name: String,
    pub owner_key: String,
    pub target: CatalogTarget,
    pub items: Vec<MetaPreview>,
    pub available_item_count: usize,
    pub has_more: bool,
    pub is_collection: bool,
    pub is_pinned_to_top: bool,
}

/// Forces pinned collections to the front while preserving relative order inside pinned & unpinned groups.
pub fn enforce_pinned_collections_at_top(
    ordered_keys: &[String],
    pinned_keys: &HashSet<String>,
) -> Vec<String> {
    if ordered_keys.is_empty() || pinned_keys.is_empty() {
        return ordered_keys.to_vec();
    }
    let mut out = Vec::with_capacity(ordered_keys.len());
    for key in ordered_keys {
        if pinned_keys.contains(key) {
            out.push(key.clone());
        }
    }
    for key in ordered_keys {
        if !pinned_keys.contains(key) {
            out.push(key.clone());
        }
    }
    out
}

/// Attempts to move `key` to `target_key` in the effective order.
/// Returns `None` if either key is pinned, missing, or identical (pinned rows are immovable).
pub fn move_in_effective_order(
    order: &[String],
    key: &str,
    target_key: &str,
    pinned_keys: &HashSet<String>,
) -> Option<Vec<String>> {
    if key == target_key || pinned_keys.contains(key) || pinned_keys.contains(target_key) {
        return None;
    }
    let from = order.iter().position(|k| k == key)?;
    let to = order.iter().position(|k| k == target_key)?;
    let mut next = order.to_vec();
    let item = next.remove(from);
    next.insert(to, item);
    Some(enforce_pinned_collections_at_top(&next, pinned_keys))
}

/// Exact port of `HomeCatalogAddonsOrder.kt`: `followAddonsOrderKeys`.
pub fn follow_addons_order_keys<'a, F>(
    addon_keys: &[String],
    collection_keys: &[String],
    reference_order_keys: &[String],
    owner_of: F,
) -> Vec<String>
where
    F: Fn(&str) -> Option<&'a str>,
{
    let collection_set: HashSet<&str> = collection_keys.iter().map(String::as_str).collect();
    if reference_order_keys.is_empty() {
        let mut out = Vec::with_capacity(addon_keys.len() + collection_keys.len());
        out.extend(addon_keys.iter().cloned());
        out.extend(collection_keys.iter().cloned());
        return out;
    }
    let addon_index: HashMap<&str, usize> = addon_keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut result = Vec::with_capacity(addon_keys.len() + collection_keys.len());
    let mut added: HashSet<String> = HashSet::new();
    let mut addon_ptr = 0usize;

    for key in reference_order_keys {
        if collection_set.contains(key.as_str()) {
            if added.insert(key.clone()) {
                result.push(key.clone());
            }
            continue;
        }
        let Some(&target_idx) = addon_index.get(key.as_str()) else {
            continue;
        };
        while addon_ptr <= target_idx {
            let ak = &addon_keys[addon_ptr];
            if added.insert(ak.clone()) {
                result.push(ak.clone());
            }
            addon_ptr += 1;
        }
    }
    while addon_ptr < addon_keys.len() {
        let ak = &addon_keys[addon_ptr];
        if added.insert(ak.clone()) {
            result.push(ak.clone());
        }
        addon_ptr += 1;
    }
    for ck in collection_keys {
        if added.insert(ck.clone()) {
            result.push(ck.clone());
        }
    }
    move_collections_to_addon_boundaries(result, &collection_set, &owner_of)
}

/// Exact port of `moveCollectionAcrossAddonBlock` from `HomeCatalogAddonsOrder.kt`.
pub fn move_collection_across_addon_block<'a, F>(
    order: &[String],
    key: &str,
    direction: i32,
    collection_keys: &HashSet<String>,
    pinned_keys: &HashSet<String>,
    owner_of: F,
) -> Option<Vec<String>>
where
    F: Fn(&str) -> Option<&'a str>,
{
    if !collection_keys.contains(key) || pinned_keys.contains(key) || direction == 0 {
        return None;
    }
    let current_index = order.iter().position(|k| k == key)?;
    let step: isize = if direction < 0 { -1 } else { 1 };
    let len = order.len() as isize;

    let mut scan = current_index as isize + step;
    while scan >= 0 && scan < len && collection_keys.contains(&order[scan as usize]) {
        scan += step;
    }
    if scan < 0 || scan >= len {
        return None;
    }
    let target_owner = owner_of(&order[scan as usize])?;
    while scan + step >= 0 && scan + step < len {
        let next_idx = (scan + step) as usize;
        if collection_keys.contains(&order[next_idx]) || owner_of(&order[next_idx]) != Some(target_owner)
        {
            break;
        }
        scan += step;
    }
    let dest = scan as usize;
    if dest == current_index || pinned_keys.contains(&order[dest]) {
        return None;
    }
    let mut next = order.to_vec();
    let item = next.remove(current_index);
    next.insert(dest, item);
    Some(next)
}

/// Exact port of `dragCollectionOverAddonBlock` from `HomeCatalogAddonsOrder.kt`.
pub fn drag_collection_over_addon_block<'a, F>(
    order: &[String],
    key: &str,
    target_key: &str,
    collection_keys: &HashSet<String>,
    pinned_keys: &HashSet<String>,
    owner_of: F,
) -> Option<Vec<String>>
where
    F: Fn(&str) -> Option<&'a str>,
{
    if !collection_keys.contains(key)
        || pinned_keys.contains(key)
        || pinned_keys.contains(target_key)
    {
        return None;
    }
    let from = order.iter().position(|k| k == key)?;
    let target = order.iter().position(|k| k == target_key)?;
    if from == target {
        return None;
    }
    if collection_keys.contains(target_key) {
        let mut next = order.to_vec();
        let item = next.remove(from);
        next.insert(target, item);
        return Some(next);
    }
    let direction = if target > from { 1 } else { -1 };
    move_collection_across_addon_block(order, key, direction, collection_keys, pinned_keys, owner_of)
}

fn move_collections_to_addon_boundaries<'a, F>(
    mut result: Vec<String>,
    collection_set: &HashSet<&str>,
    owner_of: &F,
) -> Vec<String>
where
    F: Fn(&str) -> Option<&'a str>,
{
    let mut changed = true;
    while changed {
        changed = false;
        let mut index = 0usize;
        while index < result.len() {
            let key = result[index].clone();
            if !collection_set.contains(key.as_str()) {
                index += 1;
                continue;
            }
            let prev_owner = nearest_catalog_owner(&result, index, -1, collection_set, owner_of);
            let next_owner = nearest_catalog_owner(&result, index, 1, collection_set, owner_of);
            if prev_owner.is_some() && prev_owner == next_owner {
                result.remove(index);
                let mut insert_at = index;
                while insert_at < result.len()
                    && !collection_set.contains(result[insert_at].as_str())
                    && owner_of(&result[insert_at]) == prev_owner
                {
                    insert_at += 1;
                }
                result.insert(insert_at, key);
                if insert_at != index {
                    changed = true;
                }
            }
            index += 1;
        }
    }
    result
}

fn nearest_catalog_owner<'a, F>(
    order: &[String],
    index: usize,
    step: isize,
    collection_set: &HashSet<&str>,
    owner_of: &F,
) -> Option<&'a str>
where
    F: Fn(&str) -> Option<&'a str>,
{
    let mut scan = index as isize + step;
    while scan >= 0 && (scan as usize) < order.len() {
        let key = order[scan as usize].as_str();
        if !collection_set.contains(key) {
            return owner_of(key);
        }
        scan += step;
    }
    None
}

// ─── Desktop Home Rows & `completeDesktopRows` ───

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRowContinuation {
    pub next_skip: u32,
    pub raw_item_count: usize,
    pub pages_fetched: usize,
}

/// Computes continuation metadata after page 1, or `None` when pagination is complete/unsupported.
pub fn desktop_row_continuation(
    supports_pagination: bool,
    first_page: &CatalogPage,
    item_count: usize,
) -> Option<DesktopRowContinuation> {
    let next_skip = first_page.next_skip?;
    if !supports_pagination || item_count >= DESKTOP_HOME_ROW_ITEM_LIMIT {
        return None;
    }
    Some(DesktopRowContinuation {
        next_skip,
        raw_item_count: first_page.raw_item_count,
        pages_fetched: 1,
    })
}

impl HomeCatalogSection {
    /// Appends unique items from later pages up to `DESKTOP_HOME_ROW_ITEM_LIMIT` (64),
    /// preserving already-shown items first and in order.
    pub fn extended_with(
        mut self,
        later_pages: &CatalogPage,
        continuation: &DesktopRowContinuation,
    ) -> Self {
        let mut merged = merge_catalog_items(&self.items, &later_pages.items);
        merged.truncate(DESKTOP_HOME_ROW_ITEM_LIMIT);
        self.items = merged;
        self.available_item_count = continuation.raw_item_count + later_pages.raw_item_count;
        self.has_more = later_pages.next_skip.is_some();
        self
    }

    /// True when `fresh` (a newly loaded page 1) is a prefix of this already-expanded row.
    /// Keeps the expanded row so manifest refreshes during startup never shrink rows back to page 1.
    pub fn continues_with(&self, fresh: &HomeCatalogSection) -> bool {
        if fresh.items.is_empty()
            || self.items.len() <= fresh.items.len()
            || self.target != fresh.target
        {
            return false;
        }
        self.items
            .iter()
            .take(fresh.items.len())
            .zip(fresh.items.iter())
            .all(|(a, b)| {
                stable_meta_key(&a.content_type, &a.id) == stable_meta_key(&b.content_type, &b.id)
            })
    }
}

/// Non-shrinking merge helper: keeps `existing` when `fresh` is only a shorter page-1 prefix.
pub fn merge_non_shrinking_row(
    existing: &HomeCatalogSection,
    fresh: HomeCatalogSection,
) -> HomeCatalogSection {
    if existing.continues_with(&fresh) {
        existing.clone()
    } else {
        fresh
    }
}

/// Completes desktop home rows by fetching pages 2..=`DESKTOP_HOME_ROW_MAX_PAGES` (4)
/// in batches of `HOME_CATALOG_FETCH_BATCH_SIZE` (4), capping each row at
/// `DESKTOP_HOME_ROW_ITEM_LIMIT` (64) with non-shrinking merge.
pub async fn complete_desktop_rows(
    source: Arc<dyn AddonCatalogSource>,
    rows: &mut [HomeCatalogSection],
    descriptors_by_key: &HashMap<String, CatalogDescriptor>,
    continuations: &HashMap<String, DesktopRowContinuation>,
    hide_unreleased: bool,
    today: NaiveDate,
    now_ms: i64,
) {
    let pending: Vec<(usize, CatalogDescriptor, DesktopRowContinuation)> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            let cont = continuations.get(&row.key)?;
            let desc = descriptors_by_key.get(&row.key)?;
            Some((idx, desc.clone(), cont.clone()))
        })
        .collect();

    for batch in pending.chunks(HOME_CATALOG_FETCH_BATCH_SIZE) {
        let mut join_set = JoinSet::new();
        for (idx, desc, initial_cont) in batch.iter().cloned() {
            let src = Arc::clone(&source);
            let existing_items = rows[idx].items.clone();
            join_set.spawn(async move {
                let mut current_skip = initial_cont.next_skip;
                let mut pages_fetched = initial_cont.pages_fetched;
                let mut raw_added = 0usize;
                let mut accumulated = existing_items;
                let mut has_more = true;

                while pages_fetched < DESKTOP_HOME_ROW_MAX_PAGES
                    && accumulated.len() < DESKTOP_HOME_ROW_ITEM_LIMIT
                {
                    let mut extra = Vec::with_capacity(2);
                    if let Some(genre) = desc.required_genre_default() {
                        extra.push(CatalogExtraValue::new("genre", genre));
                    }
                    extra.push(CatalogExtraValue::new("skip", current_skip.to_string()));
                    let Ok(page) = src.fetch_catalog_page(&desc, &extra).await else {
                        break;
                    };
                    pages_fetched += 1;
                    raw_added += page.raw_item_count;
                    let page_items = if hide_unreleased {
                        filter_released_items(page.items, today, now_ms)
                    } else {
                        page.items
                    };
                    let prev_len = accumulated.len();
                    accumulated = merge_catalog_items(&accumulated, &page_items);
                    accumulated.truncate(DESKTOP_HOME_ROW_ITEM_LIMIT);

                    match page.next_skip {
                        Some(next) if next > current_skip && accumulated.len() > prev_len => {
                            current_skip = next;
                            has_more = true;
                        }
                        Some(next) if page.raw_item_count > 0 && next > current_skip => {
                            current_skip = next;
                            has_more = true;
                        }
                        _ => {
                            has_more = false;
                            break;
                        }
                    }
                }
                let final_next_skip = has_more.then_some(current_skip);
                (
                    idx,
                    CatalogPage {
                        items: accumulated,
                        raw_item_count: raw_added,
                        next_skip: final_next_skip,
                    },
                    initial_cont,
                )
            });
        }
        while let Some(res) = join_set.join_next().await {
            if let Ok((idx, combined_page, initial_cont)) = res {
                let updated = rows[idx].clone().extended_with(&combined_page, &initial_cont);
                rows[idx] = merge_non_shrinking_row(&rows[idx], updated);
            }
        }
    }
}

fn round_robin_owner_indices(ordered: &[CatalogDescriptor]) -> Vec<usize> {
    let mut owner_order: Vec<&str> = Vec::new();
    let mut buckets: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, desc) in ordered.iter().enumerate() {
        let owner = desc.owner_key();
        let entry = buckets.entry(owner).or_insert_with(|| {
            owner_order.push(owner);
            Vec::new()
        });
        entry.push(idx);
    }
    let mut out = Vec::with_capacity(ordered.len());
    let mut depth = 0usize;
    loop {
        let mut pushed = false;
        for owner in &owner_order {
            if let Some(bucket) = buckets.get(*owner)
                && let Some(&idx) = bucket.get(depth)
            {
                out.push(idx);
                pushed = true;
            }
        }
        if !pushed {
            break;
        }
        depth += 1;
    }
    out
}

/// Loads eligible Home catalog rows with bounded concurrency, per-host fail-fast, and an overall
/// budget, falling back to `existing_rows` or SQLite cache on failed/timed-out rows.
pub async fn load_home_rows(
    source: Arc<dyn AddonCatalogSource>,
    settings: &HomeCatalogSettings,
    existing_rows: &[HomeCatalogSection],
    storage: Option<&AppStorage>,
    today: NaiveDate,
    now_ms: i64,
) -> (Vec<HomeCatalogSection>, HashMap<String, DesktopRowContinuation>) {
    let (rows, continuations, _had_timeout) = load_home_rows_with_budget(
        source,
        settings,
        existing_rows,
        storage,
        today,
        now_ms,
        HOME_LOAD_ROWS_BUDGET,
    )
    .await;
    (rows, continuations)
}

/// Like [`load_home_rows`], returning `had_incomplete = true` when the overall `budget` cut off
/// one or more fetches or any catalog hit a network/timeout/5xx error or task panic.
pub async fn load_home_rows_with_budget(
    source: Arc<dyn AddonCatalogSource>,
    settings: &HomeCatalogSettings,
    existing_rows: &[HomeCatalogSection],
    storage: Option<&AppStorage>,
    today: NaiveDate,
    now_ms: i64,
    budget: Duration,
) -> (
    Vec<HomeCatalogSection>,
    HashMap<String, DesktopRowContinuation>,
    bool,
) {
    let (descriptors, mut had_incomplete) = match source.list_catalog_descriptors().await {
        Ok(list) => (list, false),
        Err(_) => (Vec::new(), true),
    };
    let eligible: Vec<CatalogDescriptor> = descriptors
        .into_iter()
        .filter(CatalogDescriptor::should_show_on_home)
        .collect();

    let existing_by_key: HashMap<&str, &HomeCatalogSection> = existing_rows
        .iter()
        .map(|r| (r.key.as_str(), r))
        .collect();

    let mut ordered = eligible;
    ordered.sort_by_key(|d| {
        settings
            .preferences
            .get(&d.key())
            .map(|p| p.order)
            .unwrap_or(usize::MAX)
    });

    let spawn_order = round_robin_owner_indices(&ordered);
    let sem = Arc::new(Semaphore::new(HOME_CATALOG_FETCH_CONCURRENCY));
    let failed_owners: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut join_set = JoinSet::new();
    for idx in spawn_order {
        let src = Arc::clone(&source);
        let sem = Arc::clone(&sem);
        let failed_owners = Arc::clone(&failed_owners);
        let desc = ordered[idx].clone();
        let owner = desc.owner_key().to_owned();
        join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return (idx, Err(AppError::Network("home load cancelled".to_owned())));
            };
            if failed_owners
                .lock()
                .map(|set| set.contains(&owner))
                .unwrap_or(false)
            {
                return (
                    idx,
                    Err(AppError::Network(
                        "addon host failed earlier in home load".to_owned(),
                    )),
                );
            }
            let extra: Vec<CatalogExtraValue> = desc
                .required_genre_default()
                .map(|g| vec![CatalogExtraValue::new("genre", g)])
                .unwrap_or_default();
            let res = src.fetch_catalog_page(&desc, &extra).await;
            if let Err(ref err) = res
                && matches!(
                    err,
                    AppError::Network(_) | AppError::Http { status: 500..=599, .. }
                )
                && let Ok(mut set) = failed_owners.lock()
            {
                set.insert(owner);
            }
            (idx, res)
        });
    }

    let mut slots: Vec<Option<CatalogPage>> = vec![None; ordered.len()];
    let deadline = tokio::time::Instant::now() + budget;
    while !join_set.is_empty() {
        match tokio::time::timeout_at(deadline, join_set.join_next()).await {
            Ok(Some(Ok((idx, Ok(page))))) => {
                slots[idx] = Some(page);
            }
            Ok(Some(Ok((_idx, Err(err))))) => {
                if matches!(
                    err,
                    AppError::Network(_) | AppError::Http { status: 500..=599, .. }
                ) {
                    had_incomplete = true;
                }
            }
            Ok(Some(Err(_))) => {
                had_incomplete = true;
            }
            Ok(None) => break,
            Err(_) => {
                had_incomplete = true;
                join_set.abort_all();
                while let Some(res) = join_set.join_next().await {
                    if let Ok((idx, Ok(page))) = res {
                        slots[idx] = Some(page);
                    }
                }
                break;
            }
        }
    }

    let mut rows = Vec::new();
    let mut continuations = HashMap::new();
    for (desc, page_opt) in ordered.into_iter().zip(slots.into_iter()) {
        let Some(page) = page_opt else {
            // Read-only fallback on failure/timeout: never overwrite SQLite cache or refresh TTL.
            if let Some(prev) = existing_by_key.get(desc.key().as_str()) {
                rows.push((*prev).clone());
            } else if let Some(store) = storage {
                let cache_key = home_catalog_cache_key(&desc);
                if let Ok(Some(cached)) = read_home_row_cache(store, &cache_key)
                    && !cached.items.is_empty()
                {
                    rows.push(cached);
                }
            }
            continue;
        };
        let items = if settings.hide_unreleased_content {
            filter_released_items(page.items.clone(), today, now_ms)
        } else {
            page.items.clone()
        };
        let title = settings
            .preferences
            .get(&desc.key())
            .and_then(|p| p.custom_title.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if settings.show_catalog_type {
                    format!("{} - {}", desc.name, desc.content_type)
                } else {
                    desc.name.clone()
                }
            });
        let supports_pagination = desc.supports_pagination();
        let target = match &desc.server_connection_id {
            Some(conn_id) => CatalogTarget::Server {
                connection_id: conn_id.clone(),
                library_id: Some(desc.catalog_id.clone()),
                content_type: desc.content_type.clone(),
                collection_id: None,
            },
            None => CatalogTarget::Addon {
                manifest_url: desc.manifest_url.clone(),
                content_type: desc.content_type.clone(),
                catalog_id: desc.catalog_id.clone(),
                genre: desc.required_genre_default().map(str::to_owned),
                supports_pagination,
            },
        };
        let fresh = HomeCatalogSection {
            key: desc.key(),
            title,
            addon_name: desc.addon_name.clone(),
            owner_key: desc.owner_key().to_owned(),
            target,
            available_item_count: page.raw_item_count,
            has_more: page.next_skip.is_some(),
            items,
            is_collection: false,
            is_pinned_to_top: false,
        };
        if let Some(cont) = desktop_row_continuation(supports_pagination, &page, fresh.items.len())
        {
            continuations.insert(desc.key(), cont);
        }
        let merged = match existing_by_key.get(fresh.key.as_str()) {
            Some(prev) => merge_non_shrinking_row(prev, fresh),
            None => fresh,
        };
        if let Some(store) = storage {
            let cache_key = home_catalog_cache_key(&desc);
            let _ = write_home_row_cache(store, &cache_key, &merged);
        }
        rows.push(merged);
    }

    (rows, continuations, had_incomplete)
}

pub fn write_home_row_cache(
    storage: &AppStorage,
    cache_key: &str,
    section: &HomeCatalogSection,
) -> Result<(), AppError> {
    let json = serde_json::to_string(section)?;
    let expires_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
        .saturating_add(HOME_CACHE_TTL_MS);
    storage.with_conn(|conn| {
        conn.execute(
            "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(namespace, cache_key)
             DO UPDATE SET value_json = excluded.value_json, expires_at = excluded.expires_at",
            (HOME_CACHE_NAMESPACE, cache_key, &json, expires_at),
        )?;
        Ok(())
    })
}

pub fn read_home_row_cache(
    storage: &AppStorage,
    cache_key: &str,
) -> Result<Option<HomeCatalogSection>, AppError> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT value_json, expires_at FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
        )?;
        let mut rows = stmt.query_map([HOME_CACHE_NAMESPACE, cache_key], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
        })?;
        let Some(first) = rows.next() else {
            return Ok(None);
        };
        let (json, expires_at) = first?;
        if expires_at.is_some_and(|exp| exp <= now_ms) {
            return Ok(None);
        }
        let section: HomeCatalogSection = serde_json::from_str(&json)?;
        Ok(Some(section))
    })
}

// ─── Bounded 200-key LRU Prefetch Tracker ───

pub struct DesktopPrefetchTracker {
    cache: Mutex<LruCache<String, ()>>,
}

impl Default for DesktopPrefetchTracker {
    fn default() -> Self {
        Self::new(DESKTOP_PREFETCH_LRU_CAPACITY)
    }
}

impl DesktopPrefetchTracker {
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("cap >= 1");
        Self {
            cache: Mutex::new(LruCache::new(cap)),
        }
    }

    /// Returns `true` if `key` was newly recorded (should prefetch), `false` if already tracked.
    pub fn mark_if_new(&self, key: String) -> bool {
        let Ok(mut guard) = self.cache.lock() else {
            return false;
        };
        if guard.get(&key).is_some() {
            return false;
        }
        guard.put(key, ());
        true
    }

    pub fn contains(&self, key: &str) -> bool {
        self.cache
            .lock()
            .map(|g| g.peek(key).is_some())
            .unwrap_or(false)
    }

    pub fn len(&self) -> usize {
        self.cache.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    fn make_desc(addon_id: &str, url: &str, catalog_id: &str) -> CatalogDescriptor {
        CatalogDescriptor {
            addon_id: addon_id.to_owned(),
            addon_name: addon_id.to_owned(),
            manifest_url: url.to_owned(),
            manifest_version: "1.0.0".to_owned(),
            manifest_description: None,
            manifest_logo_url: None,
            manifest_types: vec!["movie".to_owned()],
            manifest_id_prefixes: Vec::new(),
            content_type: "movie".to_owned(),
            catalog_id: catalog_id.to_owned(),
            name: catalog_id.to_owned(),
            show_in_home: Some(true),
            extra: Vec::new(),
            extra_required: Vec::new(),
            server_connection_id: None,
            configurable: false,
            configuration_required: false,
            adult: false,
            p2p: false,
        }
    }

    fn make_page(id: &str) -> CatalogPage {
        CatalogPage {
            items: vec![MetaPreview {
                id: id.to_owned(),
                content_type: "movie".to_owned(),
                name: id.to_owned(),
                ..Default::default()
            }],
            raw_item_count: 1,
            next_skip: None,
        }
    }

    struct StubCatalogSource {
        descriptors: Vec<CatalogDescriptor>,
        calls_by_owner: Arc<Mutex<HashMap<String, usize>>>,
        mode: &'static str,
        total_calls: Arc<AtomicUsize>,
    }

    impl AddonCatalogSource for StubCatalogSource {
        fn list_catalog_descriptors(
            &self,
        ) -> crate::discovery::port::BoxFuture<'_, Result<Vec<CatalogDescriptor>, AppError>>
        {
            let out = self.descriptors.clone();
            Box::pin(async move { Ok(out) })
        }

        fn fetch_catalog_page(
            &self,
            descriptor: &CatalogDescriptor,
            _extra: &[CatalogExtraValue],
        ) -> crate::discovery::port::BoxFuture<'_, Result<CatalogPage, AppError>> {
            let owner = descriptor.owner_key().to_owned();
            let catalog_id = descriptor.catalog_id.clone();
            let addon_id = descriptor.addon_id.clone();
            self.total_calls.fetch_add(1, Ordering::SeqCst);
            let calls = {
                let mut g = self.calls_by_owner.lock().unwrap();
                let c = g.entry(owner.clone()).or_insert(0);
                *c += 1;
                *c
            };
            let mode = self.mode;
            Box::pin(async move {
                match (mode, addon_id.as_str()) {
                    ("hang_dead", "dead") => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Ok(make_page(&catalog_id))
                    }
                    ("fail_host", "filler") => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        Ok(make_page(&catalog_id))
                    }
                    ("fail_host", "net_fail") => {
                        Err(AppError::Network("connection refused".to_owned()))
                    }
                    ("fail_host", "http_404") => {
                        if calls == 1 {
                            Err(AppError::Http {
                                status: 404,
                                message: "not found".to_owned(),
                            })
                        } else {
                            Ok(make_page(&catalog_id))
                        }
                    }
                    _ => Ok(make_page(&catalog_id)),
                }
            })
        }

        fn fetch_meta_from_addons(
            &self,
            _content_type: &str,
            _id: &str,
        ) -> crate::discovery::port::BoxFuture<
            '_,
            Result<Vec<crate::discovery::port::AddonMetaPayload>, AppError>,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_search_targets(
            &self,
        ) -> crate::discovery::port::BoxFuture<
            '_,
            Result<Vec<crate::discovery::port::ServerSearchTarget>, AppError>,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn fetch_server_search(
            &self,
            _target: &crate::discovery::port::ServerSearchTarget,
            _query: &str,
        ) -> crate::discovery::port::BoxFuture<
            '_,
            Result<Vec<crate::discovery::port::CatalogItemPreview>, AppError>,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn load_home_rows_with_budget_returns_fast_rows_and_preserves_order_when_slow_addon_hangs()
    {
        let src = Arc::new(StubCatalogSource {
            descriptors: vec![
                make_desc("dead", "https://dead.example/manifest.json", "d1"),
                make_desc("dead", "https://dead.example/manifest.json", "d2"),
                make_desc("dead", "https://dead.example/manifest.json", "d3"),
                make_desc("fast", "https://fast.example/manifest.json", "f1"),
                make_desc("fast", "https://fast.example/manifest.json", "f2"),
            ],
            calls_by_owner: Arc::new(Mutex::new(HashMap::new())),
            mode: "hang_dead",
            total_calls: Arc::new(AtomicUsize::new(0)),
        });
        let today = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let started = Instant::now();
        let (rows, _cont, had_timeout) = load_home_rows_with_budget(
            src,
            &HomeCatalogSettings::default(),
            &[],
            None,
            today,
            0,
            Duration::from_millis(80),
        )
        .await;
        assert!(had_timeout);
        assert!(started.elapsed() < Duration::from_millis(500));
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, vec!["fast:movie:f1", "fast:movie:f2"]);
    }

    #[tokio::test]
    async fn load_home_rows_with_budget_short_circuits_failed_host_on_network_error_not_404() {
        let calls = Arc::new(Mutex::new(HashMap::new()));
        let src = Arc::new(StubCatalogSource {
            descriptors: vec![
                make_desc("net_fail", "https://netfail.example/manifest.json", "n1"),
                make_desc("net_fail", "https://netfail.example/manifest.json", "n2"),
                make_desc("http_404", "https://four04.example/manifest.json", "h1"),
                make_desc("http_404", "https://four04.example/manifest.json", "h2"),
                make_desc("filler", "https://f0.example/manifest.json", "z0"),
                make_desc("filler", "https://f1.example/manifest.json", "z1"),
                make_desc("filler", "https://f2.example/manifest.json", "z2"),
                make_desc("filler", "https://f3.example/manifest.json", "z3"),
                make_desc("filler", "https://f4.example/manifest.json", "z4"),
            ],
            calls_by_owner: Arc::clone(&calls),
            mode: "fail_host",
            total_calls: Arc::new(AtomicUsize::new(0)),
        });
        let fallback_row = HomeCatalogSection {
            key: "net_fail:movie:n1".to_owned(),
            title: "Cached n1".to_owned(),
            addon_name: "net_fail".to_owned(),
            owner_key: "https://netfail.example/manifest.json".to_owned(),
            target: CatalogTarget::Addon {
                manifest_url: "https://netfail.example/manifest.json".to_owned(),
                content_type: "movie".to_owned(),
                catalog_id: "n1".to_owned(),
                genre: None,
                supports_pagination: false,
            },
            available_item_count: 1,
            has_more: false,
            items: vec![MetaPreview {
                id: "cached_1".to_owned(),
                content_type: "movie".to_owned(),
                name: "Cached Movie".to_owned(),
                ..Default::default()
            }],
            is_collection: false,
            is_pinned_to_top: false,
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let (rows, _cont, had_incomplete) = load_home_rows_with_budget(
            src,
            &HomeCatalogSettings::default(),
            &[fallback_row],
            None,
            today,
            0,
            Duration::from_secs(2),
        )
        .await;
        // Network error must flag incomplete so partial/fallback rows aren't pinned in home_cache.
        assert!(had_incomplete);
        let map = calls.lock().unwrap();
        // With 7 distinct owners and concurrency 6, round-robin dispatches wave 1 (n1, h1, f0..f3)
        // before n2 acquires a permit, so n1's network error deterministically short-circuits n2.
        assert_eq!(map.get("https://netfail.example/manifest.json").copied(), Some(1));
        assert_eq!(map.get("https://four04.example/manifest.json").copied(), Some(2));
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "net_fail:movie:n1",
                "http_404:movie:h2",
                "filler:movie:z0",
                "filler:movie:z1",
                "filler:movie:z2",
                "filler:movie:z3",
                "filler:movie:z4",
            ]
        );
        assert_eq!(rows[0].title, "Cached n1");
    }
}
