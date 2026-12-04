# Your own map overlays

An overlay redraws the map around one question: the features it asks about
are coloured by their answer (unanswered ones in red), everything else is
faint and can't be selected, and clicking a feature opens a small popup to
answer it. Street lighting, Sidewalks and Surface are built in; you can add
your own.

Make them in **Settings ▸ Overlays** (also **View ▸ Overlay ▸ Manage
Overlays…**). **New Overlay** opens a form: a name, the features it applies
to, the key to colour by and the iD field to answer from. That covers most
overlays; for named colour classes, written-out answers or left/right sides,
switch on **Edit as TOML**. An overlay is checked when you save it and is in
View ▸ Overlay straight away.

Each overlay is a `.toml` file in the overlays folder (on macOS
`~/Library/Application Support/osm-gpui/overlays`; **Show Folder** opens
it), so you can share them or edit them by hand; **Reload Files** picks up
hand edits. A file that doesn't load shows what is wrong with it in the list
and in the status bar. The folder can be overridden with the
`OSM_GPUI_OVERLAYS_DIR` environment variable.

The rest of this page is the TOML format.

Examples are in [`docs/overlays/`](overlays/).

## What it asks about

```toml
name = "Crossings"                    # shown in the menu and the legend
applies = ["node[highway=crossing]", "way[footway=crossing]"]
```

`applies` is one MapCSS selector string (comma separated) or a list of them,
the same selectors as map styles: `node`, `way`, tag tests such as `[k=v]`,
`[k]`, `[!k]`, `[k!=v]`, `[k=~/regex/]`.

## How it colours

Choose one:

- **`color_key = "crossing"`**: every value of the key gets its own colour,
  worked out from the value itself, so `traffic_signals` is the same colour
  in every overlay and every session. The legend lists the values found in
  the loaded data, most common first (the 24 most common get their own
  colour; the rest are "Other value"). Features without the key are red;
  set `highlight_missing = false` to draw them faintly instead.
- **`[[class]]` tables**: named groups, each with one or more tag tests and
  a `#rrggbb` (or `#rgb`) colour. A feature in none of them is red (or faint
  with `highlight_missing = false`); later classes win when several match.

  ```toml
  [[class]]
  label = "Covered"
  match = "[covered=yes]"          # or a list: ["[covered=yes]", "[covered=roof]"]
  color = "#30d158"
  ```

With neither, every feature the overlay applies to is drawn in one colour.

## How it is answered

Choose at most one:

- **`field = "crossing"`**: an iD preset field. Its options become the
  answer buttons (yes/no for a checkbox field), in the app's language, plus
  "Unknown", which removes the key.
- **`[[choice]]` tables**: your own buttons. `tags` is what a click writes;
  an empty value removes the key. A button takes the colour its tags would
  draw in, or set `color`.

  ```toml
  [[choice]]
  label = "Covered"
  tags = { covered = "yes" }
  ```

- **`sides = "sidewalk"`**: a left and a right column (yes / no / separate /
  unknown), written as `sidewalk=both|no|separate|left|right` or
  `sidewalk:left` / `sidewalk:right`, like the built-in Sidewalks overlay.

With none of these the popup shows the coloured key's value and an
**Edit** button that opens the tag editor on that key (on `edit_key`
instead, if you set it).

Number keys pick answers while the popup is open: 1–9 down the list, 1–4 for
the left side and 5–8 for the right, 1 for Edit.
