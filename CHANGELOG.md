# Changelog

Release notes for osm-gpui. The section whose heading matches the pushed tag
(`## X.Y.Z`) is used as the body of the GitHub Release.

Each release's section is written just before tagging, with one line per
change and a link to its pull request. Feature pull requests do not edit this
file.

## 0.24.0

### Collaboration

- Live sessions let others watch your pointer, unuploaded edits, chat and sketches in real time, from a browser, osm-gpui or JOSM. ([#654](https://github.com/iandees/osm-gpui/pull/654))

### Map

- Zoom to a single layer, step back and forth with Previous and Next View, and zoom to the selection from the map's right-click menu; the JOSM-like keymap puts the views on JOSM's number keys (choose it again in Settings to get them). ([#670](https://github.com/iandees/osm-gpui/pull/670))
- The built-in overlays are listed in Settings, and you can replace one with your own version. ([#652](https://github.com/iandees/osm-gpui/pull/652))

### Editing

- Upload only the selected changes, and what they depend on, with File > Upload Selection. ([#669](https://github.com/iandees/osm-gpui/pull/669))
- Move features between layers with Edit > Cut and File > New OSM Layer. ([#658](https://github.com/iandees/osm-gpui/pull/658))
- Apply a preset to several selected features at once. ([#666](https://github.com/iandees/osm-gpui/pull/666))
- Merge Nodes keeps the last selected node. ([#667](https://github.com/iandees/osm-gpui/pull/667))
- Copy the selected node's coordinates as `lat,lon`. ([#668](https://github.com/iandees/osm-gpui/pull/668))
- Adding a tag with a blank value no longer overwrites the existing value. ([#665](https://github.com/iandees/osm-gpui/pull/665))
- Object history changes are easier to read and more complete, and Show Object History is now Control+H. ([#657](https://github.com/iandees/osm-gpui/pull/657))

### Files

- Opened `.osm` files can be saved back with File > Save and Save As, which replace File > Export. ([#656](https://github.com/iandees/osm-gpui/pull/656))

### Development

- Dependency updates (wasmtime 52, quick-xml 0.43, pollster 1.0), one fewer build warning on macOS, and wasmtime crates now updated together. ([#650](https://github.com/iandees/osm-gpui/pull/650), [#651](https://github.com/iandees/osm-gpui/pull/651), [#655](https://github.com/iandees/osm-gpui/pull/655), [#659](https://github.com/iandees/osm-gpui/pull/659), [#662](https://github.com/iandees/osm-gpui/pull/662), [#663](https://github.com/iandees/osm-gpui/pull/663), [#649](https://github.com/iandees/osm-gpui/pull/649), [#664](https://github.com/iandees/osm-gpui/pull/664))

## 0.23.0

### Map

- Tilt the map and see buildings extruded in 3D, drawn on the GPU, and push and pull a building's walls on the tilted map. ([#636](https://github.com/iandees/osm-gpui/pull/636))
- An on-map camera control tilts and turns the map. ([#640](https://github.com/iandees/osm-gpui/pull/640))
- On the tilted map, street names lie along roads, labels and casings are sized by their local zoom, and partly downloaded areas are hatched in perspective. ([#644](https://github.com/iandees/osm-gpui/pull/644))
- Auto-download fetches only the near part of a tilted map instead of its whole footprint. ([#643](https://github.com/iandees/osm-gpui/pull/643))
- Editing a building on the tilted map re-meshes only the chunks it touches. ([#642](https://github.com/iandees/osm-gpui/pull/642))

### Editing

- Click or right-click a parking bay or cycle lane on the map to choose it and edit its type. ([#638](https://github.com/iandees/osm-gpui/pull/638))
- Walls of multipolygon buildings, courtyard walls included, can be pushed and pulled on the tilted map. ([#645](https://github.com/iandees/osm-gpui/pull/645))
- A tilted building's face handles are arrows along the way each face moves, and a hovered face is tinted and shows its axis. ([#647](https://github.com/iandees/osm-gpui/pull/647))

### Development

- Scripted runs ignore the person's own mouse and keyboard so stray input can't make scripts fail at random ([#641](https://github.com/iandees/osm-gpui/pull/641))
- The dev profile keeps only line tables for debug info to shrink the target dir. ([#639](https://github.com/iandees/osm-gpui/pull/639))

## 0.22.0

### Editing

- Click or right-click a lane on the map to choose it and edit its attributes, and add or remove a specific lane from the lane right-click menu. ([#623](https://github.com/iandees/osm-gpui/pull/623), [#634](https://github.com/iandees/osm-gpui/pull/634))
- A quick lane rendering toggle (`⇧⌘L`) and a road surface opacity slider makes it easier to see imagery while editing lanes. ([#631](https://github.com/iandees/osm-gpui/pull/631))
- Deleting features, or cutting a piece out of a way with Delete Way Segment, asks for confirmation when it takes them out of relations. ([#624](https://github.com/iandees/osm-gpui/pull/624), [#630](https://github.com/iandees/osm-gpui/pull/630))
- The selection shows who last edited selected objects. ([#633](https://github.com/iandees/osm-gpui/pull/633))
- Import JOSM tagging preset files. ([#610](https://github.com/iandees/osm-gpui/pull/610))
- The address field is laid out on a compact grid in postal order, and a field's regional variant is chosen by the feature's country. ([#617](https://github.com/iandees/osm-gpui/pull/617), [#581](https://github.com/iandees/osm-gpui/pull/581))
- Three-state checkbox fields, clearable radios and select boxes for radios with three or more options. ([#584](https://github.com/iandees/osm-gpui/pull/584), [#585](https://github.com/iandees/osm-gpui/pull/585))
- The multi-selection list shows each feature's name, and the multi-value tag placeholder is translated and shows when a key is set on only some selected features. ([#612](https://github.com/iandees/osm-gpui/pull/612), [#606](https://github.com/iandees/osm-gpui/pull/606))
- The new Add Tag row scrolls into view with its suggestions anchored. ([#614](https://github.com/iandees/osm-gpui/pull/614))
- Validation findings are grouped by rule and name every object, and JOSM MapCSS validators match JOSM on area ways, negated regex-key tests and `tag_regex`, and support more functions and the geometry set operators. ([#576](https://github.com/iandees/osm-gpui/pull/576), [#615](https://github.com/iandees/osm-gpui/pull/615), [#622](https://github.com/iandees/osm-gpui/pull/622))

### Map

- Parking lanes are drawn on the map, kept back from junctions, and the old `parking:lane` keys are read. ([#607](https://github.com/iandees/osm-gpui/pull/607), [#627](https://github.com/iandees/osm-gpui/pull/627))
- A Left-Hand Traffic setting flips the lanes drawn on the map and in the Lanes panel. ([#629](https://github.com/iandees/osm-gpui/pull/629))
- A scale bar on the map. ([#556](https://github.com/iandees/osm-gpui/pull/556))
- Each OSM layer has its own feature filters, folded out under its Layers row, and the Map Features and Selection bands are gone. Hidden feature types are greyed out, skipped in the pickers, and a warning appears when other paths put a feature in a hidden filter. ([#625](https://github.com/iandees/osm-gpui/pull/625), [#618](https://github.com/iandees/osm-gpui/pull/618), [#621](https://github.com/iandees/osm-gpui/pull/621))

### Interface

- Offer iD-like and JOSM-like keymap presets. ([#555](https://github.com/iandees/osm-gpui/pull/555))
- Yes/no settings can be toggled from the command palette. ([#626](https://github.com/iandees/osm-gpui/pull/626))
- Open a tag's OSM wiki page opens from the command palette. ([#602](https://github.com/iandees/osm-gpui/pull/602))
- Colon-separated keys like `ref:xyz` work in Find and the command palette. ([#601](https://github.com/iandees/osm-gpui/pull/601))
- The map context menu is grouped into blocks and the generic More overflow is replaced with named submenus. ([#608](https://github.com/iandees/osm-gpui/pull/608), [#605](https://github.com/iandees/osm-gpui/pull/605))
- The side panel is tighter: Fields and Tags share one compact grid, section headers are 24px, the Selection header collapses with a chevron, text-field buttons sit inside the input frame, and Layers rows get a hover ⋯ actions button with tooltips. ([#572](https://github.com/iandees/osm-gpui/pull/572), [#583](https://github.com/iandees/osm-gpui/pull/583), [#586](https://github.com/iandees/osm-gpui/pull/586), [#573](https://github.com/iandees/osm-gpui/pull/573), [#575](https://github.com/iandees/osm-gpui/pull/575), [#635](https://github.com/iandees/osm-gpui/pull/635))
- The status bar shows mode hints and an upload button, the welcome card has a Go to Place button, and menu shortcuts are right-aligned with ellipses on dialog items. ([#579](https://github.com/iandees/osm-gpui/pull/579), [#571](https://github.com/iandees/osm-gpui/pull/571), [#557](https://github.com/iandees/osm-gpui/pull/557))
- Dialogs use three standard widths and share one safe-default rule for confirmations, and UI strings have consistent capitalisation and wording. ([#577](https://github.com/iandees/osm-gpui/pull/577), [#613](https://github.com/iandees/osm-gpui/pull/613), [#603](https://github.com/iandees/osm-gpui/pull/603))
- Toggle Debug Overlay appears in the View menu only in debug builds, and the Settings sidebar has icons. ([#620](https://github.com/iandees/osm-gpui/pull/620), [#554](https://github.com/iandees/osm-gpui/pull/554))
- The `--background` flag keeps scripted runs from stealing focus. ([#632](https://github.com/iandees/osm-gpui/pull/632))

### Fixes

- The sign-in token is loaded from the keychain for reads on every server. ([#523](https://github.com/iandees/osm-gpui/pull/523))

### Documentation

- The user guide covers per-layer Map Features and the slimmer selection panel. ([#628](https://github.com/iandees/osm-gpui/pull/628))

### Development

- Dependency bumps (wit-bindgen 0.64, wasmtime 51, ureq 3.6.0) and refactors of the longest UI functions, dialog boilerplate and shared style helpers. ([#599](https://github.com/iandees/osm-gpui/pull/599), [#589](https://github.com/iandees/osm-gpui/pull/589), [#588](https://github.com/iandees/osm-gpui/pull/588), [#609](https://github.com/iandees/osm-gpui/pull/609), [#616](https://github.com/iandees/osm-gpui/pull/616), [#611](https://github.com/iandees/osm-gpui/pull/611), [#582](https://github.com/iandees/osm-gpui/pull/582), [#604](https://github.com/iandees/osm-gpui/pull/604), [#574](https://github.com/iandees/osm-gpui/pull/574), [#578](https://github.com/iandees/osm-gpui/pull/578), [#587](https://github.com/iandees/osm-gpui/pull/587))

## 0.21.0

### Editing

- Fillet Corner (`F`) rounds a way's sharp corner into a circular arc by dragging it inward, and Smooth Curve (`U`) draws curved ways pen-tool style. ([#514](https://github.com/iandees/osm-gpui/pull/514))
- Fillet Corner rounds a selected run of nodes as one bend. ([#515](https://github.com/iandees/osm-gpui/pull/515))
- The preset row at the top of the selection (icon and name) opens the preset picker when clicked, replacing the small pencil button. ([#519](https://github.com/iandees/osm-gpui/pull/519))
- A selected node or way's Relations section has Add to Relation… and New Relation buttons, and a selected relation's Members section says how to add members. ([#521](https://github.com/iandees/osm-gpui/pull/521))
- The side panel's undo history is now titled Edit History, so it isn't mistaken for an object's history. ([#517](https://github.com/iandees/osm-gpui/pull/517))
- Map overlays (View > Overlay) for street lighting, sidewalks and surface colour each feature by its answer and let you set it from a quick-answer popup. ([#511](https://github.com/iandees/osm-gpui/pull/511))
- File > Download Object… (`⇧⌘O`) downloads nodes, ways and relations by id or openstreetmap.org address. ([#509](https://github.com/iandees/osm-gpui/pull/509))
- Discardable tags (`tiger:*` leftovers, `created_by`, `KSJ2:*` and others) are dropped from objects at upload, as iD and JOSM do. ([#506](https://github.com/iandees/osm-gpui/pull/506))

### Map

- Map Features in the side panel hides groups of features (points, buildings, paths, water and more) from the map, with editable built-in filters and custom MapCSS filters. ([#507](https://github.com/iandees/osm-gpui/pull/507))
- Large areas are filled with a band inside their edges, as iD does, instead of washing the whole view in one colour. ([#512](https://github.com/iandees/osm-gpui/pull/512))
- View > Go to Place… (`⌘L`) searches for a place and moves the map there. ([#520](https://github.com/iandees/osm-gpui/pull/520))

### Imagery

- Custom Imagery accepts WMS addresses in the JOSM/iD form (`{proj}`, `{bbox}`, `{width}`, `{height}`), and the imagery list now includes WMS sources that offer Web Mercator. ([#518](https://github.com/iandees/osm-gpui/pull/518))

### OpenHistoricalMap

- An optional date range filter (Settings > Editing > Filter features by date) shows only features that may have existed during the range, reading `start_date`/`end_date` and EDTF dates. ([#513](https://github.com/iandees/osm-gpui/pull/513))
- Downloads sign in after a restart instead of failing with 403, download layers are named after their server, and raceways get their own colour. ([#513](https://github.com/iandees/osm-gpui/pull/513))

### Fixes

- POI icons, labels and turn restriction markers follow Map Features filters and layer order. ([#508](https://github.com/iandees/osm-gpui/pull/508))
- Searching places from the command palette no longer stays on "Searching places…" after Enter. ([#520](https://github.com/iandees/osm-gpui/pull/520))

### Documentation

- The README and user guide have screenshots made from real OSM data. ([#505](https://github.com/iandees/osm-gpui/pull/505))

## 0.20.0

### Editing

- A selected way shows its direction with triangle handles at segment midpoints. ([#489](https://github.com/iandees/osm-gpui/pull/489))
- The preset picker suggests the vertex presets a node's ways expect, using the bundled iD tagging schema 7.3.0. ([#491](https://github.com/iandees/osm-gpui/pull/491))
- Frequently used presets are boosted in the preset picker. ([#497](https://github.com/iandees/osm-gpui/pull/497))

### Map

- Stop signs, cameras and other nodes that face a direction draw a direction wedge. ([#490](https://github.com/iandees/osm-gpui/pull/490))
- Road lane drawing is more accurate: lane test cases and the fixes they found, tiny spaces between roads paved, turn lanes centred on two-way roads, and dashes and turn arrows painted at their real lengths. ([#488](https://github.com/iandees/osm-gpui/pull/488), [#495](https://github.com/iandees/osm-gpui/pull/495), [#503](https://github.com/iandees/osm-gpui/pull/503))
- Bike lanes, cycle tracks, bus lanes and HOV lanes are drawn on the map. ([#498](https://github.com/iandees/osm-gpui/pull/498))
- Sidewalks, footways, paths and crossings are drawn at real widths. ([#502](https://github.com/iandees/osm-gpui/pull/502))

### Interface

- OpenGeofiction is available as a server, with its sign-in and map layers. ([#485](https://github.com/iandees/osm-gpui/pull/485))
- OpenHistoricalMap is available as a server, with its sign-in. ([#492](https://github.com/iandees/osm-gpui/pull/492))
- The command palette also finds presets, tag queries, coordinates and places. ([#499](https://github.com/iandees/osm-gpui/pull/499))
- Verbose settings page descriptions are shorter. ([#501](https://github.com/iandees/osm-gpui/pull/501))

### Fixes

- gpui's test-support is no longer shipped, which had made every window redraw after every effect flush. ([#496](https://github.com/iandees/osm-gpui/pull/496))

### Development

- Removed `package.homepage`, which duplicated `package.repository`. ([#500](https://github.com/iandees/osm-gpui/pull/500))

## 0.19.0

### Editing

- JOSM-style MapCSS validator rules can be loaded from a file, a URL, or "Get JOSM's rules" on the new Settings > Validation page. ([#465](https://github.com/iandees/osm-gpui/pull/465))

### Map

- Roads with lane tags can be drawn at metric widths with lane markings, turn arrows and junction geometry when zoomed in, behind the new Show road lanes setting. ([#480](https://github.com/iandees/osm-gpui/pull/480))

### Inspector

- Colour fields have a swatch button that opens a colour picker. ([#464](https://github.com/iandees/osm-gpui/pull/464))
- Tag key and value suggestions come from watmildon's curated osm-tag-trie data, which leaves out deprecated, discardable, import and identifier keys. ([#482](https://github.com/iandees/osm-gpui/pull/482))

### Interface

- A JOSM-compatible Remote Control listener on 127.0.0.1:8111 lets "Edit in JOSM" buttons on openstreetmap.org, Osmose, MapRoulette and the Tasking Manager open in this app. It is off by default (Settings > Editing). ([#462](https://github.com/iandees/osm-gpui/pull/462))
- The rest of the Remote Control protocol is supported (import, open_file, load_data, imagery, add_node, add_way, addtags and more), and requests that go beyond downloading, moving the map or selecting ask for consent first. ([#478](https://github.com/iandees/osm-gpui/pull/478))
- `.osm.pbf`, `.osm.bz2` and `.osm.gz` files open in the background with progress, Cancel and a node limit. ([#463](https://github.com/iandees/osm-gpui/pull/463))

### Fixes

- Panning with tile layers no longer stutters, and memory no longer grows without bound as tiles and photos leave the screen. ([#479](https://github.com/iandees/osm-gpui/pull/479))
- Large OSM files load with much less memory and build their map layer faster. ([#467](https://github.com/iandees/osm-gpui/pull/467))

### Development

- Release builds use a tuned `dist` profile (fat LTO, one codegen unit, stripped) for a smaller, faster binary. ([#481](https://github.com/iandees/osm-gpui/pull/481))

### Dependencies

- Dependencies are updated. ([#483](https://github.com/iandees/osm-gpui/pull/483)), ([#484](https://github.com/iandees/osm-gpui/pull/484))

## 0.18.0

### Editing

- Circle mode makes a way into a circle. ([#443](https://github.com/iandees/osm-gpui/pull/443))
- Create Junction action. ([#444](https://github.com/iandees/osm-gpui/pull/444))
- Terrace action cuts a four-cornered way into equal strips. ([#446](https://github.com/iandees/osm-gpui/pull/446))
- Download Missing Members is in the relation right-click menu. ([#445](https://github.com/iandees/osm-gpui/pull/445))
- Changing a feature's type removes the old preset's tags, as iD does. ([#439](https://github.com/iandees/osm-gpui/pull/439))
- Pasting lane tags no longer deletes the target's oneway, cycleway and parking tags. ([#437](https://github.com/iandees/osm-gpui/pull/437))
- The first Add click on an existing node starts the way from that node instead of splicing a duplicate node on top of it. ([#435](https://github.com/iandees/osm-gpui/pull/435))
- Add, Building and Extrude no longer create zero-length or coincident-node ways, and way edits refuse consecutive duplicate nodes. ([#436](https://github.com/iandees/osm-gpui/pull/436)), ([#441](https://github.com/iandees/osm-gpui/pull/441))
- Tags, roles and changeset tags have XML-illegal control characters stripped, never written, and flagged by the validator. ([#438](https://github.com/iandees/osm-gpui/pull/438))
- New-object placeholder ids are unique across all OSM layers, and an upload that edits the same server object in two layers is refused. ([#442](https://github.com/iandees/osm-gpui/pull/442))

### Inspector

- Alt-A adds a tag, Tab moves from key to value, and adding an existing key edits its current value. ([#448](https://github.com/iandees/osm-gpui/pull/448))
- URL fields open in the browser, date fields have a calendar picker, and phone numbers are formatted. ([#447](https://github.com/iandees/osm-gpui/pull/447))
- The Add field list filters as you type, and a newly added text field takes focus. ([#452](https://github.com/iandees/osm-gpui/pull/452))

### Interface

- A Cmd/Ctrl-Shift-P command palette fuzzy-searches every menu command and mode. ([#449](https://github.com/iandees/osm-gpui/pull/449))
- Bing aerial imagery is added through the AerialOSM metadata API. ([#434](https://github.com/iandees/osm-gpui/pull/434))

### Extensions

- A 3D building viewer and editor extension with imagery, on extension API 0.5. ([#433](https://github.com/iandees/osm-gpui/pull/433))
- Extension edits reject invalid relation members, over-long or empty tags, and colliding handles. ([#440](https://github.com/iandees/osm-gpui/pull/440))

### Fixes

- Panning no longer stutters: the extension viewport timer storm is gone and download merging runs off the UI thread. ([#432](https://github.com/iandees/osm-gpui/pull/432))

### Dependencies

- Direct dependencies are updated to their latest versions, and the local xattr patch is dropped by returning to wasmtime 50 and libc 0.2.186. ([#459](https://github.com/iandees/osm-gpui/pull/459)), ([#460](https://github.com/iandees/osm-gpui/pull/460))

## 0.17.0

### Editing

- Midpoint handles move with a way while it is being dragged, and show on the hovered way, not just the selected one. ([#407](https://github.com/iandees/osm-gpui/pull/407)), ([#409](https://github.com/iandees/osm-gpui/pull/409))
- Join joins all selected overlapping closed ways into one, not just two. ([#408](https://github.com/iandees/osm-gpui/pull/408))
- Way snapping also pulls onto nearby vertices of the snapped segment. ([#412](https://github.com/iandees/osm-gpui/pull/412))
- In Add mode, drawing continues after connecting to an existing node, unless the way closes. ([#410](https://github.com/iandees/osm-gpui/pull/410))
- Improve Way moves to W to match JOSM, and rotating is done by holding Cmd/Ctrl+Shift. ([#414](https://github.com/iandees/osm-gpui/pull/414))
- In Extrude mode, a click picks the way under the cursor when nothing is selected. ([#419](https://github.com/iandees/osm-gpui/pull/419))
- Photo and scanned-map overlays can be stretched to fit the map with four corner handles. ([#417](https://github.com/iandees/osm-gpui/pull/417))
- The Upload shortcut does nothing when there are no changes to upload. ([#426](https://github.com/iandees/osm-gpui/pull/426))
- Dragging nodes draws only the ways through them in full, so the rest of the map keeps its level of detail. ([#420](https://github.com/iandees/osm-gpui/pull/420))

### Photos

- The photo viewer docks above the map with 360 look-around and arrows to neighbouring photos. ([#428](https://github.com/iandees/osm-gpui/pull/428))
- Side-panel photos fit the sidebar; the wheel zooms them and a drag pans them. ([#429](https://github.com/iandees/osm-gpui/pull/429))
- The photo viewer's close button is visible, and clicking outside the photo closes it. ([#427](https://github.com/iandees/osm-gpui/pull/427))

### Inspector

- Tag keys and values have a right-click menu with Find, OSM wiki and taginfo entries. ([#416](https://github.com/iandees/osm-gpui/pull/416))
- Tag keys and values are suggested from a bundled taginfo snapshot instead of asking taginfo. ([#421](https://github.com/iandees/osm-gpui/pull/421))
- Preset field dropdowns show option icons and descriptions. ([#411](https://github.com/iandees/osm-gpui/pull/411))
- The Junction and Lanes sections start closed until opened. ([#415](https://github.com/iandees/osm-gpui/pull/415))

### Interface

- Check for Updates installs new versions in place from GitHub releases. ([#425](https://github.com/iandees/osm-gpui/pull/425))
- The keyboard shortcuts page in Settings has a filter box. ([#424](https://github.com/iandees/osm-gpui/pull/424))
- Menus show bare-letter mode and action shortcuts. ([#423](https://github.com/iandees/osm-gpui/pull/423))
- Imagery API keys are fetched from a JOSM-style key server, and Azure Maps imagery is added along with the editorapikey worker. ([#418](https://github.com/iandees/osm-gpui/pull/418))

### Fixes

- Recent-comment rows in the upload dialog no longer shrink, so the list scrolls. ([#413](https://github.com/iandees/osm-gpui/pull/413))

## 0.16.0

### Editing

- Selected ways show a handle at the middle of each segment; dragging one adds a vertex there, and it snaps onto other nodes and ways like any dragged vertex. ([#403](https://github.com/iandees/osm-gpui/pull/403))
- In Improve Way mode, holding Shift locks the node being improved and keeps another way from being picked. Deleting the nearest node moves from Shift-click to Cmd/Ctrl+Alt-click. ([#404](https://github.com/iandees/osm-gpui/pull/404))
- Settings > Editing > Download data automatically fetches the visible area once the map settles at zoom 16 or more. It is off by default. It downloads a fixed grid of small tiles, only the ones not already loaded, so panning never fetches the same ground twice, and it does nothing while the window shows more than 36 tiles. ([#382](https://github.com/iandees/osm-gpui/pull/382)), ([#406](https://github.com/iandees/osm-gpui/pull/406))

### Interface

- The Layers list now matches the map's drawing order (top of the list is on top), and new layers are placed by kind. ([#401](https://github.com/iandees/osm-gpui/pull/401))
- Custom imagery sources are added and edited in one shared dialog, and the Settings rows are a compact one-line summary. ([#402](https://github.com/iandees/osm-gpui/pull/402))
- The selection highlight takes its colour from the theme. ([#395](https://github.com/iandees/osm-gpui/pull/395))

### Map style

- MapCSS zoom selectors now apply to node styles. ([#380](https://github.com/iandees/osm-gpui/pull/380))
- MapCSS `direction-style` (`arrow`, `chevron` or `none`) and `direction-spacing` control one-way marks. ([#381](https://github.com/iandees/osm-gpui/pull/381))
- Street names sit evenly off every road class. ([#397](https://github.com/iandees/osm-gpui/pull/397))
- Point and area labels switch to the cheaper backing halo at 20 labels instead of 40, which lowers label paint time. ([#400](https://github.com/iandees/osm-gpui/pull/400))

### Fixes

- Changing app shortcuts no longer clears text-input editing and other component shortcuts. ([#378](https://github.com/iandees/osm-gpui/pull/378))
- Scrolling a field dropdown list no longer also scrolls the inspector behind it. ([#379](https://github.com/iandees/osm-gpui/pull/379))

## 0.15.0

### Extensions

- Extensions: sandboxed WebAssembly add-ons with menu commands, map markers and side-panel sections. Settings > Extensions installs, updates, turns off and uninstalls them from the extension index, holds each one's own settings, and Install Dev Extension… builds one from a folder. ([#370](https://github.com/iandees/osm-gpui/pull/370)), ([#375](https://github.com/iandees/osm-gpui/pull/375))
- Extension commands appear in the app's own menus next to items of the same kind (overlays in View, imagery in Imagery, data in File, tools in Tools), with checkmarks for things that are on or off. ([#375](https://github.com/iandees/osm-gpui/pull/375))
- A MapRoulette extension shows tasks on the map with their instructions, loads their data and marks them done. ([#370](https://github.com/iandees/osm-gpui/pull/370))
- Mapillary, Fotoshi and Panoramax photos are now extensions instead of being built in: install them from Settings > Extensions and turn them on in the View menu. A saved Mapillary token or Fotoshi API key has to be entered again in the extension's settings. ([#372](https://github.com/iandees/osm-gpui/pull/372))
- Extensions built against an older extension API keep working, and the guide for writing extensions is in docs/extensions.md. ([#370](https://github.com/iandees/osm-gpui/pull/370)), ([#372](https://github.com/iandees/osm-gpui/pull/372))

### Interface

- Settings opens inside the main window instead of as a second window. ([#374](https://github.com/iandees/osm-gpui/pull/374))

### Editing

- A to-do list: add selected features, then visit them one at a time and mark them done. ([#371](https://github.com/iandees/osm-gpui/pull/371))
- Scale Selection (`D`) resizes the selection about its centre, and Rotate (`W`) and Scale also work while their key is held. ([#361](https://github.com/iandees/osm-gpui/pull/361))
- The Lanes editor handles per-lane access tags, shared centre lanes, contraflow cycling, parking lanes and left-hand traffic, and lanes can be reordered and their tags copied between roads. ([#362](https://github.com/iandees/osm-gpui/pull/362))
- Replace Geometry gives one way the shape of another while keeping its id, tags and history. ([#366](https://github.com/iandees/osm-gpui/pull/366))
- Join unites two overlapping closed ways into one outline. ([#365](https://github.com/iandees/osm-gpui/pull/365))
- In Building mode, dragging draws the first side with a live preview instead of box-selecting. ([#363](https://github.com/iandees/osm-gpui/pull/363))
- Improve Way mode previews the other ways that share a node it would move or delete. ([#364](https://github.com/iandees/osm-gpui/pull/364))

### Fixes

- Moving or deleting ways could crash the app (for example, Rotate on a selected way). ([#368](https://github.com/iandees/osm-gpui/pull/368))

## 0.14.0

### Editing

- The validator offers automatic fixes with Fix and Fix all buttons, and checks for redundant area tags, repeated relation members and repeated way nodes. ([#351](https://github.com/iandees/osm-gpui/pull/351))
- An opening hours editor converts hours pasted from a website. ([#347](https://github.com/iandees/osm-gpui/pull/347))
- Right-click Split Way Here asks which part keeps the history. ([#344](https://github.com/iandees/osm-gpui/pull/344))
- Combo dropdowns in Fields filter as you type and pick the highlighted option. ([#343](https://github.com/iandees/osm-gpui/pull/343))
- Footways can snap to buildings. ([#345](https://github.com/iandees/osm-gpui/pull/345))
- Preset names that are `{preset_id}` references, such as the US post box, show the referenced preset's name. ([#355](https://github.com/iandees/osm-gpui/pull/355))
- Change Feature Type has a shortcut, Cmd+Shift+T (Ctrl+Shift+T elsewhere), which can be rebound in Settings. ([#357](https://github.com/iandees/osm-gpui/pull/357))
- In Add mode a double-click finishes the way being drawn, including when it closes the way on its first node. ([#349](https://github.com/iandees/osm-gpui/pull/349)), ([#358](https://github.com/iandees/osm-gpui/pull/358))

### Map

- Dropped files are opened, and GPX layers are styled like GPS Traces. ([#348](https://github.com/iandees/osm-gpui/pull/348))

### Fixes

- The preset picker's search box stays full width when a result's tag preview is long. ([#346](https://github.com/iandees/osm-gpui/pull/346))

### Development

- Edit, reference builder and tile-shift code use typed `LatLon`, `Mercator` and `GeoBounds`. ([#352](https://github.com/iandees/osm-gpui/pull/352))

### Documentation

- The README is slimmer, CONTRIBUTING covers translations and releases, and there is a user guide. ([#350](https://github.com/iandees/osm-gpui/pull/350))

## 0.13.0

### Editing

- Selecting a road way shows a Lanes section: the road drawn as a strip of lanes from its `lanes`, `lanes:forward`, `lanes:backward`, `lanes:both_ways`, oneway and `turn:lanes` tags, with an editor for them. ([#340](https://github.com/iandees/osm-gpui/pull/340))
- Selecting a node where roads meet shows a Junction section with a top-down diagram of the junction and turn-restriction editing. ([#341](https://github.com/iandees/osm-gpui/pull/341))
- The tag editor and the Address field suggest nearby road names for `addr:street`. ([#338](https://github.com/iandees/osm-gpui/pull/338))
- A new File > Revert Changeset… takes a changeset number or address and makes the edits that undo it, in the active layer or a new one, as one undo step. ([#339](https://github.com/iandees/osm-gpui/pull/339))

### Map

- Settings toggles and View menu items turn labels, POI icons, street names and area labels on or off. ([#333](https://github.com/iandees/osm-gpui/pull/333))
- A new `label-priority` MapCSS property ranks street names against icons and text, and labels from different layers no longer overprint. ([#333](https://github.com/iandees/osm-gpui/pull/333))
- Area labels try two lines when one does not fit, and water area labels are drawn in italic. ([#333](https://github.com/iandees/osm-gpui/pull/333))
- Tiles fade in, tile layer colours come from the theme, and a tile error shows as a small badge instead of a full-tile block; the parent tile stays visible until the new tile has fully faded in. ([#334](https://github.com/iandees/osm-gpui/pull/334), [#337](https://github.com/iandees/osm-gpui/pull/337))

### Settings and app

- In `--offline` runs, a request with no matching fixture fails with an error naming the host, method and URL. ([#334](https://github.com/iandees/osm-gpui/pull/334))

## 0.12.0

### Layers

- PMTiles vector-tile overlay layers can be added from a web address or a local file, drawn with a colour per source layer. ([#317](https://github.com/iandees/osm-gpui/pull/317))
- Esri MapServer and ImageServer imagery layers can be added through a new layer browser. ([#316](https://github.com/iandees/osm-gpui/pull/316))
- Mapillary and Fotoshi street imagery layers open photos in a zoomable photo viewer. ([#258](https://github.com/iandees/osm-gpui/pull/258))
- Panoramax imagery is available, street imagery loads from vector tiles, and an opt-in Fotoshi lookup shows imagery for the selected feature. ([#259](https://github.com/iandees/osm-gpui/pull/259))
- Public GPS traces are downloaded from OSM and drawn on the map. ([#257](https://github.com/iandees/osm-gpui/pull/257))
- The coordinate grid layer is removed. ([#296](https://github.com/iandees/osm-gpui/pull/296))

### Editing

- A new Extract Point action moves POI tags from a closed way onto a new node. ([#255](https://github.com/iandees/osm-gpui/pull/255))
- Redo recreates drawn buildings, arcs, extrusions and Add-mode clicks with their original ids. ([#263](https://github.com/iandees/osm-gpui/pull/263))
- Edits are recorded as replayable operations, failed actions roll back, and way length and relation membership limits are enforced. ([#292](https://github.com/iandees/osm-gpui/pull/292), [#305](https://github.com/iandees/osm-gpui/pull/305))
- A deleted relation is written without its tags, like a deleted node or way, and purging relations no longer removes the wrong ones. ([#279](https://github.com/iandees/osm-gpui/pull/279), [#280](https://github.com/iandees/osm-gpui/pull/280))

### Upload and sign-in

- An upload-in-progress marker is recorded before each changeset is sent, including the objects in flight and the changeset id. Restoring a session and the upload dialog warn about it, and every crashed session's marker is carried forward. ([#284](https://github.com/iandees/osm-gpui/pull/284), [#299](https://github.com/iandees/osm-gpui/pull/299))
- After an upload with an unknown outcome the app asks before uploading again, and autosaves from other formats are kept. ([#265](https://github.com/iandees/osm-gpui/pull/265))
- Token refresh is single-flight, settings writes are serialised, save failures are reported, upload results are parsed more strictly and provider secrets are kept out of settings.json. ([#301](https://github.com/iandees/osm-gpui/pull/301))
- Signing in costs one Keychain prompt: only the changed login's item is written, and it is replaced without being read first. ([#314](https://github.com/iandees/osm-gpui/pull/314))

### Map

- Each tile host gets its own download slots, a hidden or removed layer's downloads are cancelled, and connections fail after 10 seconds, so a dead imagery server no longer stalls every layer. ([#315](https://github.com/iandees/osm-gpui/pull/315))
- Tiles wrap across the antimeridian, and very wide views count only real tiles. ([#295](https://github.com/iandees/osm-gpui/pull/295), [#273](https://github.com/iandees/osm-gpui/pull/273))

### Settings and app

- Settings writes go through one update function, tolerate unknown or missing fields, back up unreadable files, and the Settings window honors `--api-server`. ([#261](https://github.com/iandees/osm-gpui/pull/261))
- Find history recall no longer depends on input change events, and API URLs without a host are rejected. ([#294](https://github.com/iandees/osm-gpui/pull/294))
- Focus returns to the map when the last modal dialog closes with focus still in it. ([#313](https://github.com/iandees/osm-gpui/pull/313))
- New `--offline` and `--http-fixtures` options support scripted runs. ([#295](https://github.com/iandees/osm-gpui/pull/295))

## 0.11.0

### Editing

- A new Improve Way mode (shortcut I) refines a way's shape: click to move the nearest node to the cursor, Cmd/Ctrl/Alt-click to splice in a new node at the nearest segment, or Shift-click to delete the nearest node, with a live preview and one undo step per click. ([#251](https://github.com/iandees/osm-gpui/pull/251))
- Arc mode snaps its clicks onto nearby nodes and ways: a snapped start or end reuses the node or splices a new one into the way, the bulge snaps in position only, and Ctrl/Alt disables snapping. The whole arc is still one undo step. ([#250](https://github.com/iandees/osm-gpui/pull/250))
- Double-clicking a segment in Extrude mode now inserts the node on the segment instead of under the cursor, so the way's shape is unchanged. ([#249](https://github.com/iandees/osm-gpui/pull/249))
- The change-feature-type dialog closes when you click outside it or press its new close button, as well as with Esc. ([#252](https://github.com/iandees/osm-gpui/pull/252))

### Map

- Tile downloads for tiles that scroll off the map are cancelled, so panning quickly no longer queues up unneeded requests. ([#248](https://github.com/iandees/osm-gpui/pull/248))
- On high-resolution displays, OSM Carto tiles are no longer requested one zoom level deeper, so their labels and symbols keep their intended size. ([#247](https://github.com/iandees/osm-gpui/pull/247))

## 0.10.0

### Map styles

- Settings > Appearance has a new Map style group. Choose the built-in style, Wireframe (like JOSM's wireframe view) or iD, or add your own MapCSS style from a local file or an http(s) URL; open layers restyle live. ([#238](https://github.com/iandees/osm-gpui/pull/238))
- The Wireframe and iD styles are refined, and MapCSS gains `canvas` (background fill and hiding imagery), `symbol-shape` (circle, square, cross) and the `node:tagged`, `node:connection`, `node:unconnected`, `way:in-relation` and `area:in-relation` selectors. ([#239](https://github.com/iandees/osm-gpui/pull/239))

### Editing

- A new Arc mode (shortcut V) draws a circular arc from a start, an end and a bulge point, with a live preview; one undo removes the whole arc. ([#242](https://github.com/iandees/osm-gpui/pull/242))

### Map

- The map zooms to z23, and imagery tiles are fetched up to each source's own maximum zoom, then over-zoomed (scaled) beyond it instead of disappearing. ([#237](https://github.com/iandees/osm-gpui/pull/237))
- The last map position and the main window's size and position are remembered on quit, and restored on the next start. ([#236](https://github.com/iandees/osm-gpui/pull/236))

## 0.9.0

### Map labels and styling

- Named nodes now have text labels, and nodes that match a preset with an icon show that icon in a coloured circle from zoom 17. Labels try the right, left, above and below positions to avoid each other, are placed when the map stops moving, and fade in. The selected or hovered node always keeps its label. ([#227](https://github.com/iandees/osm-gpui/pull/227)) ([#228](https://github.com/iandees/osm-gpui/pull/228))
- Named areas (buildings, parks, water, landuse and multipolygons) are labelled at the point farthest from their edges, and only where the text fits. ([#229](https://github.com/iandees/osm-gpui/pull/229))
- Street and waterway names are drawn along the way, rotated to follow it and never upside down, with a halo and a small offset so they clear the line. ([#226](https://github.com/iandees/osm-gpui/pull/226))
- With many labels on screen, the label outline is replaced by a translucent backing so drawing stays fast; labels stay on screen through a zoom instead of vanishing. ([#228](https://github.com/iandees/osm-gpui/pull/228))
- The MapCSS stylesheet supports zoom ranges (`way|z12-[highway=primary]`), `casing-width` and `casing-color`, `z-index`, `dashes`, `opacity`, `rgb()` and `rgba()` colours, and the label properties `text`, `font-size`, `text-color`, `text-halo-color`, `text-halo-radius`, `text-position`, `text-offset`, `icon-image` and `icon-width`. The default stylesheet widens and cases major roads as you zoom in, and draws ways in a stable order. ([#225](https://github.com/iandees/osm-gpui/pull/225)) ([#226](https://github.com/iandees/osm-gpui/pull/226)) ([#227](https://github.com/iandees/osm-gpui/pull/227))
- On Retina and other high-resolution displays, imagery tiles are requested one zoom level deeper so they look sharper, and the lower-zoom stand-in tile is only drawn while the real tile is loading. ([#224](https://github.com/iandees/osm-gpui/pull/224))

### Editing

- Tools > Rotate (also in the context menu, shortcut W) turns the selection around its centre by dragging; hold Shift to snap to 15 degrees. ([#218](https://github.com/iandees/osm-gpui/pull/218))
- Adding a node by dropping it on a way's segment now inserts a snapped node at the drop point. ([#221](https://github.com/iandees/osm-gpui/pull/221))
- An empty row in the Tags section suggests related and popular keys from taginfo. ([#216](https://github.com/iandees/osm-gpui/pull/216))

### Fixes

- A way you dragged stays selected after undo and redo. ([#220](https://github.com/iandees/osm-gpui/pull/220))
- The hover highlight is drawn above the selection, so a hovered vertex of a selected way is no longer hidden by the way. ([#217](https://github.com/iandees/osm-gpui/pull/217))
- Upload to OSM is disabled when there is nothing to upload. ([#222](https://github.com/iandees/osm-gpui/pull/222))

### Development

- `examples/perf_bench.rs` has label cases (`labels`, `line_labels` and `area_labels` sections), the scripting harness can drive label stress runs and force a halo mode, and new screenshot scripts cover labels, area labels, street names and curved ways. ([#226](https://github.com/iandees/osm-gpui/pull/226)) ([#227](https://github.com/iandees/osm-gpui/pull/227)) ([#228](https://github.com/iandees/osm-gpui/pull/228)) ([#229](https://github.com/iandees/osm-gpui/pull/229))
- The improvement suggestions roadmap (since removed) is brought up to date with the shipped work and lists the remaining label follow-ups. ([#223](https://github.com/iandees/osm-gpui/pull/223)) ([#230](https://github.com/iandees/osm-gpui/pull/230))

## 0.8.0

### Changed behaviour

- Deleting a vertex of a way now removes it from the way instead of being refused, and a way left with fewer than two nodes is deleted too. Deleting a way also deletes its untagged nodes that nothing else uses, so they are no longer left behind as orphans. ([#196](https://github.com/iandees/osm-gpui/pull/196))
- Reversing a way now swaps `forward` and `backward` member roles in the relations the way belongs to, flips `direction` tags on its nodes (a node shared with a way that is not reversed is left alone), and flips `left`/`right`/`forward`/`backward` values such as `sidewalk=left`. A numeric compass `direction` is left as it is. Reverse is refused if a tag would pass 255 characters. ([#194](https://github.com/iandees/osm-gpui/pull/194)) ([#201](https://github.com/iandees/osm-gpui/pull/201)) ([#203](https://github.com/iandees/osm-gpui/pull/203)) ([#205](https://github.com/iandees/osm-gpui/pull/205))
- Joining ways is refused instead of silently dropping a route membership when the ways are not next to each other in a shared route, or when it would give a multipolygon a ring it does not contain. Merging nodes is refused if it would leave a closed way with fewer than three distinct nodes. ([#195](https://github.com/iandees/osm-gpui/pull/195)) ([#204](https://github.com/iandees/osm-gpui/pull/204))
- Separating a node is refused when it would take a turn restriction's from or to way off its via node. ([#205](https://github.com/iandees/osm-gpui/pull/205))
- After an upload is accepted, undo steps that name objects the upload created or deleted are dropped, so undoing can no longer re-create them with ids the server refuses. ([#206](https://github.com/iandees/osm-gpui/pull/206))

### Editing

- Snapping: when you place a node while drawing, or drop a single dragged node, it snaps onto a nearby way (becoming a vertex of it) or onto an existing node, with an amber highlight showing the target. Hold Alt/Option to turn snapping off. Which features may snap together depends on their tags, so a `landuse` outline does not snap to a road. ([#209](https://github.com/iandees/osm-gpui/pull/209))
- Tools > Join Node to Way inserts a selected node into a selected way. ([#209](https://github.com/iandees/osm-gpui/pull/209))
- Tools > Create Multipolygon builds a `type=multipolygon` relation from the selected closed ways, or open ways that chain into rings, giving each ring the `outer` or `inner` role from how the rings nest. ([#207](https://github.com/iandees/osm-gpui/pull/207))
- Tools > Simplify Way removes redundant vertices from the selected ways; junctions, tagged vertices and relation members are kept. The tolerance (3 m by default) is set in Settings > Editing. ([#212](https://github.com/iandees/osm-gpui/pull/212))
- Tools > Unjoin Node from Way gives one way its own copy of a node it shares; Tools > Delete Way Segment deletes the stretch between two adjacent selected nodes. ([#211](https://github.com/iandees/osm-gpui/pull/211))
- Tools > Purge removes the selected objects from the loaded data without deleting them, so nothing is uploaded for them. ([#210](https://github.com/iandees/osm-gpui/pull/210))
- Sort members in a relation's Members section puts its ways into connected order. ([#213](https://github.com/iandees/osm-gpui/pull/213))
- Split Way works with several selected nodes at once, at a node the way passes through twice, and with one node on a closed way, which opens the ring there. ([#208](https://github.com/iandees/osm-gpui/pull/208))
- Tag keys and values autocomplete from the loaded data, the preset schema and taginfo. ([#192](https://github.com/iandees/osm-gpui/pull/192))
- The Fields section resolves preset field references and inheritance, so roads show Name and their other fields. ([#191](https://github.com/iandees/osm-gpui/pull/191))
- The selection header's history and change-type buttons are replaced by a single pencil icon button. ([#190](https://github.com/iandees/osm-gpui/pull/190))

### Fixes

- Distribute Nodes and the other geometry tools give sensible results for nodes on both sides of the 180th meridian. ([#202](https://github.com/iandees/osm-gpui/pull/202))
- On macOS, switching the appearance setting to System follows the system appearance straight away. ([#188](https://github.com/iandees/osm-gpui/pull/188))
- The map attribution is smaller and sits in the corner. ([#189](https://github.com/iandees/osm-gpui/pull/189))

### Development

- A catalogue of editing edge cases (`docs/testing/edge-cases-from-josm-and-id.md`) and hundreds of new tests in `src/edge_case_tests/` cover splitting, reversing, joining, merging, disconnecting, deleting, relations, uploads, limits and undo. ([#193](https://github.com/iandees/osm-gpui/pull/193)) ([#197](https://github.com/iandees/osm-gpui/pull/197)) ([#198](https://github.com/iandees/osm-gpui/pull/198)) ([#199](https://github.com/iandees/osm-gpui/pull/199)) ([#200](https://github.com/iandees/osm-gpui/pull/200)) ([#204](https://github.com/iandees/osm-gpui/pull/204)) ([#205](https://github.com/iandees/osm-gpui/pull/205)) ([#206](https://github.com/iandees/osm-gpui/pull/206))
- Scripts can hover, click and drag with modifier keys held, split a drag into begin, move and end to capture or check mid-drag, and assert the snap target, a way's nodes and which ways share a node; a scripted snapping suite lives in `docs/screenshots/snap-behaviour.osmscript`. ([#214](https://github.com/iandees/osm-gpui/pull/214))

## 0.7.0

### Changed behaviour

- Scrolling the mouse wheel up now zooms in by default, as in JOSM and on the OpenStreetMap website. If you turned on Settings > Appearance > Invert scroll zoom in 0.6.0 to get this direction, turn it off again. ([#170](https://github.com/iandees/osm-gpui/pull/170))
- Signing in now also asks for permission to modify notes. An existing login keeps working for editing, but commenting on or closing notes needs a new sign-in. ([#179](https://github.com/iandees/osm-gpui/pull/179))
- The History and Validation sections of the side panel start collapsed; click a header to open it. A collapsed History shows the number of undo steps, and Validation shows its error and warning counts. ([#187](https://github.com/iandees/osm-gpui/pull/187))

### Editing

- Copy (Cmd/Ctrl+C), Paste (Cmd/Ctrl+V) at the pointer, Paste at Source Position and Duplicate (Cmd/Ctrl+D) for features, within and across layers, each as one undo step. ([#175](https://github.com/iandees/osm-gpui/pull/175))
- Hovering a way from zoom 18 shows its vertices; click one to select it, or press and drag to move it in one gesture. Any visible node can be dragged without selecting it first. ([#174](https://github.com/iandees/osm-gpui/pull/174))
- Tools > Create Parallel Way makes an offset copy of the selected ways, for dual carriageways, sidewalks and fences. ([#171](https://github.com/iandees/osm-gpui/pull/171))
- Align Nodes in Line (L) and Distribute Nodes for three or more selected nodes. ([#176](https://github.com/iandees/osm-gpui/pull/176))
- Show Object History (Cmd/Ctrl+Shift+H) lists an object's versions with who changed what and when, compares your unsaved changes with the server, and can revert the tags to an earlier version. ([#177](https://github.com/iandees/osm-gpui/pull/177))

### Layers and notes

- File > Open reads GPX and GeoJSON files as read-only reference layers; clicking a feature shows its name and properties, and new nodes snap to them while drawing. ([#180](https://github.com/iandees/osm-gpui/pull/180))
- View > Show Notes shows OpenStreetMap notes for the area; open one to read its thread, comment, close or reopen it, and create notes with Tools > New Note. ([#179](https://github.com/iandees/osm-gpui/pull/179))

### Upload

- The upload dialog has a Sources field with quick choices, a review request checkbox and a list of recent comments, and changesets record the imagery used, the interface language and hashtags from the comment. A comment or source over 255 characters is refused before uploading. ([#178](https://github.com/iandees/osm-gpui/pull/178))

### Windows and Linux

- Submenus work in the in-window menu bar: Imagery has Custom Imagery and Available Imagery submenus, where 0.6.0 could not open the custom imagery list. Clicking the map to close a menu no longer changes the selection. ([#172](https://github.com/iandees/osm-gpui/pull/172))
- A dialog opened from the menu bar now takes the keyboard: typing goes into its field and Escape and Enter work. Before, the keys went to the map and could switch modes or make edits. ([#186](https://github.com/iandees/osm-gpui/pull/186))

### Fixes

- A layer is no longer shown as modified, and the quit and Delete Layer warnings no longer appear, after undoing every change. ([#185](https://github.com/iandees/osm-gpui/pull/185))
- The side panel no longer cuts off its contents: the selection or open note scrolls, and Layers, Validation and History stay within bounds at any window height. ([#187](https://github.com/iandees/osm-gpui/pull/187))
- In the upload dialog the button reads "Upload anyway" only when there are warnings and no errors, and only layers with changes are listed. ([#184](https://github.com/iandees/osm-gpui/pull/184))
- Buttons, checkbox labels and links in the Find dialog and other recent dialogs and panels use the same text sizes as the rest of the app. ([#183](https://github.com/iandees/osm-gpui/pull/183))

### Development

- Tests and scripted runs can no longer write the user's saved settings, logins or custom imagery; only the app's normal start-up enables saving. ([#173](https://github.com/iandees/osm-gpui/pull/173))

## 0.6.0

### Fixes

- Linux: the app no longer panics with "RefCell already borrowed" when the desktop reports its light or dark appearance, which could happen right after launch in 0.5.0. ([#167](https://github.com/iandees/osm-gpui/pull/167))
- macOS: the window title bar and other system chrome follow the app's theme instead of staying light or dark with the system. ([#164](https://github.com/iandees/osm-gpui/pull/164))
- Zoom to Selection on a single node or a perfectly straight horizontal or vertical way zooms in on it instead of out to about a kilometre. ([#160](https://github.com/iandees/osm-gpui/pull/160))
- Newlines and tabs in tag values are escaped in exported files and uploads instead of being turned into spaces by readers. ([#161](https://github.com/iandees/osm-gpui/pull/161))

### Editing

- Edit > Find (Cmd/Ctrl+F) selects features with a query such as `highway=residential -name=*`, `type:way nodes:10-` or `modified`, with a live match count and replace, add, remove and find-in-selection modes. ([#162](https://github.com/iandees/osm-gpui/pull/162))
- A validator checks the objects you created or changed before upload: errors block the upload, warnings can be uploaded anyway. Tools > Validate lists the problems in the side panel, where clicking one selects it and the list updates as you fix things. ([#160](https://github.com/iandees/osm-gpui/pull/160))
- Layers with unsaved edits are autosaved, and the app offers to restore them at the next start after a crash or force quit. Autosave can be turned off in Settings. ([#161](https://github.com/iandees/osm-gpui/pull/161))
- Imagery > Adjust imagery offset shifts an imagery layer by dragging, arrow keys or typed metres; the offset is shown in the Layers list and remembered near where it was set. ([#159](https://github.com/iandees/osm-gpui/pull/159))

### Map drawing

- Way vertices without tags are drawn only when the node or its way is selected, so select a way to see and move its vertices. Tagged nodes are hidden below zoom 17 and drawn as tiny empty squares at zoom 17. ([#158](https://github.com/iandees/osm-gpui/pull/158))
- Ways are drawn with joined corners and rounded ends from zoom 16, so bends and roads split into several ways look continuous. ([#169](https://github.com/iandees/osm-gpui/pull/169))
- Ways are drawn much faster on large downloads, with simplified geometry and fewer details when zoomed out. ([#157](https://github.com/iandees/osm-gpui/pull/157))

### Interface

- Settings > Appearance has an Invert scroll zoom switch for the mouse wheel. ([#166](https://github.com/iandees/osm-gpui/pull/166))
- The welcome card has a close button; Settings > Appearance > Show welcome card brings it back. ([#163](https://github.com/iandees/osm-gpui/pull/163))

## 0.5.0

### Windows and Linux

- The menus are drawn as a menu bar inside the window; earlier builds had no menus at all on Windows and Linux. Default shortcuts use Ctrl there instead of the Windows/Super key. ([#153](https://github.com/iandees/osm-gpui/pull/153))
- macOS-only items (Hide, Hide Others, Show All, Services) are left out on Windows and Linux, and Quit, Settings and About are in File, Edit and Help. ([#154](https://github.com/iandees/osm-gpui/pull/154))

### Relations

- Route relations and turn restrictions are drawn on the map. ([#144](https://github.com/iandees/osm-gpui/pull/144))

### Upload and sign-in

- The saved login is no longer lost when the keychain cannot be read, and the upload dialog says when it is waiting for the keychain. ([#151](https://github.com/iandees/osm-gpui/pull/151))
- The changeset comment is kept when the upload dialog is closed, the side panel cannot edit while an upload runs, and undo history for uploaded edits is trimmed. ([#145](https://github.com/iandees/osm-gpui/pull/145))

### Editing

- Deleting a layer that has unsaved edits asks for confirmation first. ([#152](https://github.com/iandees/osm-gpui/pull/152))
- Deleting a layer removes its steps from the undo history. ([#150](https://github.com/iandees/osm-gpui/pull/150))
- Select All includes relations, and deleting a selection of ways together with their nodes removes everything. ([#147](https://github.com/iandees/osm-gpui/pull/147))

### Interface

- Settings > Appearance has a theme choice of System, Light or Dark. The default is System, so the app now follows the operating system's light or dark appearance instead of always being light. ([#155](https://github.com/iandees/osm-gpui/pull/155))
- The preset picker lists recently used and common presets before you type a search. ([#142](https://github.com/iandees/osm-gpui/pull/142))
- Untagged vertices are drawn only from zoom 18, and tagged nodes are small squares when zoomed out, which makes large downloads much faster to draw. ([#149](https://github.com/iandees/osm-gpui/pull/149))
- Shorter mode hints in the status bar, a clearer downloaded-area wash, and coloured iD preset icons. ([#143](https://github.com/iandees/osm-gpui/pull/143))

### Development

- The script harness can drive real uploads against the OpenStreetMap development server, and refuses to upload to any other server. ([#147](https://github.com/iandees/osm-gpui/pull/147))
- Opt-in per-frame render timing (`OSM_GPUI_FRAME_STATS=1`), a benchmark script and a measurement report. ([#148](https://github.com/iandees/osm-gpui/pull/148))

## 0.4.0

### Editing

- Extrude now reshapes the way you drag: pull a wall out, add an L, or push in a notch. Option-drag makes a separate way as before, and Cmd-drag moves the segment. ([#133](https://github.com/iandees/osm-gpui/pull/133))
- Closed ways are offered area presets such as Building, including freshly drawn untagged shapes, and `area=yes` is added or removed as the chosen preset needs. Presets with a wildcard value no longer write a literal `*`. ([#131](https://github.com/iandees/osm-gpui/pull/131))
- Undo and redo select the features they changed, and never leave a deleted feature selected. ([#138](https://github.com/iandees/osm-gpui/pull/138))
- Edits that would make a way or relation larger than the server allows are refused, and oversized ways and relations are caught before upload. ([#124](https://github.com/iandees/osm-gpui/pull/124))

### Relations

- Multipolygon and boundary relations are drawn as filled areas with holes, and a double-click inside one selects the relation. ([#139](https://github.com/iandees/osm-gpui/pull/139))

### Upload

- When the server refuses an upload because of a conflict, the dialog names the object and offers Keep mine, Use theirs, or Show; a failed upload no longer leaves its changeset open. ([#128](https://github.com/iandees/osm-gpui/pull/128))
- The upload request is sent once and never retried, so a lost response cannot create objects twice; an uncertain result is reported with a link to the changeset. ([#132](https://github.com/iandees/osm-gpui/pull/132))
- Edits larger than the server's changeset limit are uploaded as several changesets, each applied locally as it is accepted; editing and quitting are blocked while an upload runs. ([#136](https://github.com/iandees/osm-gpui/pull/136), [#140](https://github.com/iandees/osm-gpui/pull/140))

### Interface

- Preset icons from Temaki, iD, Röntgen and Font Awesome are bundled alongside Maki and are now compiled into the app; packaged builds previously showed no preset icons. ([#137](https://github.com/iandees/osm-gpui/pull/137))
- Side panel: consistent Fields and Tags layout, History pinned to the bottom, and relation member buttons that appear on keyboard focus. ([#125](https://github.com/iandees/osm-gpui/pull/125), [#138](https://github.com/iandees/osm-gpui/pull/138))
- View > Show Downloaded Area toggles the dimming outside downloaded data, and its edge is visible over aerial imagery. ([#126](https://github.com/iandees/osm-gpui/pull/126))

### Files and packaging

- `.osm` files can be opened from the command line, from Finder's Open With, by dropping on the Dock icon, and from Linux file managers. ([#134](https://github.com/iandees/osm-gpui/pull/134))
- The project is licensed under MIT, with a LICENSE file. ([#127](https://github.com/iandees/osm-gpui/pull/127))

## 0.3.0

### Fixes

- The Linux build now includes the Wayland and X11 windowing backends; the 0.2.0 Linux binary panicked at startup. ([#113](https://github.com/iandees/osm-gpui/pull/113))
- File > Upload to OSM and Add Custom Imagery… did nothing when chosen from the menu or their shortcuts; both work again. ([#115](https://github.com/iandees/osm-gpui/pull/115))

### Relations

- Modified relations are uploaded and exported, and Split, Merge, Join and Delete keep relation memberships intact. ([#110](https://github.com/iandees/osm-gpui/pull/110))
- Undoing a delete keeps the object's version, so the restored object uploads correctly. ([#111](https://github.com/iandees/osm-gpui/pull/111))
- Select a relation from a member's Relations list to highlight its members and edit its tags, member order and roles; Add to Relation… adds the selection to an existing relation. ([#112](https://github.com/iandees/osm-gpui/pull/112))
- Create a relation from the selection (New Relation) and delete a selected relation, with undo. ([#114](https://github.com/iandees/osm-gpui/pull/114))

### Download and upload

- Progress is shown while downloading (with Cancel) and while uploading, and a failed upload keeps the dialog open with a Try again button. ([#119](https://github.com/iandees/osm-gpui/pull/119))
- The area outside the downloaded data is dimmed and outlined, and the downloaded bounds are kept when exporting. ([#120](https://github.com/iandees/osm-gpui/pull/120))
- The download size limit comes from the server's capabilities instead of a fixed value, and a server that reports itself offline is not queried. ([#121](https://github.com/iandees/osm-gpui/pull/121), [#122](https://github.com/iandees/osm-gpui/pull/122))

### Interface

- The app opens on OpenStreetMap Carto with a welcome card offering Download and Open until data is loaded. ([#116](https://github.com/iandees/osm-gpui/pull/116))
- Clearer side panel: distinct Layers, Selection and History areas, a header for the selected feature, and a single message when nothing is selected. ([#117](https://github.com/iandees/osm-gpui/pull/117))

### Documentation

- Rewritten README covering features, install, usage, shortcuts and development, with Linux build prerequisites per distribution. ([#118](https://github.com/iandees/osm-gpui/pull/118))

## 0.2.0

First tagged release. osm-gpui is an experimental OpenStreetMap editor; much of
OSM's data model (relations in particular) is not editable yet.

### Editing

- Select mode: click, Shift-click and box-select nodes and ways; double-click inside a closed way to select it (the smallest of overlapping ways).
- Add mode draws nodes and ways, snapping new nodes onto existing ways. Building mode draws a rectangular building (and aligns it to a selected squared way). Extrude mode pulls a building edge out.
- Drag nodes to move them. Tags are edited in place in the side panel, with preset-aware fields, a preset picker and Name Suggestion Index brand presets.
- Selection actions, available from the Tools menu, the right-click context menu and shortcuts: Square, Circularize, Reverse Way (direction-aware), Join Ways, Separate Node, Extend Way, Split Way, Merge Nodes, Straighten Way, Copy/Paste Tags and Delete.
- Undo and redo for every edit, with a History panel.

### Map display

- Raster imagery from OpenStreetMap Carto, the Editor Layer Index and user-added custom sources, with attribution shown on the map and a bounded on-disk tile cache.
- Data drawn for tracing over imagery: thin cased ways, round node markers, direction arrows, area fills and hover highlighting.
- MapCSS-subset styling (`node`, `way` and `area` selectors with tag conditions; colour, width, symbol size and fill).
- Mac-native navigation (trackpad pan and pinch zoom, mouse wheel, drag, keyboard) and an adjustable lat/lon grid overlay.

### Data

- Open OSM XML files and download the current view from the OSM API; a download is merged into the active layer and keeps local edits.
- Sign in with OSM OAuth (tokens kept in the system keyring) and upload edits as a changeset after a review step.
- Export a layer to a JOSM-style `.osm` file that keeps pending edits, so it can be reopened here or in JOSM.
- Warning on quit when there are unsaved changes.

### Interface

- Menu bar, mode toolbar, status bar, resizable side panel with layer visibility toggles, and a Settings window (API server, OAuth client IDs, imagery, text size, keyboard shortcuts).
- About dialog in the app menu showing the version.
- Scripted screenshot harness (`--script file.osmscript`) for visual checks and automation.

### Localization

- Interface available in English and German; the German text is machine-drafted and not yet reviewed by a native speaker.
- Preset names, field labels and options follow the UI language (German bundled).
- Language is chosen in Settings, or per run with `--language <tag>`.

### Releases

- Tagged releases build a universal macOS `.app` (ad-hoc signed, not notarized), a Windows `.zip` and a Linux `.tar.gz` with SHA-256 checksums.
- Placeholder app icon for the macOS bundle and the Windows executable; the Linux archive includes the icon next to the `.desktop` file.
- Release builds on Windows do not open a console window, so `--script` output is not shown there.
- The version in `Cargo.toml` is used for the HTTP User-Agent and the changeset `created_by` tag.
