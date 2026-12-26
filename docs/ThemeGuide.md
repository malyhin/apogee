# Theme guide

Apogee's look can be changed with a theme: colours, fonts, gradients, pictures, and your own CSS. A theme is a
small JSON file, so you can share it, keep it in a repository, or edit it by hand.

- [Picking a theme](#picking-a-theme)
- [Making one in the app](#making-one-in-the-app)
- [Editing, sharing and deleting](#editing-sharing-and-deleting)
- [The theme file](#the-theme-file)
- [An example](#an-example)
- [Your own CSS](#your-own-css)
- [Tips](#tips)

## Picking a theme

Open the app's **Settings** (the sliders icon at the bottom of the sidebar) → **Custom theme**, and click
one of the small previews (or go through them with the arrow keys): the presets (Midnight, Moss, Graphite, Ember, and three dark Green Forest ones) or your own. **None**
goes back to the plain look.
A theme goes over the app's light or dark mode (the half-circle icon at the bottom of the sidebar switches
those).

**Green Forest** is frosted glass and a little film grain over a forest: **Mist** (pines in fog, the softest),
**Canopy** (treetops from above, emerald and crisp) and **Ferns** (the forest floor, mossy). To change how strong an
effect is, choose **Edit a copy** → **CSS**: the glass, its blur (`--glass-blur`) and how soft the picture is
(`--haze`) are at the top; the grain is the `opacity` inside `--grain`. With Windows' *Transparency effects* turned
off, the panels are solid.

## Making one in the app

**New theme** opens the theme editor beside the window. Everything you change shows at once in the app, so you
can click around while you work. Nothing is kept until you press **Save**; **Cancel** puts things back.

The editor has four tabs:

1. **Colours and type**
   - *Starts from:* light, dark, or whichever mode the app is in (auto). Choose the one closest to your colours.
   - *Colours:* accent (buttons, links, the selected tab), text, quiet text, background, cards, raised surfaces,
     sidebar, lines, and the three state colours: good, warning, problem.
   - *Fonts:* any font installed on your PC, by name (for example `Inter` or `JetBrains Mono`). Empty keeps the
     app's own.
2. **Parts:** restyle one part of the window at a time (buttons, the selected tab, text fields, dialogs, cards,
   the sidebar, the window background, terminals…). Each part can have:
   - a **fill**: a colour, a gradient (straight or round, with as many colour stops as you like), or a
     **picture**. A picture can fill the part, fit inside it, tile, stretch, or show **a part of it**: drag to
     choose which part and zoom to frame it. A tint over the picture keeps text readable.
   - a text colour, a border colour, and a corner roundness.

   **Pick a part** (at the bottom of the editor) lets you click anything in the window to jump to its settings.
3. **CSS:** anything the other tabs can't do, in the same editor as files. It applies after everything else.
4. **Preview:** how the theme looks in the list in Settings. It follows the theme by itself; here you can give it its
   own background (a colour, a gradient or a picture), change the name's colour and font, the box behind the name, the
   border and the corners, and choose between a small window and just the name.

Give it a name at the top of the editor, then **Save**.

## Editing, sharing and deleting

All of these are in Settings → **Custom theme**:

- **Edit** opens the chosen theme in the editor. For a preset it's **Edit a copy**: presets themselves don't change.
- **Customise preview** opens the editor on its Preview tab (for a preset, in a copy).
- **Export…** saves the theme as a `.apogee-theme.json` file to share. Pictures are inside the file (they're
  shrunk when you add them), so it's the only file you need to send.
- **Import…** reads a `.apogee-theme.json` (or a `.satellite-theme.json` from before the rename), or a plain
  `.css` file, which becomes a theme with only CSS (the way Vencord themes are shared).
- **Delete** removes your theme from this PC. Exported copies aren't touched.

Your themes are kept in `%APPDATA%\dev.apogee.manager\themes\`, one JSON file each. You can edit those by hand
too: the app reads them when it starts.

## The theme file

```jsonc
{
  "name": "My theme",            // shown in the list
  "base": "dark",                // "light", "dark" or "auto": the mode it's made for
  "vars": { ... },               // colours for the whole app (below)
  "fonts": { ... },              // fonts (below)
  "parts": { ... },              // per-part fills, text, borders, roundness (below)
  "css": "",                     // your own CSS, applied last
  "preview": { ... },            // how it looks in the list in Settings (below); optional
  "version": 1
}
```
An `id` is given on import, so a file you write by hand doesn't need one.

**vars**: any of these, as CSS colours (`#rrggbb`, `#rrggbbaa`, `rgb(...)`…). Leave one out to keep the app's.

| key | what it colours |
|---|---|
| `accent` | main buttons, links, the selected tab, highlights |
| `text` | text (charts use it too) |
| `muted` | quieter text: hints, labels |
| `bg` | the window background |
| `panel` | cards and dialogs |
| `panel2` | raised surfaces: inputs, the chart tracks, hover |
| `sidebar` | the sidebar |
| `border` | lines and borders |
| `ok`, `warn`, `bad` | good, warning and problem: running dots, alerts, danger buttons |

**fonts**: `sans` (most text), `serif` (headings), `mono` (code, terminals, IDs). The app's own fonts follow
each, as fallbacks.

**parts**: keyed by part. Each can have `fill`, `text` (a colour), `border` (a colour) and `radius` (pixels);
not every part takes every one (the editor shows which).

| key | the part |
|---|---|
| `app` | the window background |
| `sidebar` | the sidebar |
| `topbar` | the header and tabs of a device or instance |
| `card` | cards and panels, list rows, options |
| `primary` | main buttons |
| `button` | other buttons |
| `danger` | danger buttons (delete, wipe, kill) |
| `tab` | the selected tab (`border` is its underline) |
| `device` | the selected device in the sidebar |
| `input` | text fields and dropdowns |
| `row` | rows in Files |
| `modal` | dialogs |
| `toast` | the messages at the bottom of the window |
| `terminal` | consoles and terminals: `fill` (a colour only) and `text` |

A **fill** is one of:
```jsonc
{ "type": "color", "color": "#1a1e28" }

{ "type": "gradient", "kind": "linear", "angle": 135,            // angle in degrees
  "stops": [ { "color": "#2a1b14", "at": 0 }, { "color": "#12110f", "at": 70 } ] }   // at: 0–100 (%)

{ "type": "gradient", "kind": "radial", "cx": 50, "cy": 0,       // the centre, in % of the part
  "stops": [ { "color": "#5b8cf540", "at": 0 }, { "color": "#00000000", "at": 60 } ] }

{ "type": "image", "src": "data:image/jpeg;base64,...",          // a picture, inside the file
  "fit": "cover",                // "cover", "contain", "tile", "stretch", or "part" (a part of it)
  "x": 50, "y": 50,              // which part shows, in % (cover and part)
  "zoom": 150,                   // part only: how far it's zoomed in, 100–600 (%)
  "tint": "#000000", "tintAlpha": 0.35,   // a colour over it, 0–1
  "base": "#0b0d14" }            // the colour behind it, where it doesn't reach
```
Pictures are easiest to add in the editor, which shrinks them and writes the `src` for you.

**preview**: every key is optional; what's left out comes from the theme.

| key | what it sets |
|---|---|
| `fill` | the background, as a fill (above). Pictures are kept at 640 pixels |
| `text` | the name's colour |
| `font` | the name's font |
| `box` | the colour of the box behind the name (`#rrggbbaa` to see through it) |
| `border`, `radius` | the border's colour, and the corners' roundness in pixels |
| `layout` | `"window"` (a small window, the default) or `"name"` (just the name) |

## An example

"Northern Night": dark blue, an aurora glow at the top of the window, a green accent, square-ish buttons and a
monospace font for headings. Save it as `northern-night.apogee-theme.json` and **Import** it.

```json
{
  "name": "Northern Night",
  "base": "dark",
  "vars": {
    "accent": "#3ddc97",
    "text": "#e8eef5",
    "muted": "#93a1b3",
    "bg": "#0a0f1a",
    "panel": "#111827",
    "panel2": "#1a2333",
    "sidebar": "#070b13",
    "border": "#223047",
    "ok": "#3ddc97",
    "warn": "#f2c14e",
    "bad": "#ff6b6b"
  },
  "fonts": {
    "serif": "JetBrains Mono"
  },
  "parts": {
    "app": {
      "fill": {
        "type": "gradient", "kind": "radial", "cx": 50, "cy": 0,
        "stops": [ { "color": "#3ddc9726", "at": 0 }, { "color": "#0a0f1a", "at": 55 } ]
      }
    },
    "sidebar": {
      "fill": {
        "type": "gradient", "kind": "linear", "angle": 180,
        "stops": [ { "color": "#0d1626", "at": 0 }, { "color": "#070b13", "at": 100 } ]
      },
      "border": "#16233a"
    },
    "primary": { "fill": { "type": "color", "color": "#3ddc97" }, "text": "#06281a", "radius": 4 },
    "button": { "radius": 4 },
    "danger": { "radius": 4 },
    "card": { "border": "#1d2a40", "radius": 10 },
    "terminal": { "fill": { "type": "color", "color": "#060a12" }, "text": "#cfe8dc" }
  },
  "css": ".card h3 { letter-spacing: .04em; text-transform: uppercase; font-size: 12px; }\n.tab.active { text-shadow: 0 0 12px #3ddc9780; }",
  "version": 1
}
```

## Your own CSS

The CSS tab (or `"css"` in the file) can change anything. It's applied after the app's styles and the rest of
the theme. Useful hooks:

- **Variables**, as in `:root { --accent: #3ddc97; }`: `--bg`, `--sidebar`, `--panel`, `--panel-2`, `--border`,
  `--border-strong`, `--text`, `--muted`, `--faint`, `--accent`, `--accent-hover`, `--accent-soft`,
  `--on-accent` (text on the accent), `--ok`,
  `--warn`, `--bad`, `--sans`, `--serif`, `--mono`, `--term-bg`, `--term-fg`, `--shadow`, `--shadow-float`.
- **Places:** `#sidebar`, `#main`, `.topbar`, `.tabs`, `.tab.active`, `.card`, `.btn`, `.btn.primary`,
  `.btn.danger`, `.modal`, `#toast`, `.save-bar` (the bar that appears with unsaved changes), `.dev-item`,
  `.inst-item` (instances in the sidebar), `.dot` (status dots), `.pill`, `.term-wrap` (terminals), `.fm-row`
  (Files), `.chat-log` (Players).
- **The mode:** `:root[data-theme="dark"]` and `:root[data-theme="light"]` match the app's dark and light modes,
  for a theme that adapts to both.

Class names can change between versions; variables are the steadiest hook.

## Tips

- Start from the preset closest to what you want (**Edit a copy**), rather than from nothing.
- Keep `text` readable on `panel` and `bg`: about 4.5 : 1 contrast or more. A tint over pictures helps.
- Check both a busy page (an instance's Overview) and a dialog before sharing.
- A theme with a picture is larger: the editor shrinks pictures, but a few big ones still add up.
- If a theme makes the app hard to use, choose **None** in Settings → Custom theme, or delete its file from
  `%APPDATA%\dev.apogee.manager\themes\` while the app is closed.
