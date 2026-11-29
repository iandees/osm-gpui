# editorapikey

Cloudflare Worker serving imagery API keys to OSM editors at
`editorapikey.mapki.com`, using the same protocol as JOSM's `/mapkey/<id>`:

    GET /<imageryId>   ->  200 text/plain (the key)  |  404

`<imageryId>` is the Editor Layer Index id (`Mapbox`, `mapbox_locator_overlay`,
`tf-cycle`, ...), or `azure-maps` for the Azure Maps imagery osm-gpui adds in
place of Bing (use the Azure Maps account's primary key; keep the secondary for
rotation). An id with no key in `API_KEYS` is a 404 and the editor hides that
layer. Requests need a `User-Agent` naming the editor (osm-gpui sends
`osm-gpui/<version>`).

## Deploy

    npm install
    npx wrangler secret put API_KEYS    # JSON: {"Mapbox": "pk....", "mapbox_locator_overlay": "pk...."}
    npx wrangler deploy

`mapki.com` must be a zone on the Cloudflare account; the custom domain in
`wrangler.jsonc` creates the DNS record. Keys are limited to `A-Za-z0-9._~-`;
anything else is never served.

## Runbook: rotating secrets

All keys live in one secret, `API_KEYS`, a JSON object of imagery id to key.
Two things shape every rotation:

- **`wrangler secret put` replaces the whole object.** Wrangler can list secret
  names but never read a value back, so keep the current full JSON in the team
  password manager and edit that copy. Putting only the key you changed
  deletes the others (their layers vanish from editors until you put them back).
- **Clients hold a key until they restart.** osm-gpui fetches each key once when
  the imagery index loads, and a running session keeps using it. So the old key
  must stay valid for a grace period (a few days) after the new one is served,
  or open sessions start failing tile requests. Responses also carry
  `Cache-Control: public, max-age=3600`.

### Routine rotation (a key changed, nothing is wrong)

1. Create the new key at the provider (below). Leave the old one active.
2. Edit the saved JSON, replacing only that id's value.
3. `npx wrangler secret put API_KEYS` and paste the full JSON. A secret change
   takes effect on the next request; no `wrangler deploy` is needed.
4. Verify (below).
5. Wait out the grace period, then revoke the old key at the provider.
6. Update the saved JSON copy.

Provider specifics:

- **Mapbox** (`Mapbox`, `mapbox_locator_overlay`): create a new public token
  (`pk.`) in the Mapbox account's Tokens page. Use the same token for both ids
  unless you want separate usage numbers. Revoke the old token last.
- **Azure Maps** (`azure-maps`): in the Azure portal, Azure Maps account →
  Authentication, the primary and secondary keys are interchangeable, which
  makes this a no-downtime swap. If the Worker serves the primary: put the
  *secondary* in the Worker, verify, wait out the grace period, then
  regenerate the *primary*. Next time, swap the roles.

### Emergency: a key leaked or is being abused

1. Remove the id from the saved JSON (or replace it with a fresh key if you
   have one ready) and `wrangler secret put API_KEYS`. A removed id returns 404
   and editors hide that layer, which is the fastest way to stop serving it.
2. Revoke or regenerate the key at the provider right away; do not wait out the
   grace period. Open sessions lose that layer until restarted, which is the
   accepted cost.
3. Check provider usage for the abuse window, and for Azure Maps check the
   billing page and any budget alert.
4. Put the new key in, verify, and re-add the layer.

### Verify after any change

Use the same User-Agent the app sends. This prints status and length only,
never the key:

    for id in Mapbox mapbox_locator_overlay azure-maps; do
      curl -s -o /dev/null -A "osm-gpui/check" -w "$id %{http_code} len=%{size_download}\n" \
        "https://editorapikey.mapki.com/$id"
    done

Each configured id should be `200`. To confirm the key itself is accepted by
the provider, fetch it into a shell variable (`KEY=$(curl -s -A osm-gpui/check
https://editorapikey.mapki.com/Mapbox)`) and request one tile with it, printing
only `%{http_code}`:

    https://a.tiles.mapbox.com/v4/mapbox.satellite/15/8405/12191.jpg?access_token=$KEY
    https://api.mapbox.com/styles/v1/openstreetmap/ckasmteyi1tda1ipfis6wqhuq/tiles/256/15/8405/12191?access_token=$KEY
    https://atlas.microsoft.com/map/tile?api-version=2024-04-01&tilesetId=microsoft.imagery&zoom=15&x=8405&y=12191&subscription-key=$KEY

### Adding or removing a layer's key

Add the id (the Editor Layer Index id, or `azure-maps`) to the JSON and put it.
Layers that need a key and get a 404 are simply hidden, so removing an id is
also how you switch a layer off without a client release.

## Develop

    npm test
    echo 'API_KEYS={"Mapbox":"pk.test"}' > .dev.vars
    npx wrangler dev
    OSM_GPUI_APIKEY_SITES=http://localhost:8787 cargo run   # point the app at it
