# NuvioDesktop 0.1.45-beta Audit — A1: App Shell, Windowing, Navigation, Visual Design System, Input & i18n

Reference root: `NuvioDesktop@0.1.45-beta`  
Target rebuild: 1:1 from-scratch desktop parity audit. All values, constants, file paths, and line numbers are verified directly from source and resources.

---

## 0. Tech Stack & Key Library Versions

From [`gradle/libs.versions.toml`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/gradle/libs.versions.toml) and [`composeApp/build.gradle.kts`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/build.gradle.kts):

| Concern | Dependency | Version | Source |
| :--- | :--- | :--- | :--- |
| Navigation | `org.jetbrains.androidx.navigation3:navigation3-ui` | `1.2.0` | `libs.versions.toml:11,58`, `build.gradle.kts:1476` |
| Blur / glassmorphism | `dev.chrisbanes.haze:haze` | `1.7.3` | `build.gradle.kts:1456` |
| Lottie animations | `io.github.alexzhirkevich:compottie-lite` | `2.3.3` | `libs.versions.toml:21,71`, `build.gradle.kts:1464` |
| Image loading | `io.coil-kt.coil3:coil-{compose,gif,network-ktor3,network-cache-control,svg}` | `3.6.3` | `libs.versions.toml:22,73-77`, `build.gradle.kts:1363,1444-1453` |
| Dynamic palette | `com.materialkolor.palette:core` (`com.kmpalette.*`) | `4.0.0-beta02` | `libs.versions.toml:29,82`, `build.gradle.kts:1475` |
| Vector icons | `compose.materialIconsExtended` | Compose plugin | `build.gradle.kts:1461` |

Tooling config [`.impeccable/config.json`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/.impeccable/config.json) contains a single detector suppression for `broken-image` on `composeApp/src/desktopMain/resources/player-ui/controls.html` (5 `<img>` elements populated dynamically via `setImageSource` in `controls.js`).

---

## 1. Visual Design System

### 1.1 Theme Architecture (Dark-Only + AMOLED + 13 Palettes)

