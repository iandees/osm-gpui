# Map overlays from files

An overlay redraws the map around one question: the features it asks about
are coloured by their answer (unanswered ones in red), everything else is
faint and can't be selected, and clicking a feature opens a small popup to
answer it. Street lighting, Sidewalks and Surface are built in; you can add
your own as TOML files.

Put one `.toml` file per overlay in the overlays folder
(**View ▸ Overlay ▸ Open Overlays Folder**; on macOS that is
`~/Library/Application Support/osm-gpui/overlays`), then choose
**View ▸ Overlay ▸ Reload Overlays**. Files load at startup too. A file that
doesn't load is named in the status bar with what is wrong with it. The
folder can be overridden with the `OSM_GPUI_OVERLAYS_DIR` environment
variable.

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
