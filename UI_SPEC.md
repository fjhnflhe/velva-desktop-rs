# Velva Desktop — Visual & UI Specification

Faithful Rust desktop translation of Velva's dark monochromatic glassmorphic identity and Kawarp-style reactive ambient backdrop.

---

## 1. Brand & Assets
- **Brand Name:** `Velva` (strictly `Velva` across all types, identifiers, UI strings, and comments).
- **Logo Asset:** `/home/df/Descargas/Velva-Logotipo-Definitivo.jpg` (should be bundled/copied into desktop assets and decoded for sidebar header, Mix card badge, and window icon).
- **Typography:** Clean geometric sans (`HarmonyOS Sans` / system sans fallback; tabular numerals `"tnum" 1` for track indices, durations, and seekbar timestamps).

---

## 2. Color Palette (Dark Monochromatic)

| Token | Value | Usage |
|---|---|---|
| `bg_base` | `#000000` | Pure black canvas base |
| `bg_elevated` | `#0E0E12` | Modal sheets, fallback cover gradient bottom |
| `bg_surface` | `#141418` | Card/fallback cover gradient top |
| `glass_bg` | `rgba(20, 20, 24, 0.78)` | Power-saver / solid glass fallback |
| `glass_sidebar` | `rgba(14, 14, 18, 0.72)` | Left navigation sidebar |
| `glass_dock` | `rgba(18, 18, 22, 0.78)` | Floating MiniPlayerDock capsule |
| `glass_surface` | `rgba(255, 255, 255, 0.06)` | Glass cards (`VelvaGlassCard`), provider badges |
| `glass_hero` | `rgba(255, 255, 255, 0.09)` | Highlighted hero panels |
| `fill_subtle` | `rgba(255, 255, 255, 0.04)` | Subtle row/chip fills |
| `fill_default` | `rgba(255, 255, 255, 0.07)` | Default interactive fill |
| `fill_hover` | `rgba(255, 255, 255, 0.10)` | Hover state |
| `fill_active` | `rgba(255, 255, 255, 0.12)` | Active nav item, current track row (`0.08`) |
| `fill_strong` | `rgba(255, 255, 255, 0.14)` | Strong interactive fill |
| `glass_border` | `rgba(255, 255, 255, 0.10)` | Standard 1px glass border |
| `glass_border_strong` | `rgba(255, 255, 255, 0.14)` | Sidebar border, dock border, cover inner rim |
| `accent_primary` | `#FFFFFF` | Primary play/pause button, active indicators, progress bar |
| `accent_on_primary` | `#000000` | Icons/text inside `#FFFFFF` buttons |
| `heart_active` | `#FF3B5C` | Liked heart icon (`rgba(255, 59, 92, 0.18)` bg, `0.35` border) |
| `error_text` | `#FF5A5A` | Inline auth/playback error text |
| `text_primary` | `#FFFFFF` | Primary headings, track titles |
| `text_secondary` | `rgba(255, 255, 255, 0.70)` (or `#A1A1AA`) | Artist names, subtitles |
| `text_muted` | `rgba(255, 255, 255, 0.45)` (or `#71717A`) | Durations, indices, muted labels |

### Scrims & Lyrics Contrast
- `scrim_top`: `rgba(0, 0, 0, 0.25)` (at `0.0`)
- `scrim_mid`: `rgba(0, 0, 0, 0.72)` (at `0.65`)
- `scrim_bottom`: `#000000` (at `1.0`)
- `lyrics_active`: `#FFFFFF` with soft glow (`radius: 12`, `rgba(255, 255, 255, 0.28)`)
- `lyrics_passed`: `rgba(255, 255, 255, 0.72)` (or `0.78`)
- `lyrics_inactive`: `rgba(255, 255, 255, 0.26)` (or `0.28`)

---

