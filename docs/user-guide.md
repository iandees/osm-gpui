# osm-gpui user guide

This guide walks through a typical editing session: sign in, download data, edit it, check it, and upload it. For installing the app see the [README](../README.md).

osm-gpui can upload to the live OpenStreetMap database. Read the [OSM editing guidelines](https://wiki.openstreetmap.org/wiki/Editing) first if you are new, and consider practising on the OSM dev server (see [Other servers](#10-other-servers)).

## Contents

1. [Sign in](#1-sign-in)
2. [Download data](#2-download-data)
3. [Add imagery](#3-add-imagery)
4. [Edit the map](#4-edit-the-map)
5. [Tags, presets and fields](#5-tags-presets-and-fields)
6. [Check your work](#6-check-your-work)
7. [Upload](#7-upload)
8. [GPS traces, GPX and GeoJSON](#8-gps-traces-gpx-and-geojson)
9. [Shortcuts, undo and saving](#9-shortcuts-undo-and-saving)
10. [Other servers](#10-other-servers)
11. [Live sessions](#11-live-sessions)

## 1. Sign in

You only need to sign in to upload (and to work with notes). Everything else, including downloading and editing, works without an account.

1. Open **Settings** (`⌘,` on macOS, or the Settings item in the app or Edit menu) and go to **Account**.
2. Pick the **Server**: Primary (`api.openstreetmap.org`, the live OpenStreetMap), Dev / testing, OpenGeofiction, OpenHistoricalMap, or Custom. See [Other servers](#10-other-servers) for what each one is and how the app behaves on it.
3. Click **Sign in with OpenStreetMap**. Your browser opens; approve the request there. The app shows "Logged in as *name*" when it is done.

Your login is kept in the system keychain, so you stay signed in between runs. The first time, the OS may ask whether the app may use the keychain. **Sign out** is in the same place.

If you try to upload while signed out, the app asks you to sign in first.

## 2. Download data

The first time the app starts, a welcome card offers **Download OSM data here** and **Open file…**.

- **File > Download from OSM** (`⇧⌘D`) downloads what is in the current view. Zoom in first: the server limits the area (0.25 square degrees on openstreetmap.org), and the card shows "Zoom in to download" while the view is too large.
- **File > Download Object…** (`⇧⌘O`) downloads objects by id, wherever they are: type `n123`, `way 456`, `relation/789` or an openstreetmap.org page address (several, separated by commas). A way comes with its nodes; a relation comes with its members unless you untick **Download relation members**. The objects are merged into the active layer, then selected and zoomed to.
- Downloads show progress in the status bar and can be cancelled. Downloading again merges the new data into the active layer and keeps your local edits.
- **File > Open…** (`⌘O`) opens `.osm` files, `.osm.pbf` extracts (for example from Geofabrik or BBBike), `.osm.bz2` and `.osm.gz` files, plus GPX and GeoJSON files (see [section 8](#8-gps-traces-gpx-and-geojson)). You can also pass these files on the command line or drop them on the window.
- Opening a file runs in the background: the status bar shows how much of the file has been read, with a **Cancel** button, and the map stays usable. The bounding box in a PBF header becomes the downloaded area.
- Size: the editor opens files of up to 1,000,000 nodes, roughly a city or a small region. A larger file (a country) is refused with a message saying so; cut it down first (for example with `osmium extract`). A 4.3-million-node extract (Luxembourg) took about 6 s to build, 5-6 GB of memory and drew at about 10 frames per second, which is why the limit is lower.
- Versions: uploading needs each object's version number. PBF files made without metadata (for example `osmium --no-metadata`) have none; their objects open and can be edited, and the status bar tells you how many lack a version, but an upload that changes or deletes one is refused with a message naming it. Open an extract with metadata, or download the area from OSM, to upload. Objects an extract marks as deleted are left out, and full-history files (`.osh.pbf`) are not supported. An extract can be days old; if someone has changed an object since, the server reports a version conflict at upload as usual.
- Areas you have not downloaded are dimmed, so you can tell empty from not-yet-loaded. **View > Show Downloaded Area** turns this on and off.

Each downloaded or opened file becomes a layer in the side panel, where you can show, hide, reorder and delete layers. Edits go into the **active layer**: click a data layer's row to make it active. **File > New OSM Layer** (`⌘N`) adds an empty one and makes it active.

To move features from one layer to another, select them, **Cut** (`⌘X`), click the other layer's row, then **Edit > Paste at Source Position** to keep them where they were (**Paste**, `⌘V`, puts them under the pointer). Cutting deletes them from the first layer, so uploading or saving that layer records the deletion, and the pasted copies are new objects with no history. The first layer keeps any node another way still uses, so a shared node ends up in both. Cutting a relation takes the relation only, not its members; select and move the members separately.

To declutter a busy map, hide kinds of feature on a data layer. Click the arrow at the right of the layer's row to fold out its **Map Features**: roads, paths, buildings, water, land use and so on, each with how many of the layer's features it holds. Click a row (or its eye) to hide or show that kind; right-click a row to show only that kind, edit its selectors, or remove it. **Add filter…** makes your own from MapCSS selectors, and **Show all** brings everything back. Hidden features stay in the data and are still uploaded; they are only left off the map, out of labels, and out of clicks.

Every data layer has its own Map Features, so hiding buildings in one layer leaves the others alone. While the list is folded in, the layer's row says how many kinds are hidden. A new layer starts with the filters you have made or changed before, but with nothing hidden, and what is hidden is not remembered when you restart.

### "Edit in JOSM" buttons (Remote Control)

Many sites (openstreetmap.org, Osmose, MapRoulette, the Tasking Manager) have an "Edit in JOSM" button. It works by sending a request to JOSM's Remote Control, a small web server on `127.0.0.1:8111`. osm-gpui can answer the same requests, so those buttons open here instead.

Turn on **Settings > Editing > Accept JOSM Remote Control requests**. It is **off by default**, because any web page can send requests to your own computer. Only programs on your computer can connect. If JOSM is running it keeps port 8111 and the setting shows that the port is in use; osm-gpui takes over after JOSM quits.

#### Which requests ask first

Any web page can send a request to your own computer, so a request that would read a file, fetch an address, add a layer or change data does not run until you say so. A dialog shows exactly what is asked: the command, the page it came from (the `Origin` or `Referer` the browser sent, if any) and the file, web address, data or tags involved. Choose **Deny**, **Allow once** or **Always allow**. Escape denies; Enter does nothing, so a stray key never approves.

- Only one question is open at a time. Requests that arrive meanwhile wait their turn (up to three), and further ones are refused with status 429. At most eight questions are asked per minute.
- A question nobody answers within 60 seconds counts as a refusal. A refused request answers `403` with the reason, and nothing is done.
- **Always allow** is stored per kind of request and listed in **Settings > Editing > Remote control: requests that run without asking**, one switch each. Turn a switch off to be asked again.
- Out of the box, requests that only download from the OpenStreetMap server, move the map or select objects run without asking (these are all the "Edit in JOSM" buttons of openstreetmap.org, Osmose and the like send). Everything else asks.

| Kind of request (permission) | Commands | Asks by default |
| --- | --- | --- |
| Download from the OpenStreetMap server | `load_and_zoom`, `load_object` | no |
| Move the map | `zoom` | no |
| Select objects | `select` and `search` of the commands above | no |
| Fetch a web address and open it | `import` | yes |
| Open a file on this computer | `open_file` | yes |
| Open data sent in the request | `load_data` | yes |
| Add a background imagery layer | `imagery` | yes |
| Create objects and change tags | `add_node`, `add_way`, `addtags`, osmChange files | yes |
| Join a live session | `join_live_session` | yes |

A request that is a mix asks about the part that needs it: `load_and_zoom` with `addtags` asks (to edit data), without it does not.

Files are only read after you confirm them in the dialog. `open_file` takes an absolute path to a `.osm`, `.osm.pbf`, `.osm.bz2`, `.osm.gz`, `.gpx` or `.geojson` file; the path is resolved to the file's real location (every link followed) and refused unless that is still a regular file of one of those kinds, so a link pointing at some other file is rejected. Which files exist is never revealed before you answer.

#### Commands

All parameters are URL-encoded, as `encodeURIComponent` does. The responses follow JOSM: `200 OK` once the request is accepted (the work continues in the app), `400` for a malformed request, `403` when refused, `414` for a too long address, `429` when too many questions wait.

| Command | Parameters | Notes |
| --- | --- | --- |
| `version` | `jsonp` | Protocol version 1.8, `application` `osm-gpui`, `osm_server` and a `commands` list of what is carried out. `jsonp` wraps the answer in that callback; only a plain identifier (or dotted path) is accepted. |
| `load_and_zoom` | `left`, `right`, `top`, `bottom`; optional `select`, `zoom_mode`, `new_layer`, `layer_name`, `addtags`, `search`, `changeset_*` | Zooms to the box, downloads it, selects. Obeys the area limit and progress display of **Download from OSM**. |
| `load_object` | `objects`; optional `relation_members`, `new_layer`, `layer_name`, `addtags`, `search`, `changeset_*` | Downloads the objects (a way with its nodes, a relation with its members when asked) and zooms to them. Up to 200. `referrers` is accepted and ignored. |
| `zoom` | `left`, `right`, `top`, `bottom`; optional `select`, `zoom_mode`, `addtags`, `search`, `changeset_*` | Moves the map and selects, without downloading. |
| `import` | `url` (**must come last**); optional `new_layer`, `layer_name`, `layer_locked`, `upload_policy`, `download_policy`, `addtags`, `select`, `changeset_*` | Downloads the address (http or https; up to 256 MB, 5 minutes; progress and Cancel in the status bar) and opens it. OSM XML, PBF (also compressed), GPX, GeoJSON and osmChange are recognised by name or content, so an address without an extension works. A new layer by default. |
| `open_file` | `filename`; same options as `import` | See above. A new layer by default. |
| `load_data` | `data` (OSM XML or osmChange), optional `mime_type` (`application/x-osm+xml`), same options as `import` | Up to 2 MB. A new layer by default. |
| `imagery` | `url` (**last**) or `id`; optional `title` (or `name`), `type` (`tms`, `wms`, `bing`), `min_zoom`, `max_zoom` | TMS addresses with `{zoom}` or `{z}`, `{x}`, `{y}` (or `{-y}`) and WMS addresses with `{bbox}` become a layer for this session. `id` picks an entry of the imagery list (for example `Bing`). The layer is not added to your saved custom imagery. Other parameters are ignored. |
| `add_node` | `lat`, `lon`; optional `addtags` | Adds a node to the active layer (a new layer if there is none) as one undoable edit, and selects it. |
| `add_way` | `way=lat,lon;lat,lon;...` (latitude first), optional `addtags` | Adds a way and its nodes as one undoable edit, and selects it. |
| `join_live_session` | `url` (**last**): a live session link (`https://…/s/<id>`) | Joins that [live session](#11-live-sessions), leaving any other. Sent by the session page's **Join in my editor** button. |

`import`, `imagery` and `join_live_session`: their `url` runs to the end of the request, so any `&` in it belongs to the address; a whole-address `encodeURIComponent` is decoded once.

Shared parameters:

- `new_layer` (`true`/`false`) and `layer_name`: put downloaded or opened data in a new layer with that name instead of merging into the active layer. Downloads (`load_and_zoom`, `load_object`) merge by default, opened documents get a new layer by default. `layer_locked`, `download_policy` and `upload_policy` are accepted and ignored.
- `select`: comma-separated objects: `n123`, `node123`, `w4`, `way4`, `r5`, `relation5`, optionally with a version (`n123v2`; see "Old versions" below; `select` ignores the version), and `currentselection` to keep the selection. After loading, the objects found are selected; with `zoom_mode=selection` (the default) the map then zooms to them, with `zoom_mode=download` it stays on the box.
- `search`: a search query (the same syntax as **Edit > Find**) whose result becomes the selection; it replaces `select`. `searchquery` is accepted as another name.
- `addtags`: `key=value` pairs separated by `|` (written `%7C`), applied to the selected objects (the loaded ones for `load_object`; for `import`, `open_file` and `load_data`, the `select`ed objects of the new layer, or all of its objects) as one undoable edit. Because it makes edits, a request with `addtags` asks (and names the tags) unless "Create objects and change tags" is allowed. Spaces around keys and values are dropped, a value may contain `=`, an empty value (`maxspeed=`) removes the tag, and `\|` writes a literal bar. Keys and values are at most 255 characters.
- `changeset_comment`, `changeset_source`, `changeset_hashtags` and `changeset_tags` (the `addtags` syntax; the first two win over `comment` and `source` inside it) pre-fill the upload dialog's comment and sources fields (hashtags are added to the comment) until the next upload. Other keys of `changeset_tags` are ignored. The suggestion is only a draft; you still review and press Upload.

#### Sites checked against

- **openstreetmap.org** "Edit with JOSM": `load_and_zoom` with `select`, no question. For a note it also sends `import` of the note's API address, which asks and then finds no map data (a note is not map data), so no layer is made.
- **Tasking Manager**: its `import` of the task boundary (`new_layer=true`, `layer_name`, `layer_locked`, `download_policy=never`, `upload_policy=never`, `url` = the API's `.../tasks/queries/xml/?tasks=...`, which has no file extension), then `imagery` (`title`, `type`, `min_zoom`, `max_zoom`, `url`), then `load_and_zoom` with `changeset_comment`, `changeset_source`, `new_layer` and `layer_name`. Each of the first two asks once, naming the Tasking Manager as the page; a probe of `version` and the `load_and_zoom` run silently.
- **MapRoulette**: `load_and_zoom` and `zoom` with `new_layer`, `layer_name`, `changeset_comment`, `changeset_source` and `select`; `load_object` with `layer_name`; `import` of reference layers; `imagery` with `title`, `type`, `url`.
- **Osmose**: `load_object?objects=w123`, `load_and_zoom` for an area, and `import?url=` of a relation's `.../api/0.6/relation/ID/full` or of an issue's fix (`.../api/0.3/issue/UUID/fix/N`, written unencoded). The imports ask once each; a fix file's `action="modify"` marks open as edits, as in JOSM.

#### Change files (osmChange, `.osc`)

`import`, `open_file` (`.osc`) and `load_data` accept an osmChange document, as MapRoulette sends for a task's change file. It opens as edits in a new layer: objects in `<create>` become new objects (they must have negative ids), `<modify>` elements become modified objects and `<delete>` elements become deletions, so you review them on the map and upload them like any other edit. Objects the file refers to but does not hold (the nodes of a modified way) are not fetched; download the area into the layer to fill them in. Deleted elements must be given in full. Because the result is edits, a change file needs the "Create objects and change tags" permission as well: a request that names a `.osc` file or sends osmChange asks for it up front, and one that only turns out to be a change file once downloaded asks then.

#### Protected layers

A layer opened by a request can be protected: `layer_locked=true` locks it against editing, `upload_policy=never` (or `block`) marks it do not upload, and `download_policy=never` (or `block`) keeps downloads from being merged into it (they get a layer of their own). The Tasking Manager sets all three on its task boundary layer. A protected layer shows a "locked" or "do not upload" badge in the Layers list. Editing a locked layer asks first ("Edit a locked layer?", naming the layer and why) and confirming unlocks it; a layer marked do not upload is never included in the upload dialog on its own: **Upload** asks ("Upload a protected layer?") and confirming lifts the mark and goes on. **Unlock Layer** in the layer's context menu lifts every protection at once. Protections are not saved with autosave or restored after a restart.

#### Old versions

`load_object` with a versioned id (`n123v2`, `w456v3`, `r789v1`) fetches that version from the API (`/api/0.6/<type>/<id>/<version>`) into a new layer named for it (`n123 v2`), which is locked, do not upload and not merged into. It does not become the active layer, so it never meets the current object of the same id. The API's version endpoint returns the object alone, so what it refers to is resolved like this: a node is that version; a way's nodes are each taken at the newest version that was not newer than the way version (from the node's history, two requests per node), and for a way with more than 40 nodes, or when a lookup fails, the current nodes are shown with a warning in the status bar; a relation is loaded alone, without its members (also with a warning). At most 10 old versions are loaded per request. It is a download from the OpenStreetMap server and needs only that permission.

Not supported: `export`, `openapi.json`, plugin commands (`mapwithai`, `revert_changeset`, `photo`) and `referrers`. Non-GET requests and requests whose `Host` is not loopback are refused.

## 3. Add imagery

Imagery gives you something to trace over. The **Imagery** menu has:

- **OpenStreetMap Carto**: the standard map, which is the default background.
- **OpenGeofiction Carto**, **Topo** and **CyclOGF**: OpenGeofiction's own maps, listed while OpenGeofiction is the server (Carto is then the default background).
- **Available Imagery**: sources from the [Editor Layer Index](https://github.com/osmlab/editor-layer-index) that cover the area you are looking at, including WMS sources that offer Web Mercator. Recommended sources are marked with a star. Choosing one adds it as a layer.
- **Custom Imagery > Add…**: add your own tile source. Give it a name, a URL template containing `{z}`, `{x}` and `{y}` (or `{-y}`), and a minimum and maximum zoom. Saved sources are listed in the menu and in **Settings > Imagery**, where you can edit or delete them.
  - For a WMS server, paste a `GetMap` address in the form JOSM and iD use, with placeholders for the projection, box and image size, for example `https://example.com/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS=ortho&STYLES=&FORMAT=image/png&SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}` (`CRS={proj}` for WMS 1.3.0). The server must offer Web Mercator (EPSG:3857), which is what is asked for. The address is saved with those filled in: `EPSG:3857`, `256` for the size, and `{bbox-epsg-3857}` (each tile's Web Mercator box) for the box, which you can also write yourself, for example for an ArcGIS `export` address. Picking a layer from a server's `GetCapabilities` is not supported: find the layer name there and put it in `LAYERS=`.
- **Add Esri Layer…** browses ArcGIS (Esri) map and image servers.
- **Add PMTiles Vector Layer…** adds a vector overlay from a PMTiles file or web address.
- **Adjust Imagery Offset** / **Reset Imagery Offset**: nudge an imagery layer that is misaligned with the real world. The offset is remembered per layer.

Street-level photos (Mapillary, Fotoshi, Panoramax) are extensions: install them from **Settings > Extensions**, then turn on **View > *provider* Photos**. Click a photo's dot to see it in the side panel; double-click the picture to see it full size. Mapillary needs an access token, which you enter in its row of **Settings > Extensions**; Fotoshi works without a key, and with one (also entered there) shows more photos and can list the photos of the feature you select.

Imagery attribution is shown on the map. Tiles are cached on disk; the cache limit can be changed or cleared in Settings > Imagery.

Only use imagery you are allowed to trace from. Sources in the Editor Layer Index are listed because they permit it; check the terms of any custom source.

## 4. Edit the map

![The editor with the toolbar of modes on the left](screenshots/readme-01-overview.jpg)

Pick a mode from the toolbar, the **Mode** menu, or the keyboard. Each mode shows a hint for what the mouse does in the status bar. Modes need OSM data in the active layer, so download or open some first.

| Mode | Key | What it does |
|---|---|---|
| Select | `S` | Click to select; Shift-click to add to the selection; drag a box to select several; double-click inside a closed way to select it. Drag a selected node to move it. |
| Add | `A` | Click to place nodes and draw ways. New nodes snap onto existing ways. Press Enter or double-click to finish the way. |
| Building | `B` | Three clicks draw a rectangular building. With a squared way selected, it aligns the new building to it. |
| Extrude | `X` | Drag a way segment to reshape the way: pull out an L or push in a notch. Cmd/Ctrl-drag moves the segment; Alt-drag makes a new way. |
| Arc | `V` | Click the start, click the end, move the mouse to bend the arc, and click to finish. |
| Circle | `I` | Click to place the centre, then click again to set the radius; a preview follows the cursor. After placing the centre, scroll the wheel or press `[` and `]` to change how many nodes the circle has (3 to 360, default 24). The first node lands where you click. Cmd/Ctrl-scroll still zooms. |
| Improve Way | `W` | With a way selected, click to move the nearest node to the cursor. Cmd/Ctrl/Alt-click inserts a node, and Cmd/Ctrl+Alt-click deletes the nearest node. Holding Shift locks the node being improved (and never picks another way) while you move the cursor. |
| Fillet Corner | `F` | Press on a sharp corner of a way and drag the corner inward: a circular arc tangent to both sides follows the drag (the status bar shows its radius). The arc lags behind the cursor so it stays in view, and the further you drag the less each movement changes it, for fine control of large curves; it never grows past the end of the shorter side. On release it replaces the corner, with nodes spaced along it. The corner node keeps its tags and moves to the arc's midpoint. Where two ways meet at the corner, each gets half of the arc; at a junction, the corner you drag into is rounded. |
| Smooth Curve | `U` | Draw a curved line point by point. Click to add a point the curve passes through smoothly; press and drag to also set the direction (and strength) the curve leaves that point in. The curve is re-smoothed as you go. Double-click or press Enter to finish, click the first point to close it into a ring, Backspace to take back the last point, Esc to cancel. Points snap onto nearby nodes and ways (hold Alt to not snap). |

Esc cancels what you are drawing or deselects. Delete or Backspace removes the selection.

### Tools

Select features, then use the **Tools** menu or the right-click menu. Each action explains in the status bar why it can't run if it doesn't fit the selection.

- **Square** (`Q`) and **Circularize** (`O`) fix corners and round shapes.
- **Reverse Way** (`R`) flips direction (and direction-dependent tags).
- **Join Ways** (`C`), **Split Way** (`P`), **Merge Nodes** (`M`) and **Straighten Way** (`T`) change how ways connect. **Merge Nodes** merges into the node you selected last: it keeps its place and its identity, and the others' tags, ways and relation memberships move to it.
- **Create Junction** (select two or more ways) adds a shared node, spliced into both ways, wherever they cross without already sharing one. Bridges, tunnels and ways on different `layer`s are left alone.
- **Terrace…** cuts a selected closed way with exactly four corners, such as a row of houses, into 2 to 50 equal strips across its shorter direction. The first strip stays the original way; the others are new ways with a copy of its tags, and neighbouring strips share their dividing nodes.
- **Separate Node** (`G`) and **Unjoin Node from Way** pull shared nodes apart; **Extend Way** (`E`) continues a way.
- **Rotate Selection** (hold `⇧⌘`, or `Ctrl+Shift`, and move the pointer; release to apply) and **Scale Selection** (`D`) turn or resize the selected nodes and ways about their centre. Rotate follows the pointer around the centre. For Scale, hold the key and move the pointer, then release it to apply; or tap the key, move the pointer, and click or press Enter. Scale follows its distance from the centre (Shift snaps to 5%). Esc cancels.
- **Extract Point** moves POI tags from a building onto a new node.
- **Copy Tags** and **Paste Tags** (`⇧⌘C`, `⇧⌘V`) copy tags between features.
- **Copy Coordinates** (select a single node or vertex) puts its position on the clipboard as `lat,lon`.
- **Add to Relation…** and **New Relation** manage relation membership. To add a feature to an existing relation, select the feature and choose **Add to Relation…**, then pick the relation; a selected node or way also has these two buttons at the bottom of its **Relations** section in the side panel (shown even when it is in no relation yet). Selecting a relation from the side panel highlights its members and lets you edit their roles and order or remove them; members are added from the feature's side, as above. Right-click a relation in the side panel (or a row in its member list) and choose **Download Missing Members** to fetch members that fall outside the area you downloaded.

Split, Merge, Join and Delete keep relation memberships consistent for you.

Selecting a road also shows a **Lanes** section for editing lane counts and turn lanes, and selecting a junction node shows a **Junction** section for turn restrictions.

### To-do list

To work through a set of features one at a time, select them (on the map, or with **Edit > Find**) and choose **Add to To-do List** from the Tools or right-click menu. A **To-do** section appears in the side panel, above Edit History.

- Click an entry to select it and zoom the map to it.
- When you've finished with a feature, choose **Mark To-do Done** (or click the ✓ on its row). It comes off the list, and the next entry is selected.
- **Done & Next** in the section's header does the same for the selected entry, or starts at the top of the list when none is selected.
- The **+** in the header adds the current selection.

The list is kept for the session and isn't an edit, so it has no undo and doesn't block uploading. Entries for features you created keep pointing at them after you upload. Closing the section hides it; **View > To-do List** brings it back with the list as it was.

## 5. Tags, presets and fields

![A selected building with its preset fields in the side panel](screenshots/readme-02-select-tags.jpg)

Select a feature and the side panel shows it, right under the Layers list: its icon, name and type, then its sections. Select several and the panel says how many ("8 features selected"), lists them, and shows their shared tags. The sections that matter most:

- **Fields:** a form for the feature type. The type is the *preset* that matches the feature's tags (for example "Cafe" or "Residential Road"), and its fields are things like name, opening hours, address and surface. Fill in a field and the right tags are written for you. Fields not shown by default are under **Add field**.
- **Tags:** the raw key/value list. Click **Add tag** to add a row. As you type, keys and values are suggested from the loaded data and the tagging schema; if you enable it in Settings, taginfo suggestions are added too (what you type is then sent to taginfo.openstreetmap.org). Values of free-text keys such as `name` and `addr:*` are never sent.

Presets come from the [iD tagging schema](https://github.com/openstreetmap/id-tagging-schema), so the fields and names match what iD users see, in your chosen language.

To change what a feature is:

- **Edit > Change Feature Type…** (or **Change feature type…** in the Fields section) opens a searchable list of presets. Recently used presets are shown first. Presets you use often (five or more times lately) move ahead of the others, in the list and in search results. Choosing one rewrites the tags for the new type. With several features selected (the button is then above the Selection list), the type is applied to all of them as one undo step, and only types that suit every one of them are listed; **Apply NSI Preset** works on a multiple selection too. A type that would put the feature into a kind of feature you have hidden in the **Map Features** panel (a building type while **Buildings** is hidden, say) is greyed out and cannot be chosen; show that kind there first, so that what is already mapped is visible. The highlight starts on, and the arrow keys stop at, the types you can choose.
- **Edit > Apply NSI Preset…** applies a [Name Suggestion Index](https://nsi.guide/) brand, such as a particular chain, adding the brand's tags in one step. A brand whose tags would put the feature into a hidden kind of feature is greyed out in the same way.
- Tags you type in the Tags table or the Fields section, or paste with **Paste Tags**, are applied as they come. If they put the feature into a kind of feature hidden in **Map Features**, the status bar says which, so you know where it went; show that kind there to see it. **Building** mode says the same when you enter it while **Buildings** is hidden.

Some fields have helpers. The opening hours field has an editor that can convert pasted text from a website ("Monday – Friday: 9 AM – 5 PM") into the OSM format; check the result before applying. Address fields suggest nearby street names.

Several features can be selected at once and their shared tags edited together.

## 6. Check your work

![The Validation section listing errors and warnings](screenshots/readme-04-validator.jpg)

Choose **Tools > Validate**. A **Validation** section appears in the side panel listing problems in the objects you have changed, such as untagged ways, ways that are too short, or crossing features. Each finding is either an **error** or a **warning**; click one to find it on the map.

The list updates as you keep editing, so you can fix problems one after another. Close the section with its Close button.

Some findings have a **Fix** button that resolves them in one step, for example removing a repeated node, trimming stray whitespace from tags, replacing a deprecated tag, closing a nearly closed building, or deleting an unused node. **Fix all** applies every available fix at once. A fix is only offered when it is unambiguous, so a tag is never overwritten with a guess. Each fix is an ordinary edit: it appears in Edit History and **Undo** takes it back.

The check also runs automatically when you open the upload dialog:

- **Errors** block the upload. Fix them first.
- **Warnings** do not block it, but look at them first. The dialog offers **Upload anyway**.

The app also refuses edits as you make them when they would break the OSM API's limits, such as a way with too many nodes.

### Extra validator rules (JOSM MapCSS)

You can add validator rules written in the MapCSS format JOSM uses for its validator. Open **Settings > Validation**, then either type a file path or URL and press **Add**, or press **Get JOSM's rules** to download JOSM's own rule files from its public repository. Each file has a switch, a **Refresh** button (read it again from where it came from) and a **Remove** button. The files are stored in the app's data folder, with the address and time they were fetched.

**Licensing:** JOSM's rules are licensed under the GPL. They are not part of this program and are never included in it; they are downloaded to your computer only when you ask, and their license applies to those files.

Findings from these rules appear in the Validation panel and the upload dialog next to the built-in ones, and only for the objects you changed, the ways that contain a changed node and the relations that contain those. A rule's `throwError` is listed as an error, `throwWarning` and `throwOther` as warnings. **Imported errors do not block the upload** unless you turn on **Imported errors block the upload** in the same page, so a rule file can never keep you from uploading by surprise; built-in errors always block. When a rule has `fixAdd`, `fixRemove` or `fixChangeKey` the finding has a **Fix** button (and **Fix all** includes it); the fix is one undoable edit.

Supported: selectors on `node`, `way`, `relation`, `area` and `*` with tag tests (`=`, `!=`, `=~`, `!~`, `^=`, `$=`, `*=`, `~=`, numeric comparisons, `[?key]`, `[!key]`, regular-expression keys and `eval`), the pseudo-classes `:closed`, `:new`, `:modified`, `:tagged`, `:connection`, `:unconnected`, `:righthandtraffic`, `:clockwise` and `:anticlockwise` (and `:!name` negations), classes (`set .name`, `.name`), `set key=value`, child, parent and descendant selectors with `[role=...]` and `[index=...]` links, `group`, `suggestAlternative`, and `tr`, `concat`, `tag`, `regexp_test` and similar functions. The geometry operators `⧉` (overlaps), `∈`/`⊆`, `⊇`, `⊈` and `⊉` work between nodes, ways and multipolygons (the right-hand part is the rule's subject), as do `areasize()`, `waylength()`, `parent_tag()`, `parent_tags()`, `split()`, `siunit_length()`, `URL_decode()` and `round()`. Rules that use something else (`@import`, `@media`, `:areaStyle`, `:open_end`, `inside()`, `outside()` and `at()` (no country boundary data is bundled), regular expressions with look-around) are skipped, and the rest of the file still works: the file's row in Settings shows how many rules were skipped. `assertMatch` and `assertNoMatch` lines are run as self-tests when a file is loaded, and the row shows how many passed (a test written as `way highway=primary closed` builds a ring).

## 7. Upload

1. Make sure you are [signed in](#1-sign-in) and that the status bar shows the edits you expect.
2. Choose **File > Upload to OSM…** (`⇧⌘U`). It is disabled when there is nothing to upload.
3. Review the list of changes, and fix or acknowledge any validation findings.
4. Write a **changeset comment** that says what you changed and why, and fill in the **source** (for example the imagery you traced from; it is prefilled with the imagery that is visible).
5. Confirm. Progress is shown while the changeset is opened, filled and closed. An upload bigger than the server's changeset limit is sent as several changesets.

If someone else changed an object you edited, the dialog names it and lets you **keep your version** or **use theirs**. Taking theirs drops your change to it and clears the undo history.

To upload only part of your edits, select the objects and choose **File > Upload Selection…**; everything else stays pending. A selected node sends its own change. A way also sends its new, moved and deleted nodes, the other pieces it was split into and the ways joined into it. A relation sends its new members. Whatever the server needs to accept those comes along, so the dialog can list more objects than you selected. A deleted object can't be selected: it goes with the way it was removed from, or with an ordinary upload.

If the app is interrupted during an upload, it warns you the next time you open it so you can check what reached the server.

A dot after a layer's name in the Layers panel marks changes that are not saved to a file yet.

**File > Save** (`⌘S`) writes the layer you are editing, and only that one, including pending edits, back to the `.osm` file you opened it from, as a JOSM-style file that opens here or in JOSM. Each object keeps the `user`, `uid`, `timestamp` and `changeset` it came with, and the file keeps its `<osm>` settings such as `upload="never"`. Uploading from a file marked that way asks for confirmation first. The first save of an opened file keeps the original next to it as `name.osm~`. A layer with no file yet (downloaded data, or a `.pbf`, `.gz` or `.bz2` file) asks where to save.

**File > Save As…** (`⇧⌘S`) saves to a new file, which later saves then use.

Saving does not upload: the edits stay pending. After an upload, save again so the file matches what is on the server.

**File > Revert Changeset…** takes a changeset number or address and makes the edits that undo it, as one undo step you can review before uploading.

## 8. GPS traces, GPX and GeoJSON

These show up as read-only reference layers: you can trace over them but not edit them, and they are never uploaded. They draw above imagery and below your OSM data.

### Public GPS traces from OSM

**File > Download GPS Traces** downloads the public GPS points in the area around your downloaded data (or the visible map if you have not downloaded any). It works without signing in.

- Zoom in if the app says the area is too large.
- Downloads fetch up to about 50,000 points and can take a minute, because the server is slow. If the limit is reached the app says so; zoom in to see the rest.
- The layer's style controls let you colour by **Speed**, **Direction** or **Age**, choose a single colour, line width, how old a trace may be, and the speed scale (walking, cycling, town, highway). **Reset Trace Style** restores the defaults.

Speed and direction colouring are a useful way to see which way roads are used, and to find roads that have moved or are missing.

### Local GPX files

Use **File > Open…** and pick a `.gpx` file, or drop it on the window. Tracks, routes and waypoints are drawn as a reference layer, styled like GPS traces and coloured by speed, direction or age when the file has timestamps. Hover a feature to see what it is.

### Local GeoJSON files

Open a `.geojson` or `.json` file the same way to trace over points, lines and polygons from another dataset. The coordinates must be longitude and latitude in degrees (WGS84); projected data is rejected with an error. A file with nothing to draw is also reported.

If a file can't be read, a message appears in the status bar and any other files you opened still load. **View > Zoom to Data** and **Zoom to Selection** help you find a layer you just opened.

## 9. Shortcuts, undo and saving

- **Undo / Redo** (`⌘Z` / `⇧⌘Z`) work for every edit, and the **Edit History** section in the side panel lists them. Undo and redo select the features they changed.
- Every shortcut can be changed in **Settings > Keyboard Shortcuts**. Changes and resets apply immediately; text inputs keep their standard editing shortcuts (Backspace, Select All, Copy and Paste). The single-letter map shortcuts only work while the map has focus.
- Navigation: scroll or pinch to zoom, drag to pan (or hold Space and left-drag), arrow keys to pan, `+` and `-` to zoom, and `⌘0` / `⌘J` for Zoom to Data / Selection. Right-click without dragging opens the context menu, which also has Zoom to Selection.
- To see one layer, choose **Zoom to layer** from its menu in the Layers panel (right-click it, or use the "⋯" button), or **View > Zoom to Active Layer** for the layer being edited. Data, GPX and GeoJSON, photo, notes and PMTiles layers have it; imagery has no fixed extent.
- **View > Previous View** (`⌘[`) goes back to where the map was before the last jump (Zoom to Data, Selection or a layer, Go to Place and the like). Panning and scrolling by hand are not steps of their own. **Next View** (`⌘]`) goes forward again, until the next jump.
- With the JOSM-like keymap (**Settings > Keyboard Shortcuts**) the views are on JOSM's keys: `1` data, `2` active layer, `3` selection, `8` previous, `9` next.
- **View > Go to Place…** (`⌘L`, Ctrl-L elsewhere) jumps to a place by name instead of panning there: type a town, street or address and press Enter, then pick one of the results. Coordinates and map links (`40.44, -79.98`, an openstreetmap.org URL) go straight there. Nothing is sent while you type; the text goes to the place search service in **Settings > Editing** (Nominatim by default) only on Enter. Edit > Find searches the loaded data instead.
- The app warns on quit if you have unsaved changes. If it was closed abnormally, it offers to restore your work when next started.
- **Settings > Language** switches between English and German. For one run only, start with `--language de`.
- **Updates:** the app looks for a newer release once at startup and says so in the status bar (turn that off in **Settings > Appearance > Updates**). **Check for Updates…** (the app menu on macOS, **Help** elsewhere) shows the answer and offers **Install and Restart**: it downloads the release, checks its SHA-256 against the release's `SHA256SUMS`, replaces the installed app and restarts. Installing is refused while any layer has unsaved edits, and when the install location is not writable (a system package, an app owned by root); download the release by hand then.

## 10. Other servers

osm-gpui edits OpenStreetMap by default, but it works with any server that runs the OSM software. Choose one under **Settings > Account > Server**. To use another server for one run only, start the app with `--api-server`, followed by `primary`, `dev`, `ogf`, `ohm` or a server address. The setting applies to downloads, uploads, notes, traces and sign-in.

Each server has its own accounts and its own data. You sign in to each one separately, and the app remembers each login. Never copy data from one server into another: object ids clash, and the licences and purposes differ. Off the primary server, the status bar and window title show the server's address, so you can always see where your edits will go. The app also helps keep data apart:

- A download never merges into a layer that was downloaded from a different server; it gets a layer of its own instead.
- Downloaded layers are named after their server: "OSM data", "OGF data" or "OHM data".
- When the app offers to restore autosaved work that came from a different server than the one now in use, it says so.

### Dev / testing

`master.apis.dev.openstreetmap.org` is OpenStreetMap's test server. It's a safe place to practise editing and uploading: nothing you do there reaches the real map. It needs its own account, created on that site.

### OpenGeofiction

[OpenGeofiction](https://opengeofiction.net) (`opengeofiction.net`) is a shared fictional world, mapped with the OSM software. On OpenGeofiction the map starts with its own OpenGeofiction Carto, and the **Imagery** menu lists its Carto, Topo and CyclOGF maps.

### OpenHistoricalMap

[OpenHistoricalMap](https://www.openhistoricalmap.org) (`www.openhistoricalmap.org`) maps the world's history with the OSM software. Its data is released under CC0, so OpenStreetMap data must not be copied into it.

- **Sign in before downloading.** OpenHistoricalMap only answers downloads from signed-in users. A download made while signed out fails with a message saying so.
- **Background:** it publishes no raster map tiles, so OpenStreetMap Carto stays the default background.
- **Dates:** OpenHistoricalMap features carry the dates they existed. `start_date` and `end_date` hold plain dates (`1850`, `1850-06`, `1850-06-30`). `start_date:edtf` and `end_date:edtf` hold [EDTF](https://www.loc.gov/standards/datetime/) dates, which can say that a date is uncertain (`1850?`), approximate (`~1850`), partly unknown (`18XX`) or a range (`1850/1860`).
- **Seeing one period:** turn on **Settings > Editing > Filter features by date**. A **Dates** row then appears at the top of each layer's **Map Features** (fold them out with the arrow on the layer's row), and the range you set applies to that layer only. Click it and enter a range, such as 1880 to 1890, or leave one end empty for no limit. Dated features are shown only if they might have existed during that range. An uncertain date counts as its widest span, so a feature is hidden only when it certainly didn't exist then. Features with no dates are always shown. Click **×** on the row to show every date again.
- **Editing dates:** the fields pane has date fields for **Start Date** and **End Date**, and for their EDTF forms, **Start Date (EDTF)** and **End Date (EDTF)**. Each has a calendar button, which opens at the first day the current value could mean (`181X` opens at January 1810). You can also type an EDTF value directly.

### Custom

Enter the address of any other server that runs the OSM software, such as one you host yourself. To sign in there, register an OAuth 2 application on that server, and leave **Confidential application?** unchecked. The app signs in through your browser, and the answer comes back to `http://127.0.0.1:<port>/callback` on a random port, so the application's redirect URI must allow that. Then enter the application's client ID under **Settings > Account > OAuth Client ID**.

## 11. Live sessions

A live session lets others watch you map in real time, for mapathons and teaching: your pointer, your view, your unsaved edits, chat and sketches on the map. Anyone with the link can watch in a web browser, and other mappers can join from osm-gpui and are seen the same way. Everything shared is only a drawing: other people's edits never enter your data, and nothing is uploaded by the session.

- **Start:** **File > Live Session > Start Live Session**. The link is copied; share it. A **Live** panel opens over the map. Sessions are private: the link carries a passcode (after `#p=`), so only people you give it to can get in.
- **Join:** **File > Live Session > Join Live Session…** and paste the link (one already on the clipboard is filled in). Or click **Join in my editor** on the session's web page; that sends a Remote Control request (see above), which asks you before joining. A link without its passcode makes the panel ask for it.
- **Coming back:** the app remembers each session you have been in for a few days, so joining it again, even after quitting, makes you the same person to the others (your name and colour, not a newcomer beside an offline copy of you), and host again if you started it. With nothing on the clipboard, the Join dialog offers the session you were last in.
- **Host controls:** the host (whoever started it, and anyone they make host) has a gear button in the panel's title bar: **Lock** stops anyone new joining (people who have been in can come back), **Clear all sketches** takes everyone's sketches and pins off the map, and by each person **Make host**, **Remove** (they can rejoin) and **Ban** (press twice; gone for good, with everything they shared). The starter can take another host's controls away. The panel also shows the passcode (click the eye to reveal it) with a button to copy it alone, for reading out or sending apart from the link. It is set when the session starts and never changes.
- **Leaving as host:** with others still here, the close button offers to make one of them host and leave, so the session carries on without you, or to end it for everyone. On your own, it asks whether to end it or to leave it open for a day, to come back to.
- **The panel:** a list of who is here, you first, with the app each uses and how many unsaved changes each mapper has (click a name to follow their view; click again to stop; click your own to change your name or colour), **Draw** and **Arrow** to sketch on the map (drag on the map while one is on), **Pin** to drop a marker (click the map, type a label if you like, then press Enter or **Place**), **Erase** to take one of your own sketches or pins off the map by clicking it (a host can remove anyone's, and photos too), the bin to clear all of yours, and chat. Someone sharing their phone's location from the web page has a map button by their name that shows where they are. **Copy link** and leave are in its title bar.
- **On the map:** the **Live session** layer shows the others' unsaved edits in their colour (new: solid, changed: dashed, deleted: red dashed), their pointers with names, sketches, the live location of anyone sharing it (a dot in their colour, with a ring as wide as its accuracy), and photos people post from the web page on their phone (a thumbnail in their colour; click one to see it full size, with who took it and its caption in the status bar). Photos are kept for a week. Hide it like any layer.
- What others see of you: your name (your OpenStreetMap name if you are signed in), pointer, view, selection and the objects you have changed and not yet uploaded (the first 20,000 of them; the panel says when you have more). When you upload, the session is told the changeset number.
