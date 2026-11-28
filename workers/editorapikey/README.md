# editorapikey

Cloudflare Worker serving imagery API keys to OSM editors at
`editorapikey.mapki.com`, using the same protocol as JOSM's `/mapkey/<id>`:

    GET /<imageryId>   ->  200 text/plain (the key)  |  404

`<imageryId>` is the Editor Layer Index id (`Mapbox`, `mapbox_locator_overlay`,
`tf-cycle`, ...). Requests need a `User-Agent` naming the editor (osm-gpui sends
`osm-gpui/<version>`).

## Deploy

    npm install
    npx wrangler secret put API_KEYS    # JSON: {"Mapbox": "pk....", "mapbox_locator_overlay": "pk...."}
    npx wrangler deploy

`mapki.com` must be a zone on the Cloudflare account; the custom domain in
`wrangler.jsonc` creates the DNS record. Rotate a key by re-running
`wrangler secret put`. Keys are limited to `A-Za-z0-9._~-`; anything else is
never served.

## Develop

    npm test
    echo 'API_KEYS={"Mapbox":"pk.test"}' > .dev.vars
    npx wrangler dev
    OSM_GPUI_APIKEY_SITES=http://localhost:8787 cargo run   # point the app at it
