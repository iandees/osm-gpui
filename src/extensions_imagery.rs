//! Pictures of the map's imagery for extensions (`request-ground-imagery`):
//! the topmost visible tile imagery layer's tiles under an area are fetched
//! in the background, stitched, and handed to the extension.

use gpui::Context;
use osm_gpui::extensions::imagery::{fetch, TileSource};
use osm_gpui::extensions::runtime::Bounds;

use crate::MapViewer;

impl MapViewer {
    /// The imagery layer on top that is made of tiles from a tile server.
    fn top_tile_source(&self) -> Option<TileSource> {
        self.layer_manager
            .layers()
            .iter()
            .rev()
            .filter(|l| l.is_visible())
            .find_map(|l| {
                let imagery = l.as_imagery()?;
                let (template, max_zoom) = imagery.tile_source()?;
                Some(TileSource {
                    template,
                    max_zoom,
                    name: l.name().to_string(),
                    offset: imagery.imagery_offset(),
                })
            })
    }

    /// Fetch a picture of the imagery under `area` for extension
    /// `extension`, then tell it (it gets `None` when there is no tile
    /// imagery showing, or no tile could be fetched).
    pub(crate) fn request_extension_imagery(
        &mut self,
        extension: &str,
        area: Bounds,
        max_size: u32,
        cx: &mut Context<Self>,
    ) {
        let source = self.top_tile_source();
        let http = self.http.clone();
        let id = extension.to_string();
        crate::idle_task(true);
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move {
                    source.and_then(|source| fetch(http.as_ref(), &source, &area, max_size))
                })
                .await;
            crate::idle_task(false);
            let _ = this.update(cx, |this, cx| {
                this.call_extension(&id, move |ext, ctx| ext.ground_imagery(ctx, image), cx);
            });
        })
        .detach();
    }
}