Sources: [`Theme.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Theme.kt), [`ThemeColors.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/ThemeColors.kt), [`AppTheme.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/AppTheme.kt), [`ThemeAccent.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/ThemeAccent.kt), [`CustomThemeColors.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/CustomThemeColors.kt), [`CustomThemePalette.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/CustomThemePalette.kt), [`ThemeAccess.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/membership/ThemeAccess.kt).

- **No light theme exists.** `NuvioTheme(darkTheme: Boolean = isSystemInDarkTheme(), ...)` ignores `darkTheme` completely and always builds `darkColorScheme(...)` (`Theme.kt:48-64, 217-227`).
- **Default theme:** `AppTheme.WHITE` (or first entitled supporter theme if no explicit preference is saved — `ThemeAccess.kt:25-36`).
- **AMOLED mode (`amoledEnabled`, default `false`):** Overrides **only** `colorScheme.background` and `tokens.colors.background` / `nativeChrome` to `Color.Black` (`#000000`); `surface`, `surfaceElevated`, `surfaceCard`, `surfaceSheet`, `surfaceDialog`, and `surfacePopover` keep the palette's tinted grays (`Theme.kt:54`, `Tokens.kt:372`).
- **Supporter vs Standard themes (`ThemeAccess.kt:6-23`):**
  - Supporter (entitlement-gated): `GOLD`, `JADE`, `ROSE_GOLD`, `ARCTIC_BLUE`, `GRAPHITE`.
  - Custom: `CUSTOM` (free users restricted to **solid** color via `CustomThemeColors.solid(colors.second)`; members unlock 3-stop gradient — `ThemeAccess.kt:38-39`).
  - Standard (always available): `WHITE`, `CRIMSON`, `OCEAN`, `VIOLET`, `EMERALD`, `AMBER`, `ROSE`.
- **Persistence:** Per-profile in `DesktopStorage.store("nuvio_theme_settings")` (`ThemeSettingsStorage.desktop.kt:34-43`). Synced across devices via `exportToSyncPayload` / `replaceFromSyncPayload`, **except** `selected_app_language` which is global/non-synced (`ThemeSettingsStorage.desktop.kt:24-39, 98-115`).

#### Complete Palette Table (`ThemeColors.kt:28-184`)

| `AppTheme` | `secondary` (primary) | `secondaryVariant` | `onSecondary` / `onSecondaryVariant` | `accentGradient` | `nativeAccentHex` | `focusRing` | `focusBackground` | `background` | `backgroundElevated` | `backgroundCard` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `GOLD` | `#E8A91C` | `#9A6200` | `#111111` / `#FFFFFF` | `#8A5700`, `#E8A91C`, `#FFF1A8`, `#FFD45C`, `#9A6200` | `#FFD45C` | `#FFD45C` | `#3D2D1A` | `#0F0E0B` | `#1D1A14` | `#262116` |
| `JADE` | `#22D37C` | `#0BBF9A` | `#111111` / `#111111` | `#7BF08D`, `#22D37C`, `#0BBF9A` | `#7BF08D` | `#7BF08D` | `#153A2C` | `#0B0F0D` | `#141D18` | `#16251D` |
| `ROSE_GOLD` | `#EC70A9` | `#B75AFF` | `#111111` / `#FFFFFF` | `#B75AFF`, `#EC70A9`, `#FFB37A` | `#FFB37A` | `#FFB37A` | `#442037` | `#100C0F` | `#1F161D` | `#281A24` |
| `ARCTIC_BLUE` | `#3185F5` | `#4D55E8` | `#FFFFFF` / `#FFFFFF` | `#4DE3FF`, `#3185F5`, `#4D55E8` | `#4DE3FF` | `#4DE3FF` | `#172844` | `#0B0E14` | `#141A24` | `#161E2A` |
| `GRAPHITE` | `#AAB2BE` | `#687381` | `#111111` / `#FFFFFF` | `#F3F5F7`, `#AAB2BE`, `#687381` | `#F3F5F7` | `#F3F5F7` | `#30343A` | `#0C0D0F` | `#17191D` | `#20242A` |
| `CRIMSON` | `#E53935` | `#C62828` | `#FFFFFF` / `#FFFFFF` | solid (`secondary`) | `#E53935` | `#FF5252` | `#3D1A1A` | `#0D0D0D` | `#1A1A1A` | `#241A1A` |
| `OCEAN` | `#1E88E5` | `#1565C0` | `#FFFFFF` / `#FFFFFF` | solid | `#1E88E5` | `#42A5F5` | `#1A2D3D` | `#0D0D0F` | `#1A1A1E` | `#1A1F24` |
| `VIOLET` | `#8E24AA` | `#6A1B9A` | `#FFFFFF` / `#FFFFFF` | solid | `#8E24AA` | `#AB47BC` | `#2D1A3D` | `#0D0D0F` | `#1A1A1E` | `#1F1A24` |
| `EMERALD` | `#43A047` | `#2E7D32` | `#FFFFFF` / `#FFFFFF` | solid | `#43A047` | `#66BB6A` | `#1A3D1E` | `#0D0D0D` | `#1A1A1A` | `#1A241A` |
| `AMBER` | `#FB8C00` | `#EF6C00` | `#FFFFFF` / `#FFFFFF` | solid | `#FB8C00` | `#FFA726` | `#3D2D1A` | `#0F0D0D` | `#1E1A1A` | `#24201A` |
| `ROSE` | `#D81B60` | `#C2185B` | `#FFFFFF` / `#FFFFFF` | solid | `#D81B60` | `#EC407A` | `#3D1A2D` | `#0D0D0D` | `#1A1A1A` | `#241A1F` |
| `WHITE` | `#F5F5F5` | `#E0E0E0` | `#111111` / `#111111` | solid | `#F5F5F5` | `#FFFFFF` | `#303030` | `#0D0D0D` | `#1A1A1A` | `#222222` |
| `CUSTOM` | `gradient[1]` | `gradient[2]` | auto (`lum > 0.179f` -> Black else White) | 3 stops (default `#B75AFF,#EC70A9,#FFB37A`) or solid | `maxLum` hex | `gradient.maxBy(luminance)` | `lerp(#242424, accent, 0.18)` | `lerp(#0C0D0F, accent, 0.025)` | `lerp(#17191D, accent, 0.045)` | `lerp(#20242A, accent, 0.06)` |

`ThemeColorPicker.kt:42-45` preset swatches: `#FF6B6B`, `#FFB37A`, `#FFD45C`, `#22D37C`, `#4DE3FF`, `#3185F5`, `#B75AFF`, `#EC70A9`, `#FFFFFF`.

#### Material 3 `ColorScheme` Mapping & Fixed Semantic Colors (`Theme.kt:45-64`, `Tokens.kt:371-432`)

| Token | Value |
| :--- | :--- |
| `colorScheme.primary` / `onPrimary` | `palette.secondary` / `palette.onSecondary` |
| `colorScheme.primaryContainer` / `onPrimaryContainer` | `palette.focusBackground` / `#111111` if `lum > 0.5f` else `#F5F7F8` |
| `colorScheme.secondary` / `onSecondary` | `palette.secondaryVariant` / `palette.onSecondaryVariant` |
| `colorScheme.background` / `surface` / `surfaceVariant` | `(amoled ? #000000 : palette.background)` / `palette.backgroundElevated` / `palette.backgroundCard` |
| `textPrimary` (`onBackground`, `onSurface`) | `#F5F7F8` |
| `textSecondary` | `#B8BEC5` |
| `textMuted` (`onSurfaceVariant`, `neutral`) | `#969CA3` |
| `textDisabled` | `#969CA3` @ `0.38f` alpha |
| `textInverse` | `#111111` |
| `borderDefault` (`outline`) / `borderSubtle` / `borderStrong` | `#252A2A` / `#252A2A` @ `0.55f` / `#3A4040` |
| `borderFocus` / `borderSelected` | `palette.focusRing` / `accent` @ `0.75f` |
| `success` / `warning` / `danger` (`error`) / `onError` / `info` | `#66BB6A` / `#FFC857` / `#E36A8A` / `#FCE5EC` / `#42A5F5` |
| `parentalGuide` | `#5D1F1F` |
| `overlayScrim` | `#000000` @ `0.56f` |
| `overlayHover` / `overlayPressed` / `overlaySelected` / `overlayDisabled` | `#FFFFFF` @ `0.08f` / `0.12f` / `0.15f`; `#000000` @ `0.38f` |
| `shimmer` / `skeleton` | `#FFFFFF` @ `0.10f` / `0.06f` |
| `playerControlsBackground` / `playerControlsForeground` | `#000000` @ `0.72f` / `#FFFFFF` |
| `playerTimelineTrack` / `playerTimelineFill` / `playerSubtitlePreview` | `#FFFFFF` @ `0.30f` / `accent` / `#000000` @ `0.55f` |
| Ripple (`LocalRippleConfiguration`) | `RippleConfiguration(color = Color.Black)` (`Theme.kt:195-197`) |

Gradient helper (`ThemeAccent.kt:11-26`): `accentBrush()` / `focusRingBrush()` return `Brush.linearGradient(accentGradient)` when `size >= 2`, else `SolidColor(...)`. `Modifier.gradientMask(brush)` uses `CompositingStrategy.Offscreen` + `BlendMode.SrcIn`.

### 1.2 Typography & Bundled Fonts

Bundled font files in `composeApp/src/commonMain/composeResources/font/`:
- `jetbrains_sans_regular.ttf` (`88,220 B`) -> `FontWeight.Normal` (`400`), `FontStyle.Normal`
- `jetbrains_sans_semibold.ttf` (`88,636 B`) -> `FontWeight.SemiBold` (`600`), `FontStyle.Normal`
- `jetbrains_sans_bold.ttf` (`88,596 B`) -> `FontWeight.Bold` (`700`), `FontStyle.Normal`

Family name in Compose: `JetBrainsSans` (`Theme.kt:66-72`). **No italic, medium, or extrabold TTFs are bundled**; any other weight falls back to synthetic/nearest weight.

#### Material 3 `NuvioTypography` (`Theme.kt:74-127`)

| Slot | Size | Line Height | Weight | Letter Spacing |
| :--- | :--- | :--- | :--- | :--- |
| `displayLarge` | `38.sp` | `42.sp` | Bold (`700`) | `-1.2.sp` |
| `headlineLarge` | `26.sp` | `30.sp` | SemiBold (`600`) | `-0.8.sp` |
| `titleLarge` | `18.sp` | `24.sp` | SemiBold (`600`) | `0.sp` |
| `titleMedium` | `16.sp` | `20.sp` | SemiBold (`600`) | `0.sp` |
| `bodyLarge` | `15.sp` | `22.sp` | Normal (`400`) | `0.sp` |
| `bodyMedium` | `14.sp` | `20.sp` | Normal (`400`) | `0.sp` |
| `labelLarge` | `14.sp` | `18.sp` | SemiBold (`600`) | `0.sp` |
| `labelMedium` | `12.sp` | `14.sp` | SemiBold (`600`) | `0.8.sp` |

*(Unspecified M3 slots like `bodySmall`, `labelSmall`, `headlineSmall` inherit Material 3 defaults.)*

#### Custom `MaterialTheme.nuvioTypeScale` (`Theme.kt:129-193`, `TypeScale.kt:9-39`)

| Token | Size | Line Height | Weight (in `NuvioTheme`) |
| :--- | :--- | :--- | :--- |
| `labelXs` | `11.sp` | `14.sp` | SemiBold |
| `labelSm` | `12.sp` | `15.sp` | SemiBold |
| `bodySm` | `13.sp` | `18.sp` | Normal |
| `bodyMd` | `14.sp` | `20.sp` | Normal |
| `bodyLg` | `16.sp` | `22.sp` | Normal |
| `titleSm` | `18.sp` | `22.sp` | SemiBold |
| `titleMd` | `22.sp` | `26.sp` | SemiBold |
| `titleLg` | `28.sp` | `32.sp` | SemiBold |
| `displaySm` | `32.sp` | `36.sp` | Bold |
| `displayMd` | `48.sp` | `52.sp` | Bold |

#### Desktop UI & Font Scaling (`Theme.kt:199-243`, `App.kt:136-143`)

- **Fixed desktop font scale:** `NuvioDesktopFontScale = 1.08f` (applied unconditionally to `LocalDensity.fontScale` when `isDesktop`).
- **Dynamic window UI scale:** `desktopUiScaleForWindow(widthDp, heightDp) = minOf(widthDp / 1280f, heightDp / 820f).coerceIn(1.0f, 1.18f)`. Multiplies `LocalDensity.density`.
- **Raw platform density escape hatch:** `LocalNuvioPlatformDensity` exposes the unscaled host `Density` (needed by `PlatformPlayerSurface` even in bare smoke mode — `Main.kt:308-311`).

### 1.3 Complete Design Tokens (`Tokens.kt:17-526`)

- **Spacing (`NuvioTokens.Space`):** `0`, `0.5` (`hairline`), `1`, `2`, `3`, `4`, `5`, `6`, `7`, `8`, `10`, `12`, `14`, `16`, `18`, `20`, `22`, `24`, `28`, `32`, `36`, `40`, `48`, `56`, `64`, `72`, `80`, `96` dp.
- **Semantic Spacing (`MaterialTheme.nuvio.spacing`):** `screenHorizontal = 16`, `screenTop = 10`, `screenBottom = 18`, `sectionGap = 24`, `listGap = 12`, `railGap = 14`, `cardPadding = 18`, `cardPaddingCompact = 14`, `controlGap = 8`, `dialogPadding = 20`, `sheetPadding = 20`, `playerOverlayPadding = 24` dp.
- **Radii (`NuvioTokens.Radius`):** `none = 0`, `xs = 4`, `sm = 6`, `md = 8`, `lg = 12`, `xl = 16`, `xxl = 24`, `full = 999` dp. Aliases: `card = 24`, `compactCard = 12`, `sheet = 24` *(note: `NuvioModalBottomSheet` overrides to `28.dp`)*, `dialog = 28`, `button = 16`, `chip = 999`, `poster = 12`, `avatar = 999`, `playerPanel = 24` dp.
- **Borders:** `hairline = 0.5.dp`, `thin = 1.dp`, `medium = 2.dp`.
- **Elevation:** `none = 0`, `raised = 2`, `modal = 8`, `overlay = 12`, `playerControls = 4` dp.
- **Opacity:** `invisible = 0f`, `subtle = 0.06f`, `hover = 0.08f`, `pressed = 0.12f`, `selected = 0.15f`, `overlayLight = 0.35f`, `disabled = 0.38f`, `medium = 0.52f`, `overlayMedium = 0.56f`, `muted = 0.60f`, `secondary = 0.70f`, `strong = 0.75f`, `overlayHeavy = 0.82f`, `visible = 1f`.
- **Motion:** `instant = 0ms`, `fast = 150ms`, `normal = 220ms`, `sheetEnter = 300ms`, `sheetExit = 250ms`, `slow = 400ms`, `cinematic = 700ms`. Easings: `standard = CubicBezierEasing(0.2f, 0f, 0f, 1f)`, `emphasized = (0.2, 0, 0, 1)`, `decelerate = (0, 0, 0, 1)`, `accelerate = (0.3, 0, 1, 1)`.
- **Icon Sizes:** `xs = 12`, `sm = 16`, `md = 20`, `lg = 24`, `xl = 32`, `xxl = 40` dp.
- **Z-Index Layers:** `base = 0f`, `stickyHeader = 2f`, `navigation = 4f`, `sheet = 8f`, `dialog = 10f`, `playerOverlay = 12f`, `toast = 16f` *(overlay overrides in `MainAppContent.kt`: floating prompt `15f`, toast `20f`, controller hints `100f`)*.
- **Component Defaults:** `navItemShape = RoundedCornerShape(16.dp)`, `navIconSize = 32.dp`, `navItemMaxWidth = 150.dp`, `sheetMaxWidth = 520.dp`, `dialogMaxWidth = 460.dp`, `chipHorizontalPadding = 14.dp`, `chipVerticalPadding = 8.dp`, `posterRadius = 12.dp`, `avatarSize = 48.dp`, `playerPanelMaxWidth = 600.dp`.

### 1.4 Surfaces, Cards, Pills, Dialogs, Sheets & Overlays

- **Rim Highlight (`SurfaceEdge`, [`Gradients.kt:22-24`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Gradients.kt#L22-L24)):** `1.dp` vertical gradient stroke from `White@0.16` -> `White@0.04`, used on dialogs, bottom sheets, and dropdown menus.
- **Card Depth Effect ([`CardDepthEffect.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/CardDepthEffect.kt), [`CardDepthStyleRepository.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/CardDepthStyleRepository.kt)):** Single-pass `drawWithCache` combining:
  - Top specular sheen over top `22%` of height (`White@sheenStrength/100` -> `Transparent`).
  - `1.dp` vertical-gradient border (`White@edgeTop` -> `White@(edgeTop * (0.33 + 0.67 * coverage))` -> `White@(edgeTop * coverage)`).
  - Uses fast `drawRoundRect` path instead of stencil `clipPath` when uniform/compatible corners.
  - Defaults: `enabled = false`, `edgeStrength = 28`, `sheenStrength = 10`, `edgeCoverage = 0`; per-surface toggles for `Posters`, `ContinueWatching`, `EpisodeCards`, `Cast`, `Trailers` (`nuvio_card_depth_style` store).
- **Poster Card Defaults ([`PosterCardStyleRepository.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/PosterCardStyleRepository.kt), [`PosterCardDimensions.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/PosterCardDimensions.kt)):** `widthDp = 126`, `heightDp = 189` (2:3), `cornerRadiusDp = 12`, `desktopCatalogPosterScale = 1.4f`, `landscapeAspectRatio = 1.77f`, `landscapeWidthScale = 180f/110f`, `hoverPreviewEnabled = true` (`2000ms` default, `500..5000ms` step `500ms`), `animatedArtworkMode = Always`, `showLibraryBadge = true`.
- **Dialogs ([`Dialog.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Dialog.kt)):** `BasicAlertDialog` with `platformTouchScroll()`, max width `460.dp`, `28.dp` radius, `surfaceDialog`, `1.dp` `SurfaceEdge` border, `20.dp` padding, `12.dp` vertical gap. Buttons: `minHeight = 48.dp`, `16.dp` radius, `10.dp` gap; auto-stacks vertically (reversed order) when intrinsic width exceeds equal split. Styles: `Primary` (`accent`), `Secondary` (`textPrimary@0.08`), `Destructive` (`danger`). Option rows: `12.dp` radius, `accent@0.15` when selected else `textPrimary@0.06`, trailing `Icons.Rounded.Check`.
- **Bottom Sheets ([`BottomSheet.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/BottomSheet.kt), [`NativeBottomSheet.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/NativeBottomSheet.desktop.kt)):** `usesNativeNuvioBottomSheet = false` on desktop (always Compose `ModalBottomSheet`). Floating rounded container inset `10.dp` from edges, **`28.dp` radius** (differs from token `24.dp`), `surfaceSheet`, `1.dp` `SurfaceEdge` border, `overlayScrim` (`Black@0.56`), drag handle `36×4.dp` pill (`borderStrong`). Windows wraps content (excluding drag handle) in `platformTouchScroll()`. Action rows: `minHeight = 56.dp`, `12.dp` radius, `36×36.dp` icon box (`accent@0.15`), `controllerFocusable` in `Overlay` zone (`groupKey = "bottom_sheet_actions"`).
- **Dropdown Menu ([`Menu.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Menu.kt)):** `minWidth = 180.dp`, `20.dp` radius, `surfacePopover`, `shadowElevation = 12.dp`, `1.dp` `SurfaceEdge` border, default offset `(0.dp, 6.dp)`.
- **Chips ([`Chip.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Chip.kt)):** `8.dp` radius *(distinct from `NuvioTokens.Radius.chip = 999.dp`)*, `1.dp` border (`borderSelected` / `borderStrong` / `borderDefault`), fill `overlaySelected` when active else transparent, padding `12.dp × 8.dp`.
- **Standard Shell Primitives ([`Components.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/Components.kt)):**
  - `NuvioScreen`: `NuvioReorderableLazyColumn` + `nuvioDesktopDragScroll` + `RegisterControllerVerticalScroll` + `NuvioDesktopVerticalScrollbar` (inset `vertical = 8.dp, horizontal = 4.dp`).
  - `NuvioScreenHeader`: `displayLarge` title, optional `ArrowBack`, trailing `FullscreenActionButton` (`48×48.dp`, icon `24.dp`) + custom actions.
  - `NuvioPrimaryButton`: full width, `52.dp` height (`48 + 4`), `16.dp` radius, animated text crossfade.
  - `NuvioBackButton`: `40×40.dp`, transparent container on desktop unless `showContainerOnDesktop = true`.
  - `NuvioToastHost`: top-center, `16.dp` radius, `surfacePopover`, `tonal = 2.dp`, `shadow = 12.dp`, default `2500ms`, `fade + slideInVertically(-it)`.
- **Floating Resume Prompt ([`FloatingPrompt.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/FloatingPrompt.kt)):** bottom-center above `72.dp`, desktop `maxWidth = 520.dp`, `24.dp` radius, `surfacePopover`, `shadow = 8.dp`, `54×78.dp` poster thumbnail, `42×42.dp` circular play button, `8.dp` progress track, auto-dismiss `15_000ms`, vertical swipe-dismiss threshold `80f` px.
- **Poster Zoom Context Overlay ([`PosterZoomActionOverlay.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/PosterZoomActionOverlay.kt)):** Apple-style shared-element lift with `spring(NoBouncy, 340f)` open / `460f` close, menu `spring(0.8f, 420f)` staggered `0.07f`/row, menu width `min(280.dp, maxWidth - 48.dp)`, `20.dp` radius, `surfaceElevated`, `0.5.dp` `textPrimary@0.08` dividers, `18.dp` final poster radius, `36.dp` Haze backdrop blur + `Black@0.45` scrim. Destructive removal triggers ash/disintegration burn animation (`DisintegratingContainer`).

### 1.5 Blur, Glassmorphism, Gradients & Motion Systems

#### Haze (`dev.chrisbanes.haze:1.7.3`) Call Sites

| Surface | Blur Radius | Tint / Scale | Source |
| :--- | :--- | :--- | :--- |
| `TabletFloatingTopBar` | `14.dp` (when frosted) | `#1C1C1E@0.30` frosted / `#0F0F11@0.20` idle + top sheen | `AppShellComponents.kt:364-370, 488-489` |
| `DesktopNavigationBar` | `14.dp` (when frosted) | `#1C1C1E@0.30` frosted / `#0F0F11@0.20` idle + top sheen (`White@0.14 -> 0.03 -> 0`) | `DesktopNavigationBar.kt:38-45, 76-82, 124` |
| `NuvioNavigationBar` (mobile pill) | `24.dp` | `#1C1C1E@0.55` (with haze) / `0.82` (fallback) | `NavigationBar.kt:181-189` |
| `ProfilePopupContent` | `24.dp` | `bg=#1C1C1E`, tint `0.55`, fallback `0.94`, `noiseFactor = 0f` | `ProfilePopupContent.kt:113-118` |
| `NuvioPosterZoomActionOverlay` | `36.dp` | `HazeInputScale.Auto`, `noiseFactor = 0f`, `Rectangle` edges, `Black@0.45` scrim | `PosterZoomActionOverlay.kt:323-336` |
| `StreamsTabletLayout` (both layouts) | `56.dp` | `HazeInputScale.Fixed(0.66f)`, `Black@0.36` overlay, `24.dp` radius | `StreamsTabletLayout.kt:256-260, 434-438` |

#### Gradients & Software Blur

- **`nuvioOverlayGradientBrush()` (`Gradients.kt:7-20`):** Diagonal linear gradient `(0,0) -> (1000,1600)`: `#21113B` (0–12%), `#1A0E2F` (24%), `#130A23` (34%), `#0A060F` (44%), `#050408` (58%), `#000000` (64–100%).
- **`backdropScrim` (`ArtworkBackdrop.kt:50-54`):** Vertical gradient `Black@0.34` (0%) -> `0.48` (55%) -> `0.64` (100%).
- **`featherArtwork()` (`ArtworkBackdrop.kt:108-132`):** Offscreen `DstIn` mask starting at `58%` height with 17-stop Ken Perlin smootherstep (`6t^5 - 15t^4 + 10t^3`).
- **`desktopHeroGradients()` (`HeroArtwork.kt:85-109`):** Top fade `160.dp` (`tint@0.82 -> 0`) + left side fade across `54%` width (`0.96 -> 0.90 -> 0.76 -> 0.54 -> 0.30 -> 0.12 -> 0`). Scroll parallax `0.38f`, zoom `1 + offset*0.0001` (down) / `0.002` (up) capped at `1.3f`.
- **`ProfileMeshBackground` (`ProfileMeshBackground.kt:18-91`):** Black base + 4 layered radial gradients derived from profile color (520ms color tween): primary (`lerp(black, p, 0.58)` @ `0.46` top-left), profile highlight (`0.24`), `colorScheme.secondary` (`0.16` top-right), `colorScheme.tertiary` (`0.08` mid-left).
- **CPU Backdrop Blur (`ArtworkBackdrop.kt:138-189`):** 3-pass separable box blur, `radius = max(2, min(w,h) / 12)`. Results cached in an 8-entry LRU `linkedMapOf<String, ImageBitmap>` (`ArtworkBackdrop.kt:49, 77`).
- **Skeleton / Shimmer (`Shimmer.kt`):** Shared `SkeletonAnimationProvider` singleton `Animatable` (2400ms linear infinite), active **only** while `consumers > 0` on active screen. Root-coordinate-aligned sweeping band (`0.7 * rootWidth` for skeleton, `0.8 * width` `DstIn` for shimmer).
- **Loading Indicator (`LoadingIndicator.kt`):** Custom Canvas arc (2000ms 60-frame cycle, `CubicBezierEasing(0.333f, 0f, 0.667f, 1f)`), uses `palette.accentBrush()`, paused when `!LocalScreenActive.current`.
- **Jelly Navigation Bar Physics ([`JellyMotion.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/jelly/JellyMotion.kt), [`JellySpring.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/jelly/JellySpring.kt), [`JellyDrawing.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/jelly/JellyDrawing.kt)):** Analytical damped harmonic springs: position `(stiff=1000, damp=1.0)`, velocity `(300, 0.5)`, press `(1000, 1.0)`, pill scaleX `(250, 0.6)`, pill scaleY `(250, 0.7)`, panel `(300, 1.0)`, distortion/glow `(240/0.9, 18/(2*sqrt(240*0.9)))`. Drag target scales to `1.3x` pill and `1.025x` track with `300.dp` radial accent glow (`0.15f` peak).

### 1.6 Dynamic Artwork Palette Extraction (`kmpalette`)

Exactly **3** call sites exist:
1. [`HeroArtwork.kt:42-48`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/HeroArtwork.kt#L42-L48): Loads `128px` exact thumbnail (`ArtworkBackdrop.kt:56-63`), desktop `sampleArtwork()` downscales to `<= 12,544 px²` (`~112×112`, `ArtworkBackdrop.desktop.kt:18-35`), runs `Palette.from(sample.bitmap, scale = false).generate()` on `Dispatchers.Default`, extracts `dominantSwatch?.rgb`.
2. [`MetaDetailsScreen.kt:1245-1290`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/details/MetaDetailsScreen.kt#L1245-L1290): Uses `rememberDominantColorState` + `rememberPainterDominantColorState` (skipped when `desktopCinematic` uses `HeroArtwork.dominant`), blends via `dominantBackdropBlendColor()` at **`fraction = 0.42f`** (`ThemeColors.kt:19-26`), animated over `320ms LinearOutSlowInEasing`. Also drives adaptive scrollbar contrast.
3. [`StreamsTabletLayout.kt:57`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/streams/StreamsTabletLayout.kt#L57): Imports `rememberPainterDominantColorState` for stream-view backdrop tinting.

### 1.7 Lottie Animations (`compottie-lite`)

Single call site: [`LaunchAnimation.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/LaunchAnimation.kt).
- Plays once at `220.dp × 220.dp` on initial launch (`introPending = true` unless `MotionDurationScale == 0f`).
- Uses `cache = null`, reads `files/splash.json` (for `ORIGINAL`) or `files/splash_<icon.key>.json`.
- Waits until `Lifecycle.State.STARTED` on desktop (`RESUMED` on mobile) + 1 frame, then linearly animates `0f -> 1f` over `animation.duration`. Falls back to `Res.drawable.launch_symbol` until parsed.

All 7 bundled JSONs in `composeApp/src/commonMain/composeResources/files/` share identical timing: `1536×1536`, `60 fps`, `ip=0`, `op=72`, **duration `1.2s`**, Lottie `v5.12.2`, `nm="Splash"`:
`splash.json` (`191,469 B`), `splash_arctic_blue.json` (`191,486 B`), `splash_copper.json` (`191,510 B`), `splash_emerald.json` (`191,504 B`), `splash_gold.json` (`191,494 B`), `splash_graphite.json` (`191,483 B`), `splash_rose_gold.json` (`191,491 B`).
*(Also in `files/`: `silero_vad_v5_16k.bin` (`487,238 B`), `licenses/audio_sync_NOTICE.md` (`13,765 B`).)*

### 1.8 Icon & Drawable System

- **Primary UI icons:** `compose.materialIconsExtended` (`Icons.Filled.Home`, `Icons.Rounded.Settings`, etc.).
- **Platform-mapped custom icons (`AppIconResource`, [`AppIconPainter.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/AppIconPainter.desktop.kt)):** 8 SVGs: `ic_player_play.svg`, `ic_player_pause.svg`, `ic_player_aspect_ratio.svg`, `ic_player_subtitles.svg`, `ic_player_audio_filled.svg`, `ic_player_source.svg`, `ic_player_episodes.svg`, `library_add_plus.svg`.
- **Navigation drawables (`composeResources/drawable/`):** `sidebar_search.xml` and `sidebar_library.xml` are actively used across sidebar/top bar/classic bar. `sidebar_home.xml` and `sidebar_settings.xml` exist on disk but shell bars use `Icons.Filled.Home` and `Icons.Rounded.Settings` instead (`AppShellComponents.kt:530,836,869`).
- **Brand & Partner Assets:** `app_icon_<key>.png` + `app_icon_<key>_transparent.png` (7 each), `app_logo_wordmark_<key>.png` (7) + legacy `app_logo_wordmark.png`, `launch_symbol.png`, `compose-multiplatform.xml`, `emby_logo.xml`, `jellyfin_logo.png`, `plex_logo.xml`, `silo_logo.xml`, `introdb_favicon.png`, `mdblist_logo.svg`, `simkl_logo_glyph.svg`, `simkl_logo_wordmark.svg`, `trailer_play_button.svg`, `trakt_logo_wordmark.svg`, `trakt_tv_favicon.svg`.
- **Rating Badges (multi-density `drawable-{mdpi,hdpi,xhdpi,xxhdpi,xxxhdpi}/`):** 13 PNGs per bucket (65 total): `rating_audience_score`, `rating_audience_stale`, `rating_audience_verified_hot`, `rating_imdb`, `rating_letterboxd`, `rating_mal`, `rating_metacritic`, `rating_rotten_tomatoes`, `rating_rotten_tomatoes_certified`, `rating_rotten_tomatoes_rotten`, `rating_tmdb`, `rating_tmdb_small`, `rating_trakt`.

---

## 2. Desktop Windowing & Shell Behavior

Sources: [`Main.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/Main.kt), [`DesktopWindowChrome.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/DesktopWindowChrome.kt), [`DesktopAppFullscreen.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/DesktopAppFullscreen.kt), [`DesktopWindowModeStorage.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/DesktopWindowModeStorage.kt), [`DesktopMaximizedBounds.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/DesktopMaximizedBounds.kt), [`DesktopAppMenuBar.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/DesktopAppMenuBar.kt), [`MacosTitleBarDoubleClick.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/MacosTitleBarDoubleClick.kt), [`DesktopSystemTrayIcon.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/window/DesktopSystemTrayIcon.kt), [`DesktopTraySettings.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/DesktopTraySettings.desktop.kt), [`DesktopRendererSettings.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/DesktopRendererSettings.desktop.kt), [`PlatformInsets.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/PlatformInsets.desktop.kt).

### 2.1 Startup Order (`Main.kt:79-101`)

Order is load-bearing:
1. **Linux only:** `NativePlayerBridge.initGtkEarly()` **before** AWT/Compose/Skia (prevents `GdkDisplayManager` conflict with Skiko).
2. `applyDesktopRendererPreference()` — sets `skiko.renderApi=OPENGL` if stored preference enabled on Windows non-ARM64 and no external `SKIKO_RENDER_API` / `skiko.renderApi` override exists (`DesktopRendererSettings.desktop.kt:38-89`).
3. `SentryInitializer.start()`, `DesktopJnaBootstrap.configure()`, `configureDesktopQuickJsLibrary()`.
4. `configureDesktopChrome()` — macOS sets `apple.awt.application.appearance=NSAppearanceNameDarkAqua` and `apple.laf.useScreenMenuBar=true`.
5. `configureLinuxSwingGlobalsBeforeAwt()` — calls `configureSwingGlobalsForCompose(useAutoDpiOnLinux = sun.java2d.uiScale == null && skiko.linux.autodpi == "true")` before `Desktop.getDesktop()` touches AWT (fixes Linux HiDPI 1x bug `#514`).
6. `installDesktopOpenUriHandler()` & `handleDesktopLaunchArgs(args)`.
7. `preloadNativePlayerBridgeAsync()`, `ProfileRepository.loadCachedProfiles()`, `AppIconRepository.ensureLoaded()`, `AutoSyncPreferencesDesktop.initialize()`, `DiscordPresenceManager.start()`.
8. **After `SwingWindow` peer exists (`Main.kt:181-188`):** `applyNativeDesktopWindowChrome(window)`, `installLinuxExtendedMouseButtons()`, `installWindowsTouchScroll()`, `fullscreenController.applyRestoredFullscreenState(...)`.

JVM flags (`build.gradle.kts:1527-1536`): `-Xms256m`, `-Xmx2g`, `-XX:MinHeapFreeRatio=15`, `-XX:MaxHeapFreeRatio=50`, `-XX:G1PeriodicGCInterval=15000`, `-XX:+ExplicitGCInvokesConcurrent`.  
Smoke harness: `-Dnuvio.desktop.smokePlayerUrl=...` or `NUVIO_DESKTOP_SMOKE_PLAYER_URL` renders bare `NuvioTheme { PlatformPlayerSurface(...) }` titled `"Nuvio Player Smoke"` (`Main.kt:107-111, 158, 307-321`).

### 2.2 Window Size, Saved Bounds & Multi-Monitor Fixes

- **Window class:** `SwingWindow` (`title = "Nuvio"`). Native AWT background (`window`, `rootPane`, opaque `contentPane`): `#0D0D0D` (`Main.kt:75, 169-174`).
- **Default initial size:** `1280.dp × 820.dp`; position `WindowPosition.PlatformDefault` (`Main.kt:125-133`).
- **Initial placement:** Non-macOS starts `WindowPlacement.Maximized` if `wasMaximized != false || savedGeometry == null`; macOS starts `Floating` (`Main.kt:115-120`). Non-Windows restores `WindowPlacement.Fullscreen` directly; Windows emulates fullscreen natively post-peer (`Main.kt:121-125, 187`).
- **Minimum window size:** **None** enforced on the main window. (Only `DesktopPlayerPipWindow.kt:34` sets `minimumSize = Dimension(320, 180)`.)
- **Saved bounds store (`nuvio_window_state`, global/non-profile-scoped):** Keys `was_fullscreen`, `was_maximized`, `window_x`, `window_y`, `window_width`, `window_height`. Only persisted when non-minimized and non-fullscreen; coordinates saved only while `WindowPlacement.Floating && position.isSpecified`. `MinUsableSize = 200f` rejects degenerate sliver bounds (`1×38`, `#1116`), and load-time checks require window center `(x + w/2, y + h/2)` to lie inside at least one connected screen device's `bounds` (`DesktopWindowModeStorage.kt:19-78`).
- **Windows multi-monitor maximize fix (`DesktopMaximizedBounds.kt`):** Listens to `componentMoved`/`componentResized`; when `GraphicsConfiguration` changes, updates `frame.maximizedBounds` to `null` (primary) or screen bounds minus `Toolkit.getScreenInsets(gc)` (non-primary) to work around JDK-8176359 / JDK-8231564 / JDK-8187616 / JDK-8263086.

### 2.3 Titlebar & Native Chrome Per OS

| OS | Chrome Mode | Exact Behavior |
| :--- | :--- | :--- |
| **Windows** | Native titlebar styled dark | Calls `NativePlayerBridge.applyWindowChrome(hwnd, darkMode=true, caption=0x0D0D0D, border=0x0D0D0D, text=0xF5F7F8)` (`DesktopWindowChrome.kt:27-41`). Window icons loaded from multi-size `.ico`. |
| **macOS** | Full-window content + native traffic lights | Pre-peer rootPane properties: `apple.awt.fullWindowContent=true`, `apple.awt.transparentTitleBar=true`, `apple.awt.windowTitleVisible=false`. `NSAppearanceNameDarkAqua` + `apple.laf.useScreenMenuBar=true`. `ProvideDesktopWindowInsets` injects `28.dp` top inset into `captionBar`/`statusBars`/`systemBars` (0 when fullscreen — `PlatformInsets.desktop.kt:28-49`). `MacosAppMenuBar` installs `File -> Close (Cmd+W)` and `Window -> Minimize (Cmd+M)`. `macosTitleBarDoubleClick` reimplements double-click in `y <= 28.dp && x >= 80.dp`, honoring `defaults read -g AppleActionOnDoubleClick` (`minimize`/`none`/default `maximize` via `Frame.MAXIMIZED_BOTH`). |
| **Linux** | Standard native WM titlebar | No custom titlebar. Early GTK init + HiDPI Swing globals. `.desktop` entry sets `StartupWMClass=com-nuvio-app-MainKt` (`scripts/linux/linux-shortcut-definition.sh:8`). |

### 2.4 Fullscreen Semantics (`DesktopAppFullscreen.kt`)

- **Shortcuts:** `F11` (all OS) and `Ctrl+Cmd+F` (without Alt, macOS chord). Registered via global AWT `KeyEventDispatcher`.
- **Windows:** Emulated native borderless fullscreen via `NativePlayerBridge.setWindowBorderlessFullscreen(hwnd, true, screenX*scaleX, screenY*scaleY, screenW*scaleX, screenH*scaleY)`. Tracks `wasMaximized` and restores `Frame.MAXIMIZED_BOTH` or `Frame.NORMAL` on exit.
- **macOS:** `windowState.placement = WindowPlacement.Fullscreen`. Exit delegates asynchronously to `NativePlayerBridge.setMacosWindowFullscreen(viewPtr, false)` (avoids AppKit race setting `Maximized` mid-exit); falls back to Compose `Floating`/prior placement if native call fails.
- **Linux:** Syncs `GraphicsDevice.fullScreenWindow` AND `windowState.placement = WindowPlacement.Fullscreen`.
- **Player auto-restore:** `PlayerDestination.kt:46-59` snapshots fullscreen state on enter and toggles back on exit if changed.

### 2.5 System Tray & App Shutdown

- **Supported only on Windows** (`DesktopHostOs.current == DesktopHostOs.WINDOWS && SystemTray.isSupported()`, `DesktopTraySettings.desktop.kt:19-20`). Store: `nuvio_desktop_tray_settings` (`close_to_tray`, default `false`).
- **Tray icon (`DesktopSystemTrayIcon.kt`):** AWT `TrayIcon` (`tooltip = "Nuvio"`, `isImageAutoSize = true`), popup menu with localized `desktop_tray_open` and `desktop_tray_quit`. Double-click/action opens, un-minimizes, `toFront()`, `requestFocus()`.
- **Image load bug on Gold icon:** `Main.kt:329-330` loads `icons/app-icon-$iconKey-transparent.png`, and if missing **forcibly disables `closeToTray`** (`Main.kt:202-204`). See §5.1 — `app-icon-gold-transparent.png` does not exist!
- **Close vs Quit (`Main.kt:136-153`):** Hides window (`window.isVisible = false`) only if `closeToTrayEnabled && trayController.value?.isInstalled == true`; otherwise runs `P2pStreamingEngine.shutdown()`, `DiscordPresenceManager.shutdown()`, `SentryInitializer.close()`, `exitApplication()`.

### 2.6 Single-Instance Lock

- **Not implemented.** Zero `FileLock`, named pipe, mutex, or IPC listener exists in `desktopMain` or `Main.kt` (the only `ServerSocket` in `desktopMain` is `VlcPlaybackMonitor.kt:27` on ephemeral port `0`). Launching a second instance opens a second window rather than forwarding deep links.

### 2.7 Deep Links & Custom URL Schemes

Sources: [`Main.kt:381-400`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/Main.kt#L381-L400), [`AppUrlBridge.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/deeplink/AppUrlBridge.kt), [`MainAppContent.kt:801-863`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/MainAppContent.kt#L801-L863), [`build.gradle.kts:1562-1575`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/build.gradle.kts#L1562-L1575), [`scripts/linux/linux-shortcut-definition.sh:9,44-80`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/scripts/linux/linux-shortcut-definition.sh#L9).

- **Accepted schemes on desktop:** `nuvio://` and `stremio://` (case-insensitive) via both `Desktop.Action.APP_OPEN_URI` (macOS/supported OS) and CLI `args`.
- **OS registration:**
  - **macOS:** `CFBundleURLTypes` registers `nuvio` and `stremio` (`bundleID = com.nuvio.media.desktop`).
  - **Linux:** `nuvio.desktop` registers `MimeType=x-scheme-handler/nuvio;x-scheme-handler/stremio;` with `Exec=/opt/nuvio/bin/Nuvio %u`.
  - **Windows:** No MSI/NSIS URL-protocol registry configuration exists in `composeApp/build.gradle.kts` (only `upgradeUuid`, `shortcut`, `menu`, `--win-shortcut-prompt`).
- **Dispatch chain (`handleAppUrl`):**
  1. `infusePlaybackCallbacks.handleUrl(url)` (short-circuit if matched)
  2. `ensureTrackingProvidersRegistered()` + `TrackingProviderRegistry.handleAuthCallback(url)` (OAuth callbacks, e.g., Trakt/Simkl/MDBList)
  3. `AppDeepLinkRepository.handleUrl(url)` -> single `MutableStateFlow<AppDeepLink?>` (last write wins before consumption).
- **Parsed routes (`parseAppDeepLink`):**
  - `stremio://<addon-host>/...` -> `AddonInstall(https://...)` (addon host contains `.`, `localhost`, or digit).
  - `https://nuvio.tv/party/<code>` -> `Party(code)` (note: desktop's `isDesktopAppUrl` filters out `https://`, so only `nuvio://party/...` enters on desktop).
  - `nuvio://meta?type=&id=` (aliases: `mediaType`/`media_type`, `imdb`/`imdbId`/`imdb_id`, `tmdb`/`tmdbId`/`tmdb_id` -> `tmdb:<id>`) or `nuvio://meta/<type>/<id>`.
  - `nuvio://{detail,details,open,watch}/<type>/<id>` -> `Meta`.
  - `nuvio://{movie,movies,series,show,shows,tv}/<id>` -> `Meta` (types normalized to `movie`/`series`, strips `imdb:` prefix).
  - `nuvio://{imdb,tmdb}/...` -> `Meta` (prepends `tmdb:` for `tmdb`).
  - `nuvio://downloads` -> `Downloads` (switches to Library, pushes `DownloadsRoute`).
  - `nuvio://party/<code>` or `?code=` -> `Party` (waits for `appGateController.appReady`, pushes `PartyRoute`).
  - `nuvio://auth/...` -> returns `null` (handled earlier by auth callback registry).
  - `nuvio://<addon-host>/...` -> `AddonInstall(https://...)` (switches to Settings, pushes `AddonsSettingsRoute`, calls `AddonRepository.addAddon`).

### 2.8 Desktop Image Pipeline, Formatters & Time

- **Image Loader ([`PlatformImageLoader.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/PlatformImageLoader.desktop.kt)):** `platformProvidesImageLoader = false` (common factory runs). Custom OkHttp client (`maxRequests = 64`, `maxRequestsPerHost = 16`, pool `16 / 5min`, connect/write `10s`, read `15s`) for HTTP/2 multiplexing. `crossfade(false)` on desktop to avoid scroll-frame layer compositing. Memory cache `256 MB`, disk cache `512 MB` in `java.io.tmpdir/coil3_desktop_image_cache`. Custom decoders: `SkiaGifDecoder` (`MAX_FRAME_DIMENSION = 512`), `SvgEmbeddedImageDecoder` (`TARGET_WIDTH = 800f`, `MAX_SCALE = 4f`), `HighQualitySkiaImageDecoder` (trilinear mipmap downscale on `availableProcessors()-2` clamped `2..8`). Card prefetch caps at `640px` `Scale.FIT` `Precision.INEXACT` (`DesktopCardPrefetchOptions.desktop.kt`); hero caps at `2048px` (`AsyncImage.desktop.kt:30`).
- **Date/Time Formatters:** All use `java.time` + `ZoneId.systemDefault()` + `Locale.forLanguageTag(localeTag)`:
  - `DateSkeletonDisplay.desktop.kt`: template order `"yMEd"`, `DateTimeFormatterBuilder.getLocalizedDateTimePattern`, `firstDayOfWeek()` via `WeekFields.of(Locale.getDefault())`.
  - `LocalDateTimeDisplay.desktop.kt`: `FormatStyle.SHORT`.
  - `ReleaseDateDisplay.desktop.kt`: `"d MMM yyyy"` / `"d MMMM yyyy"` (or without year).
  - `EpisodeReleaseDatePlatform.desktop.kt`: `System.currentTimeMillis()` + `LocalDateTime.parse(...)` in system timezone.

---

## 3. Navigation Architecture

Sources: [`App.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/App.kt), [`AppGate.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/AppGate.kt), [`MainAppContent.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/MainAppContent.kt), [`MainTabsDestination.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/MainTabsDestination.kt), [`RootTabHost.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/RootTabHost.kt), [`AppShellComponents.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/AppShellComponents.kt), [`AppScreenTab.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/AppScreenTab.kt), [`navigation/Routes.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/navigation/Routes.kt), [`navigation/NuvioNavigator.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/navigation/NuvioNavigator.kt), [`navigation/RouteDisposalNavEntryDecorator.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/navigation/RouteDisposalNavEntryDecorator.kt), [`AppNavigationSupport.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/AppNavigationSupport.kt).

### 3.1 Top-Level Composition & Gate State Machine

`SwingWindow` -> `ClickableHandCursor` -> `platformTouchScroll` -> `macosTitleBarDoubleClick` -> `ProvideDesktopWindowInsets` -> `CompositionLocalProvider(LocalLaunchIcon, LocalAppIconPreview)` -> `MiddleClickAutoscroll` -> `App()` -> `AppEnvironment` (Coil loader, theme/poster/card-depth/controller locals, `NuvioTheme`, `LocalBringIntoViewSpec`, `PlatformKeyboardNavigationHost`) -> `AppGate`.

`AppGateScreen` states: `Loading`, `Auth`, `ProfileSelection`, `ProfileEdit`, `Main`.
- Cached profiles bypass server blocking on startup (`enterWithCachedProfiles`, `AppGate.kt:402-407`).
- `LaunchScreen` sits above `AnimatedContent` at `zIndex = 10f` while intro plays, loading, profile selecting, or `mainContentReady == false`. Entering `Main` uses `EnterTransition.None` (underlying screen crossfades via LaunchScreen's `fadeOut(400ms)` — `150ms` if showing Auth).
- `MainAppContent` waits at most `5_000ms` before forcing `initialHomeReady = true` (`MainAppContent.kt:611`).
- Offline launch with playable local download automatically switches to `Library` tab and navigates to `DownloadsRoute` (`MainAppContent.kt:692-719`).

### 3.2 Complete Route Inventory (All 26 `AppRoute` Types)

All `@Serializable` sealed subtypes registered in `navigationSavedStateConfiguration` (`AppNavigationSupport.kt:27-57`):

| Route | Parameters | `preferredTabName` | Special Chrome / Cleanup |
| :--- | :--- | :--- | :--- |
| `TabsRoute` | *(object)* | — | Root 4-tab host (`Home`, `Search`, `Library`, `Settings`). Draws under vertical bar on `Home` & `Library`. |
| `DetailRoute` | `type`, `id`, `title?`, `episodeFocus?` (`videoId`, `seasonNumber?`, `episodeNumber?`) | — | Draws under vertical bar. Duplicate-guard via `isShowingDetailFor`. |
| `PersonDetailRoute` | `personId: Int`, `personName`, `personPhoto?`, `castAvatarTransitionKey?`, `preferCrew` | — | Shared-transition scope passed. |
| `EntityBrowseRoute` | `entityKind`, `entityId: Int`, `entityName`, `sourceType = "tv"` | — | TMDB company/network browse. |
| `CatalogRoute` | `launchId: Long`, `title`, `subtitle?` | — | Backing state in `CatalogLaunchStore`. Cleared on dispose. |
| `FolderDetailRoute` | `collectionId`, `folderId`, `title` | — | `FolderDetailRepository.clear()` on dispose. |
| `StreamRoute` | `launchId: Long`, `title` | — | Draws under vertical bar. **Desktop 160ms fade in/out.** Backing state in `StreamLaunchStore` + `StreamsRepository.clear()`. |
| `PlayerRoute` | `launchId: Long`, `title` | — | `hidesNavigationBar = true`. Draws under vertical bar. Exits fullscreen if entered inside player. `PlayerLaunchStore.remove` + `markPlayerExitedNormally()`. |
| `DownloadsRoute` | `title` | `"Library"` | Offline downloads list. |
| `DownloadShowRoute` | `showId`, `title` | — | Series-scoped downloads (used when `useNativeNavigation`). |
| `CalendarRoute` | `title` | `"Library"` | Release calendar. |
| `SettingsPageRoute` | `pageName`, `title` | `"Settings"` | Settings leaf (mobile/native nav fallback). |
| `HomescreenSettingsRoute` | `title` | `"Settings"` | |
| `CatalogsSettingsRoute` | `title` | `"Settings"` | |
| `MetaScreenSettingsRoute` | `title` | `"Settings"` | |
| `ContinueWatchingSettingsRoute` | `title` | `"Settings"` | |
| `AddonsSettingsRoute` | `title` | `"Settings"` | |
| `PluginsSettingsRoute` | `title` | `"Settings"` | Registered only if `AppFeaturePolicy.pluginsEnabled`. |
| `AccountSettingsRoute` | `title` | `"Settings"` | |
| `PartyRoute` | `code`, `title` | `"Settings"` | Watch Party screen. |
| `CollectionsRoute` | `title` | `"Settings"` | |
| `CollectionEditorRoute` | `collectionId?`, `title` | — | `CollectionEditorRepository.clear()` on dispose. |
| `CollectionEditorPageRoute` | `collectionId?`, `pageName`, `title` | — | Disposes page via `disposeCollectionEditorPage`. |
| `SupportersContributorsSettingsRoute` | `title` | `"Settings"` | Guarded by `AppFeaturePolicy.supportersContributorsPageEnabled`. |
| `LicensesAttributionsSettingsRoute` | `title` | `"Settings"` | |

*(Note: `SettingsDestinationRoute` is the sealed sub-interface adding `preferredTabName = "Settings"`.)*

### 3.3 Desktop Navigation Shell & Layout Modes

- **Root tabs (`AppScreenTab`):** `Home`, `Search`, `Library`, `Settings` (in exact order). Re-clicking the active tab emits scroll-to-top (`Home`, `Library`, `Search` + increments `searchFocusRequestCount`) or `settingsRootActionRequests` (`Settings`) (`MainAppContent.kt:492-507`).
- **Desktop navigation setting (`DesktopNavigationLayout`, default `Sidebar`):**
  1. **`Sidebar` (`useDesktopSidebar = isDesktop && maxWidth >= 768.dp && layout == Sidebar`):**
     - `DesktopHoverSidebar`: collapsed **`68.dp`**, expanded **`192.dp`** (content width `156.dp`, `200ms FastOutSlowInEasing`), item height `56.dp`, icon slot `38.dp` (`14.dp` radius filled with `accent` when selected), icon `24.dp`.
     - Profile trigger pinned top (`statusBars + 18.dp`, `32dp` avatar), toggles inline `SidebarProfileSwitcherStack` (`44.dp` rows, `4.dp` gap, `6.dp` below trigger, `12.dp` push offset on centered nav column).
     - `NavBarStyle.EXPANDED` pins sidebar open (reserves `192.dp` start padding; background alpha `0f` on Home); `COMPACT` keeps collapsed unless profile stack open; `ADAPTIVE` expands on hover or profile stack (background alpha interpolates `0 -> 1` on Home, always `1f` elsewhere).
  2. **`TopBar` (`useDesktopTopBar = isDesktop && !useDesktopSidebar`, including narrow desktop `< 768.dp`):**
     - Floating centered `DesktopNavigationBar` wrapping `JellyNavigationBar`, `topChromePadding = statusBars + 48.dp + 64.dp` (`112.dp`).
     - Item icon size: `26.dp` (`< 800.dp`), `28.dp` (`800..1600.dp`), `30.dp` (`> 1600.dp`); pill height `iconSize + 20.dp`; label expansion `64.dp` per item (`DesktopNavLabelExpansion`).
     - Scroll frost threshold: `35f` px (Home) / `70f` px (Settings); also frosted on hover or open profile popup.
     - Adaptive label rule (`desktopNavigationLabelFraction`): `EXPANDED -> 1f`, `COMPACT -> 0f`, `ADAPTIVE -> 1f` when hovered/profile-open/non-Home; `0f` on Home when hero enabled or scrolled past threshold.
- **Tab retention (`RootTabHost.kt`):** Only visited tabs are composed; non-selected tabs stay composed at `Lifecycle.State.CREATED` (`LocalScreenActive = false`), unplaced via custom `Layout`, with `focusProperties { canFocus = false }`, pointer-consuming `Initial` pass, and `clearAndSetSemantics {}`. Switching `profileId` resets the entire `key(profileId)` subtree and `SaveableStateHolder`.
- **Vertical bar inset (`drawsUnderVerticalBar`):** Full-bleed routes (`DetailRoute`, `StreamRoute`, `PlayerRoute`, and `TabsRoute` on `Home`/`Library`) draw underneath `LocalVerticalBarPadding`.

### 3.4 Responsive Breakpoints

| Width / Ratio | Effect | Source |
| :--- | :--- | :--- |
| `0 / 420 / 600 / 840 / 1024 / 1280 dp` | `NuvioTokens.Breakpoint.{phone,largePhone,tablet,largeTablet,desktop,playerWide}` | `Tokens.kt:162-169` |
| `>= 768.dp` | Tablet/desktop layout; enables `DesktopHoverSidebar` (below `768.dp` falls back to `TopBar`) | `MainTabsDestination.kt:94,101` |
| `< 800.dp` / `> 1600.dp` | Nav bar icon/pill sizing tiers (`26/28/30.dp`) | `DesktopNavigationBar.kt:98-102` |
| `>= 960.dp` | Settings split-pane drawer threshold | `AppShellComponents.kt:355` |
| `768 / 1024 / 1440 dp` | Desktop page horizontal padding: `16 / 24 / 28 / 32 dp` | `PageLayout.kt:12-18` |
| `840 / 1000 / 1200 / 1400 dp` | Poster grid columns: `3 / 4 / 5 / 6 / 7` (expanded dynamically on ultrawide) | `PosterGridSizing.kt:13-77` |
| `16:9 / 24:9 / 26:9 / 32:9` | Standard / Wide hero / Stream wide artwork / Ultrawide aspect breakpoints | `ResponsiveLayout.kt:3-7` |

### 3.5 Back-Stack & Modal Dismissal Semantics

- **Navigator (`NuvioNavigator.kt`):** Wraps Compose Navigation 3 `NavBackStack<NavKey>`. Supports `launchSingleTop` (equality check) and `popUpTo<T> { inclusive }`.
- **Entry disposal (`RouteDisposalNavEntryDecorator.kt`):** Maps `contentKey -> route`, invokes `disposeRoute(route)` strictly on pop (fails fast if duplicate key maps to different route).
- **Double-pop guards:** `rememberGuardedPopBackStack` tracks `popHandled` per route and verifies `currentRoute == route`. `rememberGuardedPlayerPopBackStack` uses `PlayerBackReleaseGuard` to release native player asynchronously before popping.
- **Unified back dispatch (`PlatformBackHandler.desktop.kt`, `DesktopEscapeShortcut.kt`, `MainAppContent.kt:1502-1522`):**
  - Every enabled `PlatformBackHandler` registers simultaneously with: (1) `RegisterControllerHandler(onBack)`, (2) Compose `NavigationBackHandler`, and (3) `DesktopEscapeShortcut` modal LIFO stack.
  - Order: Player custom back handler (if on `PlayerRoute`) -> modal sheets/dialogs/overlays -> back stack pop -> if at root tab `!= Home`, switch to `Home` (desktop never shows exit confirmation dialog on `Home` back; `MainTabsDestination.kt:89` disables `PlatformBackHandler` on desktop root).
- **Mouse Back button (`MainAppContent.kt:1464-1491`):** Desktop feeds unconsumed `PointerButton.Back` presses into `DirectNavigationEventInput.backCompleted()` so dialogs/sheets intercept before screen pop.
- **Poster shared-element motion:** `supportsPosterNavigationMotion = false` on desktop (`Platform.desktop.kt:12`). Only `StreamRoute` has an explicit desktop NavDisplay transition (`fadeIn/fadeOut(160ms)`).

---

## 4. Input, Focus & Ergonomics

Sources: [`ClickableHandCursor.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/ClickableHandCursor.kt), [`LinuxExtendedMouseButtons.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/LinuxExtendedMouseButtons.kt), [`MiddleClickAutoscroll.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/MiddleClickAutoscroll.kt), [`PreciseWheel.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/PreciseWheel.kt), [`WindowsTouchScroll.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/WindowsTouchScroll.kt), [`SecondaryClick.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/SecondaryClick.desktop.kt), [`DesktopScrollbar.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/DesktopScrollbar.desktop.kt), [`MeasuredLazyListScrollbarAdapter.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/MeasuredLazyListScrollbarAdapter.kt), [`DesktopKeyboardShortcutHost.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/DesktopKeyboardShortcutHost.kt), [`PlatformKeyboardNavigation.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/ui/PlatformKeyboardNavigation.desktop.kt), [`NuvioFocusable.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/ui/NuvioFocusable.kt), [`DesktopControllerInput.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/controller/DesktopControllerInput.kt), [`ControllerModels.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/controller/ControllerModels.kt), [`ControllerFocusEngine.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/controller/ControllerFocusEngine.kt), [`ControllerNavigationHost.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/controller/ControllerNavigationHost.kt), [`ControllerHintToolbar.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/controller/ControllerHintToolbar.kt), [`DesktopControllerSound.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/controller/audio/DesktopControllerSound.kt).

### 4.1 Global Keyboard Shortcuts

| Shortcut | Context | Mapped Action |
| :--- | :--- | :--- |
| `Escape` | Global (`AWT KeyEventDispatcher`) | Topmost `DesktopEscapeShortcut` handler; **`300ms` debounce**; dispatched via `SwingUtilities.invokeLater` to avoid popup disposal crash. |
| `F11` | Global | Toggle app fullscreen. |
| `Ctrl+Cmd+F` (no Alt) | macOS global | Toggle app fullscreen. |
| `Cmd+W` / `Cmd+M` | macOS `MenuBar` | Close (or hide to tray) / Minimize. |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Non-player | Mapped to `XboxButton.RB` / `LB` (cycle tabs). |
| `Ctrl+K` (or `Cmd+K` macOS) | Non-player | Mapped to `XboxButton.Y` (jump to Search & focus). |
| `Ctrl+B` (or `Cmd+B` macOS) | Non-player | Mapped to `XboxButton.Menu` (expand/focus nav rail/top bar). |
| `ContextMenu` / `Shift+F10` | Non-player, non-text-input | Mapped to `XboxButton.X` (secondary context action). |
| `Arrow Keys` | Non-player | Spatial engine first; fallback to Compose `moveFocus` (inside `ComposePopupFocus.active` if popup open); if still unmoved on Up/Down, `scrollActivePage`. Skips horizontal/modified arrows inside text inputs (`inputMethodRequests != null`). |
| `Enter` | Non-player, non-text-input | Spatial engine `A` action (only if `isNavigationActive && !deferNavigationToCompose && focusedNodeId != null`), else Compose native `Enter`. |
| `Tab` | Non-player | Clears spatial ring, activates navigation mode, falls through to Compose Tab traversal. |
| `Space` / `Enter` | Player | `PlayerCommand.TogglePlayback`. |
| `Left` / `Right` / `Up` / `Down` | Player | `SeekBack` / `SeekForward` / `VolumeUp` / `VolumeDown` + `playNavigate()`. |

*(Keyboard shortcuts dispatched via `dispatchKeyboardShortcut` set `isNavigationActive = true` **without** setting `isControllerActive = true`, so Xbox button hint badges stay hidden for keyboard-only users.)*

### 4.2 Desktop Mouse, Scroll & Touch Ergonomics

- **`ClickableHandCursor`:** Global `AWTEventListener` inspects topmost `window.semanticsOwners` under scaled pointer; shows `HAND_CURSOR` iff deepest `SemanticsActions.OnClick` node is not `Disabled`, `EditableText`, or `SetText`. Never walks tree during wheel scrolling (`120ms` quiet/idle refresh), throttles motion to `32ms` and skips moves `< 2px`, leaves non-default intentional cursors (caret, resize, autoscroll) intact.
- **`LinuxExtendedMouseButtons`:** Pushes custom `EventQueue` **only on Linux, after peer creation** (prevents X11/GTK init deadlock):
  - X11 thumb back (AWT button `6`) -> remapped to AWT button `4` (`PointerButton.Back`).
  - X11 horizontal wheel left/right (AWT buttons `4`/`5`, which Compose otherwise misreads as Back/Forward!) -> `MOUSE_PRESSED` converted to `MouseWheelEvent` with `SHIFT_DOWN_MASK`, `WHEEL_UNIT_SCROLL`, `scrollAmount = 3`, `rotation = -1 / +1`; matching `RELEASED`/`CLICKED` dropped.
- **`MiddleClickAutoscroll` (Windows & Linux only):** Chromium Blink algorithm: `DEAD_ZONE = 15.0`, velocity `sign * 0.04 * |d|^2.2` DIP/s (divided by `displayScale` like Blink), 9 directional resize/move cursors. Hold-drag stops on release; plain middle-click toggles sticky mode until any click or key press (all keys swallowed while active).
- **`postPreciseWheel`:** Feeds synthetic sub-notch `MouseWheelEvent` (`wheelRotation = 0`, `preciseWheelRotation = pixels / pixelsPerRotation`). Scale: `extent / 20` on Windows, `sqrt(extent)` on Linux/macOS (reads `sun.java2d.uiScale` for Linux fractional scaling). Accumulates residuals `< 1px`.
- **`WindowsTouchScroll`:** Reads private JDK field `MouseEvent.causedByTouchEvent` via reflection (falls back gracefully if unavailable). Translates single-finger unhandled drags past `touchSlop` into precise wheel events dispatched via `WindowsTouchEventQueue.afterCurrentEvent()` (avoids reentrant Compose input and stale release synthesis). `PlatformTouchScrollState.isDragging` suppresses synthetic downs emitted when dismissing popups mid-drag.
- **`SecondaryClick.desktop.kt`:** Right-click modifier (`PointerButton.Secondary`) consuming press event and updating callback in-place via `ModifierNodeElement` without restarting pointer coroutine.
- **`DesktopScrollbar.desktop.kt`:** `6.dp` pill (`RoundedCornerShape(100)`), `minimalHeight = 48.dp`, `hoverDurationMillis = 180`. Default colors `onSurfaceVariant@0.34` / `primary@0.78`; when `backgroundColor` supplied, chooses Black (`lum > 0.179f`) or White at `0.72` / `0.94` alpha. Vertical `LazyListState` uses `MeasuredLazyListScrollbarAdapter` (memoizes actual laid-out item heights and skips pinned sticky headers to prevent thumb jumping).

### 4.3 Gamepad / Controller Architecture

- **Polling (`DesktopControllerInput.kt`, daemon thread `"NuvioControllerInput"`, priority `NORM_PRIORITY - 1`):**
  - **Windows:** JNA XInput (`xinput1_4` -> `xinput1_3` -> `xinput9_1_0`), single slot scan (`0..3`). Foreground gate uses Win32 `GetForegroundWindow` + `GetWindowThreadProcessId` + `!IsIconic`.
  - **Linux & macOS:** JNA SDL2 (`SDL2`, `SDL2-2.0.so.0`, `libSDL2-2.0.so.0`, `libSDL2.so`, `SDL2.dll`, `libSDL2.dylib`). Multi-pad hotplug keyed by `SDL_JoystickGetDeviceInstanceID` (DualSense + Xbox simultaneously without masking). Linux foreground gate opens dedicated X11 display checking both `XGetInputFocus` and `_NET_ACTIVE_WINDOW` (handles XWayland `None`, gamescope `PointerRoot`, and reparented WebKitGTK player overlay holding focus).
  - **Timing & thresholds:** Active poll `8ms`, idle SDL sleep `250ms`, rescan `1000ms`, foreground/disabled check `100ms`. Repeat: initial delay `320ms`, interval `105ms`. Left-stick hysteresis: enter `0.50f`, exit `0.32f`. Right-stick analog scroll deadzone `0.28f` (suppresses until re-centered on foreground return). Analog triggers (`LT`/`RT`) threshold `0.55f`.
  - **Foreground safety:** `ForegroundGate` releases all held buttons and stops analog scroll when app loses focus; held inputs present on return are suppressed until physically released.
  - **Settings persistence:** `nuvio_controller_input` (`enabled`, default `true`).
- **Dual Activity Mode & Cursor Hiding (`ControllerManager`, `PlatformKeyboardNavigation.desktop.kt:211-233`):**
  - `isNavigationActive` = gamepad OR keyboard arrows/shortcuts (shows focus ring + sibling dimming, hides mouse cursor with `1×1` transparent cursor, posts synthetic `MOUSE_EXITED` to clear hover).
  - `isControllerActive` = gamepad only (additionally shows `ControllerHintToolbar`).
  - Any genuine pointer move (away from initial pos), drag, press, or wheel restores cursor and calls `forceDeactivateController()`.
- **Spatial Focus Engine (`ControllerFocusEngine.kt`):**
  - Zones: `Navigation`, `Content`, `Overlay`. Route focus memory restored with `40ms` polling up to `1500ms`.
  - `deferNavigationToCompose` routing (`ControllerNavigationHost.kt:55-61`):
    - **Spatial engine (`false`):** `TabsRoute`, `CatalogRoute`, `FolderDetailRoute`, `EntityBrowseRoute` (plus modal overlays that temporarily override to `false`).
    - **Compose focus bridge (`true`):** `DetailRoute`, `StreamRoute`, `PlayerRoute`, `Settings*`, `ProfileSelection`, etc. Seeded `180ms` after route change via `ContentEntry.request() ?: moveFocus(Next)`. Gamepad `A` replays synthetic `KeyEvent.VK_ENTER` to deepest Skia input component; `B` invokes `DesktopEscapeShortcut.onBack`.
  - **Visual focus ring (`ControllerFocusEngine.kt:2695-2898`):**
    - Scale on focus `150ms` (`1.03f` on sidebar items); sibling dimming in same `groupKey` to `0.82f` alpha (`150ms`); diagonal white specular sheen (`0.065` base + `0.20 -> 0.08 -> 0 -> 0.04`, `180ms`).
    - Standard ring: `5.dp` `Black@0.50` shadow + `3.5.dp` `focusRingBrush@0.45` glow + `1.6.dp` `focusRingBrush`.
    - Halo ring (`useHaloFocusRing`): `1.5.dp` `#090A10` separator + `1.5.dp` `#FFFFFF` offset `1.5.dp` + `3.5.dp` `White@0.55` offset `3.dp` + `5.dp` `Black@0.50` offset `5.5.dp`.
  - **Compose-driven focus helpers (`NuvioFocusable.kt`):** `nuvioFocusBorder` (`3.dp` `focusRingBrush` only when `focused && navigating`), `EdgeMarginBringIntoViewSpec` (`48.dp` scroll edge margin), `FocusPresence`, `NavRailFocus`, `TopBarFocus`, `ContentEntry`, `FirstPosterEntry`, `RailEntry`.
- **Hint Toolbar (`ControllerHintToolbar.kt`):** Bottom-right (`end = 24.dp, bottom = 20.dp, zIndex = 100f`), hidden on `PlayerRoute`. Surface: `8.dp` radius, `rgba(16,16,18,0.68)`, `14×9.dp` padding, `14.dp` gap with `1×14.dp` `White@0.12` dividers. Xbox badge colors: `A=#38D430`, `B=#FF3B30`, `X=#2899FF`, `Y=#FFC800`, bumpers/triggers/sticks/view/menu white (`1.65–1.75.dp` outline). Note: `A`, `DPad`, and `LS` are filtered out of display.
  - Default hints by screen: `Home` (`[X]`, `Y Search`, `LB/RB Tabs`, `Menu Navigation`), `Search` (`[X]`, `Y Focus Search`, `LB/RB Tabs`, `Menu Navigation`, `B Back`), `Library` (`[X]`, `Y Search`, `LB/RB Tabs`, `Menu Navigation`), `Settings` (`[X]`, `LB/RB Tabs`, `Menu Navigation`, `B Back/Menu`), `Catalog` (`[X]`, `[LB/RB]`, `Menu Navigation`, `B Back`), `Details` (`[X]`, `[Y]`, `[LB/RB]`, `B Back`), `Streams` (`X Options`, `Y Reload`, `[LB/RB Addon Filter]`, `B Back`), `Overlay`/`Modal` (`[X]`, `B Close`, PIN adds `X Delete` / `B Cancel`).

### 4.4 Audio Feedback (`DesktopControllerSound.kt`)

- Settings store: `nuvio_controller_sound` (`enabled`, default `true`).
- Playback: single-threaded IO dispatcher, `javax.sound.sampled.Clip`, gain attenuated to **`-15.0 dB`**, navigate debounce **`60ms`**.
- Bundled WAV assets (`composeApp/src/desktopMain/resources/controller/audio/`), all **1-channel (mono), 44,100 Hz, 16-bit PCM**:
  - `navigate.wav`: `2,866 B`, `32 ms`
  - `select.wav`: `7,982 B`, `90 ms`
  - `back.wav`: `7,100 B`, `80 ms`
- Built-in PCM fallback synthesizers (16-bit 44.1 kHz mono) if WAVs fail to load:
  - Navigate (`32ms`): `sin(2π*1800t)*exp(-t/0.005)*0.12 + sin(2π*130t)*exp(-t/0.012)*0.14`
  - Select (`90ms`): chirp `440Hz -> 960Hz` (first `50ms`) + 1.5× fifth harmonic, env `min(1, t/0.006)*exp(-t/0.035)`
  - Back (`80ms`): chirp `580Hz -> 290Hz` (first `60ms`), env `min(1, t/0.005)*exp(-t/0.028)`

---

## 5. Dynamic App Icon Colorways & Localization

### 5.1 App Icon Colorways & Platform Update Pipeline

Sources: [`AppIconOption.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppIconOption.kt), [`AppIconResources.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppIconResources.kt), [`AppIconRepository.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppIconRepository.kt), [`AppIconPlatform.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/AppIconPlatform.desktop.kt), [`WindowIcons.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/WindowIcons.kt), [`WindowsAppShortcutIconUpdater.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/WindowsAppShortcutIconUpdater.kt), [`MacAppIconUpdater.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/MacAppIconUpdater.kt), [`AppIconPicker.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppIconPicker.kt).

| Option (`AppIconOption`) | `key` | `platformName` | Entitlement | `composeResources` (PNG + transparent PNG + wordmark PNG + Lottie JSON) | `desktopMain/resources/icons/` `.icns` | `.ico` | `.png` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `ORIGINAL` | `original` | `null` | Free | Yes (`splash.json`) | `46,163 B` | `87,581 B` | `46,147 B` |
| `GOLD` | `gold` | `AppIconGold` | `GOLD_THEME` | Yes (`splash_gold.json`) | **MISSING** | `79,488 B` | **MISSING** |
| `ARCTIC_BLUE` | `arctic_blue` | `AppIconArcticBlue` | Free | Yes (`splash_arctic_blue.json`) | `40,018 B` | `72,023 B` | `40,002 B` |
| `EMERALD` | `emerald` | `AppIconEmerald` | Free | Yes (`splash_emerald.json`) | `39,618 B` | `71,106 B` | `39,602 B` |
| `ROSE_GOLD` | `rose_gold` | `AppIconRoseGold` | Free | Yes (`splash_rose_gold.json`) | `42,567 B` | `76,452 B` | `42,551 B` |
| `COPPER` | `copper` | `AppIconCopper` | Free | Yes (`splash_copper.json`) | `40,003 B` | `68,047 B` | `39,987 B` |
| `GRAPHITE` | `graphite` | `AppIconGraphite` | Free | Yes (`splash_graphite.json`) | `27,340 B` | `48,529 B` | `27,324 B` |

Packaging defaults (`desktopMain/resources/icons/`): `nuvio-app-icon-transparent.icns` (`456,341 B`, macOS bundle), `nuvio-app-icon-transparent.png` (`46,147 B`, Linux DEB/RPM/AppImage), `app-icon-original-transparent.ico` (`87,581 B`, Windows MSI).

- **Asymmetry with `AppTheme`:** `COPPER` icon has no matching `AppTheme`; `AppTheme.JADE` maps its wordmark to `AppIconOption.EMERALD.wordmarkResource` (`AppIconResources.kt:55-61`).
- **Entitlement revert:** Losing `GOLD_THEME` waits for app background event (since `requiresCloseConfirmation = true` on desktop) and reverts to `ORIGINAL` (`AppIconRepository.kt:71-80`).
- **Picker UI:** Dialog (3-column grid, `78.dp` thumbs, `18.dp` radius) on tablet/desktop, bottom sheet (2-column) on phone; shows confirmation modal before applying and restarting.
- **Per-OS activation (`nuvio_app_icon` store, keys `selected_icon` / `selected_icon_key`):**
  - **Windows:** Extracts `.ico` to `%LOCALAPPDATA%\Nuvio\icons\app-icon-<key>-transparent.ico`, updates `Nuvio.lnk` shortcuts (Desktop, Programs, Start Menu folder, TaskBar pinned; uses elevated PowerShell `-Verb RunAs` for `CommonDesktopDirectory`/`CommonPrograms`), sleeps `900ms`, relaunches `Nuvio.exe`, calls `exitProcess(0)`. Also runs `replaceLegacyIcon()` on startup to migrate legacy PNG-wrapped-with-22-byte-ICO-header files.
  - **macOS:** Overwrites `<App>.app/Contents/Resources/nuvio-app-icon.icns`, sleeps `900ms`, runs `open <App>.app`, calls `exitProcess(0)`. *(Silently no-ops for `GOLD` because `.icns` is missing.)*
  - **Linux:** Persists key only (no `.desktop` icon update or restart).

### 5.2 Localization (`AppLanguage`, `composeResources/values*`)

Sources: [`AppLanguage.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppLanguage.kt), [`ThemeSettingsStorage.desktop.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/ThemeSettingsStorage.desktop.kt), [`LocalizedUiText.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/i18n/LocalizedUiText.kt), [`MediaStatusLabel.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/i18n/MediaStatusLabel.kt), [`AppearanceSettingsPage.kt`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppearanceSettingsPage.kt).

**32 `AppLanguage` entries** (`DEVICE` + 31 explicit locales) backed by **33 `values*` directories** (base `values/` + 32 translated dirs, including legacy Android aliases `values-iw` for `values-he` and `values-in` for `values-id`):

Base `values/` contains **10 XML files** (`3,478` `<string>` entries, `10` `<plurals>`, `0` arrays):
`strings.xml` (2,732 str / 9 plurals), `strings_usenet.xml` (417 / 1), `strings_servers.xml` (115), `strings_party.xml` (84), `strings_mdblist.xml` (54), `autosync_toast_strings.xml` (29), `audio_sync_strings.xml` (20), `strings_ratings.xml` (16), `autosync_strings.xml` (10), `strings_pip.xml` (1).

| Directory | `AppLanguage` Code | Files | `<string>` | `<plurals>` | RTL | Notes |
| :--- | :--- | ---: | ---: | ---: | :---: | :--- |
| `values` | `en` (base/fallback) | 10 | 3,478 | 10 | No | Canonical English base |
| `values-ar` | `ar` | 7 | 2,705 | 4 | **Yes** | |
| `values-b+zh+Hant` | `zh-Hant` | 10 | 3,299 | 10 | No | Traditional Chinese |
| `values-bg` | `bg` | 7 | 2,638 | 3 | No | |
| `values-bn` | `bn` | 7 | 2,716 | 4 | No | |
| `values-cs` | `cs` | 2 | 2,259 | 3 | No | |
| `values-de` | `de` | 2 | 1,273 | 2 | No | Partial (~37%) |
| `values-el` | `el` | 10 | 3,358 | 10 | No | |
| `values-es` | `es` | 7 | 2,748 | 4 | No | |
| `values-fr` | `fr` | 10 | 3,382 | 10 | No | |
| `values-he` | `he` | 8 | 2,898 | 6 | **Yes** | Canonical Hebrew |
| `values-hr` | `hr` | 7 | 2,636 | 4 | No | |
| `values-hu` | `hu` | 10 | 3,377 | 10 | No | |
| `values-id` | `id` | 2 | 1,496 | 2 | No | Partial (~43%) |
| `values-in` | *(alias of `id`)* | 2 | 1,496 | 2 | No | Legacy Java/Android alias |
| `values-it` | `it` | 10 | 3,381 | 10 | No | |
| `values-iw` | *(alias of `he`)* | 8 | 2,818 | 6 | **Yes** | Legacy alias (80 fewer strings than `values-he`) |
| `values-ja` | `ja` | 2 | 2,508 | 4 | No | |
| `values-nb` | `nb` | 2 | 2,310 | 3 | No | |
| `values-nl` | `nl` | 8 | 2,733 | 4 | No | |
| `values-pl` | `pl` | 9 | 2,855 | 7 | No | |
| `values-pt` | `pt` | 8 | 2,773 | 4 | No | Portugal |
| `values-pt-rBR` | `pt-BR` | 10 | 3,377 | 10 | No | Brazil |
| `values-ro` | `ro` | 2 | 2,033 | 3 | No | |
| `values-ru` | `ru` | 10 | 3,407 | 10 | No | |
| `values-sk` | `sk` | 8 | 2,841 | 4 | No | |
| `values-sl` | `sl` | 10 | 3,374 | 10 | No | |
| `values-ta` | `ta` | 32 | 2,702 | 4 | No | Split into `strings_main_001..026.xml` + 6 |
| `values-tr` | `tr` | 10 | 3,420 | 10 | No | |
| `values-uk` | `uk` | 2 | 2,523 | 4 | No | |
| `values-ur` | `ur` | 3 | 2,401 | 3 | **Yes** | |
| `values-vi` | `vi` | 10 | 3,355 | 10 | No | |
| `values-zh` | `zh` | 7 | 2,693 | 4 | No | Simplified Chinese |

- **Non-composable lookup caveat:** `LocalizedUiText.kt:203-207` calls `runBlocking { getString(...) }` with English fallbacks for non-UI callers (`localizedMediaTypeLabel`, `localizedSeasonEpisodeCode`, `localizedMonthName`, `localizedByteUnit`, etc.).
- **Desktop application:** `ThemeSettingsStorage.desktop.kt:87-89` only calls `Locale.setDefault(resolveDesktopAppLocale(languageCode, deviceLocale))` — it does not force recomposition of already-rendered strings or override `LocalLayoutDirection`.

### 5.3 RTL Support & Parity Gaps

- `AppLanguage.isRightToLeft()` (`AppLanguage.kt:77-80`) flags `ar`, `he`, and `ur` (resolving `DEVICE` via `DeviceLanguagePreferences.preferredLanguageCodes().firstOrNull()`).
- Component-level RTL mirroring exists in `JellyNavigationBar`, `JellyTabs`, `Slider` (flips gradient brush `scaleX = -1f`), `ShelfRow` (`reverseDirection`), `ShelfComponents`, `VerticalBarPadding`, `RatingStars`, `TabletDetailHero`, `PlayerSidePanel` (slide direction), `PlayerLayout`, `StreamsTabletLayout`, `BackdropFocus`.
- Player chrome intentionally **forces `LayoutDirection.Ltr`** in `PlayerTimeline`, `PlayerGestureOverlay`, `PlayerControlActions`, `TrailerPlayerControls`, and modern `PlayerControls` (`useLegacyLayout == false`).
- **Desktop gap:** Neither `App.kt` nor `NuvioTheme` explicitly provides `LocalLayoutDirection` from `AppLanguage.isRightToLeft()`, and `AppearanceSettingsPage.kt:129` only shows the RTL restart prompt when `isIos == true`. Switching to `ar`/`he`/`ur` on desktop updates `Locale.setDefault(...)` only — live layout direction does not flip inside the running window.

---

## 6. Critical Parity & Architecture Constraints Summary

1. **Dark-only + Desktop Density Scaling:** No light mode exists. On desktop, `NuvioTheme` applies `fontScale = 1.08f` and scales density by `min(w/1280, h/820).coerceIn(1.0, 1.18)` — skipping this breaks every dimension/type proportion.
2. **Missing Gold Desktop Icon Assets (`Bug in Ref`):** `desktopMain/resources/icons/` omits `app-icon-gold-transparent.png` and `.icns` (only `.ico` exists). Selecting Gold silently skips macOS `.icns` swap and forcibly disables Windows `closeToTray` in `Main.kt:202-204`. Rebuild should ship all 3 formats for all 7 colorways.
3. **No Main Window `minimumSize` & No Single-Instance Lock:** Ref desktop app sets no main-window minimum size (only `MinUsableSize = 200f` persistence guard and `320×180` PiP minimum) and has zero single-instance lock/IPC. Windows also lacks MSI/NSIS `nuvio://`/`stremio://` protocol registration.
4. **Load-Bearing Startup Ordering:** Linux requires GTK init before AWT and `configureSwingGlobalsForCompose` before `Desktop.getDesktop()`; macOS requires `fullWindowContent`/`transparentTitleBar`/`windowTitleVisible=false` before native peer creation and `useScreenMenuBar=true` before AWT; `LinuxExtendedMouseButtons` and `WindowsTouchScroll` must push their `EventQueue`s **after** window peer creation.
5. **Input Dual-Mode Split & Linux Wheel Bug Fix:** Keep `isNavigationActive` (focus rings, sibling dimming `0.82f`, blank cursor) separate from `isControllerActive` (Xbox hint toolbar). On Linux X11, horizontal wheel arrives as AWT buttons 4/5 (Compose Back/Forward) and thumb Back arrives as button 6 — translating them in a pushed `EventQueue` is mandatory.
6. **Hybrid Focus Architecture:** Only `TabsRoute`, `CatalogRoute`, `FolderDetailRoute`, `EntityBrowseRoute` (and action overlays) use the custom spatial engine; `DetailRoute`, `StreamRoute`, `PlayerRoute`, `Settings*`, and `ProfileSelection` defer to Compose focus bridged with synthetic `VK_ENTER` and `ComposePopupFocus`.
7. **System Tray Is Windows-Only & RTL Needs Root Provider:** Ref restricts tray/close-to-tray to Windows and omits a root `LocalLayoutDirection` provider on desktop; decide explicitly whether to replicate or improve those behaviors in the rebuild.
