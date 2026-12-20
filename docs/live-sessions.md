# Live sessions

A live session lets other people watch a mapper work, in real time: their
pointer, the edits they have not uploaded yet, chat, sketches drawn on the
map, photos posted from the field and the live location of anyone sharing
it from a phone. Anyone with the link can watch in a browser; other
mappers can join from osm-gpui or JOSM (the
[josm-live-session](https://github.com/iandees/josm-live-session) plugin)
and are seen the same way. How to use it is in the
[user guide](user-guide.md#11-live-sessions).

Sessions are private by default: the link carries a passcode in its
fragment (`#p=…`), which the editor sends when it joins and never logs; only
the host panel shows it, on request. The passcode is set when the session
is made and never changes. The host can lock the session, remove or ban
people, and make others host, so a session can outlive whoever started it.

The editor keeps each session it joins for three days in
`<config dir>/osm-gpui/live-sessions.json` (owner-only): the client `key`,
the host token, the passcode and a name chosen in the session. Joining the
same session again reuses them, so the server sees the same peer, and the
starter is host again after a restart. An entry goes when its session ends.

Everything shared is **visual only**. A mapper's edits stay in their own
data layer; what others see is a drawing of them. Nothing from a session is
ever written into anyone's OSM data, and nothing is uploaded to OSM by it.

## The server

The relay server and the web viewer live in their own repository,
[osm-live](https://github.com/iandees/osm-live) (Hono on Cloudflare Workers,
one Durable Object per session), served at `https://live.mapki.com`. Its
[PROTOCOL.md](https://github.com/iandees/osm-live/blob/main/PROTOCOL.md) is
the wire protocol that osm-gpui, the JOSM plugin and the web viewer speak.

osm-gpui creates sessions on `https://live.mapki.com` unless
`OSM_GPUI_LIVE_SERVER` names another server, e.g. one running locally:

    OSM_GPUI_LIVE_SERVER=http://127.0.0.1:8787 cargo run

Joining a pasted link uses the server in the link.

## In osm-gpui

- `src/live_session.rs`: the protocol's types, turning a data layer's
  pending edits into edit features, the shared `LiveState`, and the
  `Connection` thread (WebSocket, reconnects with the same identity).
- `src/live_session_ui.rs`: starting, joining and leaving, publishing the
  pointer, view, selection and edits, sketching, and the Live panel.
- `src/layers/live_layer.rs`: the Live session layer that draws the others'
  edits, sketches, photo pins, locations and pointers. It is not OSM data.
- `src/ui/join_live_dialog.rs`: the Join Live Session dialog.

## Joining through Remote Control

Editors join from a web page the same way "Edit in JOSM" links work: a
request to the JOSM Remote Control port on the mapper's own machine.

```
GET http://127.0.0.1:8111/join_live_session?url=<session link, URL-encoded>
```

- `url` is the `https://…/s/<id>` link. As with `import`, it runs to the end
  of the query, so it may also be sent unencoded as the last parameter.
- Any web page can send this, and joining shares the mapper's pointer, view
  and unsaved edits with a server, so osm-gpui asks first: it is the
  `join_live_session` permission, off by default.
- An editor already in a session leaves it and joins the new one.
- `/version` lists `join_live_session` among the commands, so a page can
  tell whether the running editor supports it.

The web viewer's "Join in my editor" button sends this request.