## 3. Kawarp-Style Reactive Ambient Backdrop (`AmbientBackground`)
Layered stack clipped to window bounds:
1. **Base:** Solid `#000000`.
2. **Dominant-Color Radial Fallback:** Centered at `(50%, 26%)`, radius `92%`, from `dominantColor` (default `#27272A` or `#14141A`) to `#000000`. Opacity `0.14` (subtle/browse) or `0.28` (fullscreen) when cover is active; `0.24` / `0.50` when no cover or in Power Saver mode.
3. **Kawarp Reactive Cover Layer (disabled in Power Saver):**
   - Low-res decoded album art (`96x96` source) scaled `1.35x`, `saturate(1.3)`, heavy Gaussian blur (`radius ~65`).
   - Opacity `0.36` (subtle/main shell) or `0.62` (fullscreen player).
   - Smooth crossfade/opacity transition (`800ms` EaseInOut) on track change.
4. **Vertical Contrast Scrim:** Linear gradient `180deg`: `rgba(0,0,0,0.25)` @ `0%` → `rgba(0,0,0,0.72)` @ `65%` → `#000000` @ `100%`.
5. **Radial Vignette:** Centered `(50%, 35%)`, radius `95%`, `rgba(0,0,0,0)` @ `35%` → `rgba(0,0,0,0.55)` @ `100%`, opacity `0.45` (subtle) / `0.30` (fullscreen).

---

## 4. Spacing, Radii & Typography

### Spacing (`Space`)
- `xs`: `4px`, `sm`: `8px`, `md`: `12px`, `lg`: `16px`, `xl`: `20px`, `xxl`: `28px`

### Border Radii (`Radius`)
- `sm`: `8px` (badges)
- `md`: `12px` (nav items, track rows, inputs, buttons)
- `card`: `14px` (`VelvaGlassCard`, Mix cards)
- `cover`: `10px` (44px track row covers; `18px` fullscreen cover; `999px` circular mini-player cover)
- `window`: `18px`
- `lg`: `20px`
- `full`: `999px` (pill capsules, `MiniPlayerDock`, provider badges)

### Font Sizes (`FontSizes`)
- `caption`: `12px` (badges `11px`)
- `body`: `13px` (track titles `14px`)
- `label` / `subtitle`: `14px`
- `title`: `16px` (fullscreen track title `18px`)
- `heading`: `18px`
- `header`: `24px`
- `lyrics_active`: `26px–28px` Bold, `line_height: 38px`
- `lyrics_inactive`: `18px–22px` Medium, `line_height: 30px`

---

## 5. Desktop Layout & Core Views

### A. Main Shell (`>= 600px` Desktop/Tablet)
- **Left Sidebar (`220px` wide):**
  - Background `rgba(14, 14, 18, 0.72)` + `1px` right border `rgba(255, 255, 255, 0.14)`.
  - Top: `24x24` rounded (`6px`) Velva logo + `Velva` (`24px` Bold `#FFFFFF`) + `34x34` circular Settings gear button (`rgba(255,255,255,0.08)`).
  - Vertical Nav Items (`44px` height, `12px` radius, `6px` gap): `Inicio`, `Buscar`, `Biblioteca` (with liked count badge). Active item: `rgba(255,255,255,0.12)` bg, `1px` `rgba(255,255,255,0.14)` border, Bold `#FFFFFF`.
  - Bottom footer: muted `VELVA` label.
- **Main Content Area (`flex: 1`):**
  - **Floating Header Backdrop:** Top gradient scrim fading from `rgba(0,0,0,0.92)` to transparent as content scrolls under it.
  - **Inicio (Home):** Horizontal row of `132x132` Mix Cards (`MIX 1..5`: *Tendencias*, *Top Global*, *Electrónica*, *Lofi*, *Favoritos*) with 45° color-tinted gradient overlays (`rgba(48,56,92,0.58)`, `rgba(32,74,72,0.58)`, `rgba(76,46,112,0.58)`, `rgba(92,62,38,0.58)`, `rgba(104,34,58,0.58)`), Velva badge top-left, `MIX N` bottom, active `1.5px` white border. Below: track list (`TrackRow`).
  - **Buscar (Search):** Top search input + recent search history pills + artist & track results.
  - **Biblioteca (Library):** Liked tracks, local tracks, and user playlists (`PlaylistPage` / `ArtistPage` drill-down).
  - **Ajustes (Settings) & Cloud Sync:** `VelvaGlassCard` containing `VelvaAccountCard` (Email/Password sign-in & sign-up, Connected badge, `Push Sync` / `Pull Sync` / `Sign Out`, `lastSyncAt`, inline status/error), Audio Quality radio group, and Power Saver toggle.

