# Your own map overlays

An overlay redraws the map around one question: the features it asks about
are coloured by their answer (unanswered ones in red), everything else is
faint and can't be selected, and clicking a feature opens a small popup to
answer it. Street lighting, Sidewalks and Surface are built in; you can add
your own.

## Creating an overlay

As an example, an overlay that asks whether benches have a backrest:

1. Open **Settings ▸ Overlays** (or **View ▸ Overlay ▸ Manage Overlays…**)
   and click **New Overlay**.
2. **Name**: what the overlay is called in View ▸ Overlay and in its legend,
   e.g. `Bench backrests`.
3. **Applies to**: the features it asks about, as MapCSS selectors, one per
   line. A bench can be a point or a line, so:

   ```
   node[amenity=bench]
   way[amenity=bench]
   ```

   Everything else is drawn faintly and can't be selected while the
   overlay is on.
4. **Colour by key**: the tag the question is about, e.g. `backrest`. Each
   value gets its own colour (`yes` is always the same colour), and the
   legend lists the values in the loaded data. Leave it empty to draw every
   feature it applies to in one colour.
5. **Show features without the key in red**: leave it on to make the
   unanswered ones stand out, which is usually the point. Turn it off to
   draw them faintly instead.
6. **Answers from iD field**: the id of an iD preset field. Its options
   become the popup's buttons, plus "Unknown", which removes the tag. The
   id is usually the key: `backrest`, `crossing`, `surface`, `lit`,
   `covered`. Fields whose key has a colon use a slash instead (the
   `building:levels` field is `building/levels`). You can check an id in
   [iD's field list](https://github.com/openstreetmap/id-tagging-schema/tree/main/data/fields).
   A yes/no checkbox field gives Yes and No buttons. Only fields with a
   fixed set of answers (a list of options or a checkbox) can be used;
   number and text fields have no buttons to offer. For those, leave it
   empty: the popup then offers to open the tag editor on the coloured key,
   which suits free-form values like levels or names.
7. Click **Save**. The overlay is checked first. If something is wrong, for
   example a selector that doesn't parse or an unknown field id, it says
   what and nothing is saved. Otherwise it is in View ▸ Overlay straight
   away.

Turn it on from View ▸ Overlay, then click a bench and pick an answer, or
press its number key.

For anything the form doesn't have, switch on **Edit as TOML**: colours you
choose yourself for groups of values, answer buttons you write out (for
example ones that set several tags), or left and right answers like the
built-in Sidewalks overlay. The rest of this page describes the TOML. An
overlay that uses any of these always opens in TOML.

## Where overlays are kept

Each overlay is a `.toml` file in the overlays folder (on macOS
`~/Library/Application Support/osm-gpui/overlays`; **Show Folder** opens
it), so you can share them or edit them by hand; **Reload Files** picks up
hand edits. A file that doesn't load shows what is wrong with it in the list
and in the status bar. The folder can be overridden with the
`OSM_GPUI_OVERLAYS_DIR` environment variable.

Examples are in [`docs/overlays/`](overlays/).

# The TOML format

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