### B. `TrackRow`
- Height ~`60px` (`8px` vertical padding), `12px` radius, `rgba(255,255,255,0.08)` when `isCurrent`.
- Left-to-right: optional tabular index (`24px` wide, `#71717A`) → `44x44` `VelvaCoverArt` (`10px` radius, dark `0.45` overlay + play/pause glyph if current) → Title (`14px` Medium/Bold `#FFFFFF`) + optional `E` explicit badge + Artist (`12px` `#A1A1AA`) & tabular duration (`12px` `#71717A`) → Heart button (`36x36`, `#FF3B5C` when liked, `1.28x` bounce on tap) → More (`3` vertical dots, `32x36`) / Delete (`36x36`).

### C. Floating `MiniPlayerDock`
- Centered at bottom of main content (`max_width: 480px`, `height: 54px`, `bottom_offset: 8px`).
- Pill capsule (`999px` radius), `rgba(18, 18, 22, 0.78)` bg, `1px` border `rgba(255, 255, 255, 0.14)`, drop shadow (`radius: 28`, `rgba(0,0,0,0.45)`, `offsetY: 10`).
- Inside: `38x38` circular cover (`0.8px` `rgba(255,255,255,0.16)` border) → Title (`14px` Bold) & Artist (`12px` secondary) → `36x36` white `#FFFFFF` circular Play/Pause button (black `#000000` icon) → `34x34` circular Next button (`rgba(255,255,255,0.08)`).
- Bottom edge inset (`22px` horizontal padding): `2px` high progress bar (`rgba(255,255,255,0.12)` track, `#FFFFFF` fill).
- Click capsule (outside transport buttons) opens Fullscreen Player.

### D. `FullscreenPlayerPage` (50/50 Split Desktop Layout)
- Full-bleed `AmbientBackground` (`subtle: false`, `coverUrl` + `dominantColor`).
- **Left Column (50%):**
  - Top bar: `40x40` circular back/chevron-down button (`rgba(255,255,255,0.08)`) + album title (`13px` secondary).
  - Centered large `VelvaCoverArt` (`18px` radius, `elevatedShadow: true`, scales `1.0` when playing vs `0.92` when paused over `400ms`).
  - Metadata row: Title (`18px` Bold) + Artist (`13px` secondary, clickable) + Heart (`44x44`) + More (`40x40`).
  - Progress slider + tabular timestamps.
  - Transport row: Shuffle (`44x44`, `4px` white dot below when active) · Prev (`48x48`, `rgba(255,255,255,0.08)`) · **Play/Pause (`64x64`, `#FFFFFF` circle, `#000000` icon)** · Next (`48x48`, `rgba(255,255,255,0.08)`) · Repeat (`44x44`, `4px` white dot when active).
- **Center Divider:** `1px` wide, `85%` height, `rgba(255, 255, 255, 0.08)`.
- **Right Column (50%) — `SyncedLyricsCanvas`:**
  - Top-left pill badge: `PROVIDER · SYNCED` or `PLAIN` (`11px`, `letter-spacing: 0.8`, `glassSurface`, `1px` `glassBorder`).
  - Scrollable lyrics list with top/bottom alpha fade (`~68px`), auto-centering active line (`ScrollAlign.CENTER`), pausing auto-scroll for `3s` on manual user scroll.
  - Word-by-word / syllable highlighting on active line (`28px` Bold): current word `#FFFFFF` with soft white glow, passed words `0.72` white, upcoming words `0.26` white. Clicking any line seeks to `line.timeMs`.

---

## 6. Animations & Motion
- **Tab / View transitions:** `260ms`, cubic-bezier `(0.22, 1, 0.36, 1)`, subtle `±22px` horizontal slide + `0.985 → 1.0` scale + opacity.
- **Cover art play/pause breathing:** `400ms` EaseInOut (`0.92 ↔ 1.0`).
- **Heart tap bounce:** `160ms` EaseOut (`1.0 → 1.28 → 1.0`).
- **Dock press:** `0.975` scale spring; **Ambient cover crossfade:** `800ms` EaseInOut.
- **Power Saver mode:** Disables heavy blur, reduces ambient to radial gradient, sets animation durations to `0ms`.
