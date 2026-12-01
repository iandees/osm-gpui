//! The app side of layer protection (see
//! `osm_gpui::layers::osm_layer::LayerProtection`): a layer opened by a
//! Remote Control request can be locked against editing and marked do not
//! upload. Editing a locked layer and uploading a marked one each need an
//! explicit confirmation naming the layer and the reason; confirming lifts
//! that protection from the layer. The Layers panel shows a badge and has an
//! "Unlock" item to lift it without being asked.

use gpui::{AppContext as _, Context, Window};

use osm_gpui::layers::osm_layer::LayerProtection;
use osm_gpui::layers::{LayerId, MapLayer as _};
use osm_gpui::ui::layer_protection_dialog::{DialogEvent, LayerProtectionDialog, Purpose};
use osm_gpui::{i18n, tr};

use crate::dialogs::ProtectionPrompt;
use crate::{ClearLayerProtection, MapViewer};

/// Why a layer is protected, in words.
pub(crate) fn reason_text(protection: &LayerProtection) -> String {
    protection
        .reason
        .map(|r| i18n::tr_dynamic(&format!("layer_protection.reason.{r}")).to_string())
        .unwrap_or_default()
}

/// The badge the Layers panel shows for a protected layer.
pub(crate) fn badge_text(protection: &LayerProtection) -> Option<String> {
    if protection.locked {
        Some(tr!("layer_protection.badge_locked").to_string())
    } else if protection.no_upload {
        Some(tr!("layer_protection.badge_no_upload").to_string())
    } else {
        None
    }
}

impl MapViewer {
    fn osm_layer_protection(&self, id: LayerId) -> Option<(String, LayerProtection)> {
        let layer = self.layer_manager.find_layer(id)?;
        let osm = layer.as_osm()?;
        Some((layer.name().to_string(), osm.protection().clone()))
    }

    /// Change the protection of layer `id` (nothing happens for a layer that
    /// is gone or is not a data layer).
    pub(crate) fn set_layer_protection(&mut self, id: LayerId, protection: LayerProtection) {
        if let Some(osm) = self
            .layer_manager
            .find_layer_mut(id)
            .and_then(|l| l.as_osm_mut())
        {
            osm.set_protection(protection);
        }
    }

    /// Whether the edit that is about to happen meets a locked layer (the
    /// active one, or one that holds a selected object). If so the edit is
    /// refused, the status bar says why, and a confirmation is queued for
    /// the next frame; once confirmed the edit can be made again.
    pub(crate) fn refuse_locked_edit(&mut self) -> bool {
        let mut ids: Vec<LayerId> = self.active_layer.into_iter().collect();
        ids.extend(self.selected.iter().map(|f| f.layer_id));
        let locked = ids.into_iter().find_map(|id| {
            self.osm_layer_protection(id)
                .filter(|(_, p)| p.locked)
                .map(|(name, _)| (id, name))
        });
        let Some((id, name)) = locked else {
            return false;
        };
        if self.dialogs.pending_protection.is_none()
            && self.dialogs.layer_protection_dialog.is_none()
        {
            self.dialogs.pending_protection = Some(ProtectionPrompt::Edit(id));
        }
        self.set_status(tr!("layer_protection.locked_status", layer = name));
        true
    }

    /// The layers with changes that are marked do not upload.
    pub(crate) fn protected_upload_layers(&self) -> Vec<LayerId> {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .filter(|l| l.is_modified() && l.protection().no_upload)
            .map(|l| l.id())
            .collect()
    }

    /// Open the confirmation queued by [`refuse_locked_edit`] or by an
    /// upload, and the upload dialog again once an upload was confirmed.
    ///
    /// [`refuse_locked_edit`]: Self::refuse_locked_edit
    pub(crate) fn check_for_pending_protection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.layer_protection_dialog.is_some() {
            return;
        }
        if std::mem::take(&mut self.dialogs.reopen_upload) {
            self.open_upload_dialog(window, cx);
            return;
        }
        let Some(prompt) = self.dialogs.pending_protection.take() else {
            return;
        };
        let (purpose, title, message, confirm) = match &prompt {
            ProtectionPrompt::Edit(id) => {
                let Some((name, protection)) = self.osm_layer_protection(*id) else {
                    return;
                };
                (
                    Purpose::Edit,
                    tr!("layer_protection.edit.title"),
                    tr!(
                        "layer_protection.edit.message",
                        layer = name,
                        reason = reason_text(&protection)
                    ),
                    tr!("layer_protection.edit.confirm"),
                )
            }
            ProtectionPrompt::Upload(ids) => {
                let entries: Vec<String> = ids
                    .iter()
                    .filter_map(|id| self.osm_layer_protection(*id))
                    .map(|(name, p)| format!("\"{name}\" ({})", reason_text(&p)))
                    .collect();
                if entries.is_empty() {
                    return;
                }
                (
                    Purpose::Upload,
                    tr!("layer_protection.upload.title"),
                    tr!(
                        "layer_protection.upload.message",
                        layers = entries.join("; ")
                    ),
                    tr!("layer_protection.upload.confirm"),
                )
            }
        };
        let dialog = cx.new(|cx| {
            LayerProtectionDialog::new(
                purpose,
                title,
                message,
                confirm,
                tr!("dialog.cancel"),
                window,
                cx,
            )
        });
        cx.subscribe(
            &dialog,
            |this: &mut Self, _entity, event: &DialogEvent, cx| {
                this.dialogs.layer_protection_dialog = None;
                let prompt = this.dialogs.active_protection.take();
                if let (DialogEvent::Confirmed, Some(prompt)) = (event, prompt) {
                    this.lift_protection(&prompt);
                }
                cx.notify();
            },
        )
        .detach();
        self.dialogs.active_protection = Some(prompt);
        self.dialogs.layer_protection_dialog = Some(dialog);
        cx.notify();
    }

    /// The user confirmed: lift what stood in the way of `prompt`.
    fn lift_protection(&mut self, prompt: &ProtectionPrompt) {
        match prompt {
            ProtectionPrompt::Edit(id) => {
                if let Some((_, mut p)) = self.osm_layer_protection(*id) {
                    p.locked = false;
                    self.set_layer_protection(*id, p);
                }
            }
            ProtectionPrompt::Upload(ids) => {
                for id in ids {
                    if let Some((_, mut p)) = self.osm_layer_protection(*id) {
                        p.no_upload = false;
                        self.set_layer_protection(*id, p);
                    }
                }
                self.dialogs.reopen_upload = true;
            }
        }
    }

    /// The `ProtectLayer` action (scripts): protect the layer as a request
    /// from a web page would.
    pub(crate) fn on_protect_layer(
        &mut self,
        action: &crate::ProtectLayer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .layer_manager
            .layers()
            .get(action.index)
            .map(|l| l.id())
        {
            let protection = LayerProtection {
                locked: action.locked,
                no_upload: action.no_upload,
                no_download: false,
                reason: Some("remote"),
            };
            self.set_layer_protection(id, protection);
            cx.notify();
        }
    }

    /// Layers panel > Unlock: lift every protection of the layer.
    pub(crate) fn on_clear_layer_protection(
        &mut self,
        action: &ClearLayerProtection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .layer_manager
            .layers()
            .get(action.index)
            .map(|l| l.id())
        {
            self.set_layer_protection(id, LayerProtection::default());
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use gpui::TestAppContext;
    use osm_gpui::coordinates::LatLon;
    use osm_gpui::edit_mode::EditMode;

    fn protect(view: &mut MapViewer, id: LayerId, locked: bool, no_upload: bool) {
        view.set_layer_protection(
            id,
            LayerProtection {
                locked,
                no_upload,
                no_download: false,
                reason: Some("remote"),
            },
        );
    }

    #[test]
    fn the_badge_names_the_strongest_protection() {
        let mut p = LayerProtection::default();
        assert_eq!(badge_text(&p), None);
        p.no_upload = true;
        assert_eq!(badge_text(&p).as_deref(), Some("do not upload"));
        p.locked = true;
        assert_eq!(badge_text(&p).as_deref(), Some("locked"));
        assert!(reason_text(&LayerProtection {
            reason: Some("historic"),
            ..Default::default()
        })
        .contains("old version"));
        assert_eq!(reason_text(&LayerProtection::default()), "");
    }

    #[gpui::test]
    fn editing_a_locked_layer_asks_and_confirming_unlocks_it(cx: &mut TestAppContext) {
        let window = osm_window(cx, "Boundary", empty_data(), EditMode::Select);
        window
            .update(cx, |view, window, cx| {
                let id = view.active_layer.unwrap();
                // Free to edit before.
                assert!(!view.refuse_edit_during_upload());
                protect(view, id, true, true);
                assert!(view.refuse_edit_during_upload());
                assert_eq!(
                    view.dialogs.pending_protection,
                    Some(ProtectionPrompt::Edit(id))
                );
                let status = view.status_message.as_ref().unwrap().0.to_string();
                assert!(status.contains("Boundary"), "{status}");
                view.check_for_pending_protection(window, cx);
                let dialog = view.dialogs.layer_protection_dialog.clone().unwrap();
                let text = dialog.read(cx).message().to_string();
                assert!(
                    text.contains("Boundary") && text.contains("web page"),
                    "{text}"
                );
                // Nothing was lifted by asking.
                assert!(view.osm_layer_protection(id).unwrap().1.locked);
                dialog.update(cx, |d, cx| d.confirm(cx));
            })
            .unwrap();
        window
            .update(cx, |view, _window, _cx| {
                let id = view.active_layer.unwrap();
                let (_, p) = view.osm_layer_protection(id).unwrap();
                assert!(!p.locked, "confirming lifts the lock");
                assert!(p.no_upload, "but not the other protections");
                assert!(view.dialogs.layer_protection_dialog.is_none());
                assert!(!view.refuse_edit_during_upload());
            })
            .unwrap();
    }

    #[gpui::test]
    fn cancelling_leaves_the_layer_locked(cx: &mut TestAppContext) {
        let window = osm_window(cx, "Boundary", empty_data(), EditMode::Select);
        window
            .update(cx, |view, window, cx| {
                let id = view.active_layer.unwrap();
                protect(view, id, true, false);
                assert!(view.refuse_edit_during_upload());
                view.check_for_pending_protection(window, cx);
                let dialog = view.dialogs.layer_protection_dialog.clone().unwrap();
                dialog.update(cx, |d, cx| d.cancel(cx));
            })
            .unwrap();
        window
            .update(cx, |view, _window, _cx| {
                let id = view.active_layer.unwrap();
                assert!(view.osm_layer_protection(id).unwrap().1.locked);
                assert!(view.refuse_edit_during_upload());
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_do_not_upload_layer_is_never_silently_uploaded(cx: &mut TestAppContext) {
        let window = osm_window(cx, "Boundary", empty_data(), EditMode::Select);
        window
            .update(cx, |view, window, cx| {
                let id = view.active_layer.unwrap();
                // A change to upload.
                view.layer_manager
                    .find_layer_mut(id)
                    .and_then(|l| l.as_editable_mut())
                    .unwrap()
                    .add_node(LatLon::new(LAT, LON));
                assert!(view.has_uploadable_changes());
                assert!(view.protected_upload_layers().is_empty());
                protect(view, id, false, true);
                assert_eq!(view.protected_upload_layers(), vec![id]);

                // The upload does not open; the question comes first.
                view.open_upload_dialog_as(Some("someone"), window, cx);
                assert!(view.dialogs.upload_dialog.is_none());
                assert_eq!(
                    view.dialogs.pending_protection,
                    Some(ProtectionPrompt::Upload(vec![id]))
                );
                view.check_for_pending_protection(window, cx);
                let dialog = view.dialogs.layer_protection_dialog.clone().unwrap();
                assert_eq!(dialog.read(cx).purpose(), Purpose::Upload);
                let text = dialog.read(cx).message().to_string();
                assert!(
                    text.contains("Boundary") && text.contains("do not upload"),
                    "{text}"
                );
                dialog.update(cx, |d, cx| d.cancel(cx));
            })
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                // Cancelled: still protected, still no upload dialog.
                assert_eq!(view.protected_upload_layers().len(), 1);
                assert!(view.dialogs.upload_dialog.is_none());
                assert!(!view.dialogs.reopen_upload);
                view.open_upload_dialog_as(Some("someone"), window, cx);
                view.check_for_pending_protection(window, cx);
                let dialog = view.dialogs.layer_protection_dialog.clone().unwrap();
                dialog.update(cx, |d, cx| d.confirm(cx));
            })
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                // Confirmed: the flag is lifted and the upload dialog follows.
                assert!(view.protected_upload_layers().is_empty());
                // (A frame drawn meanwhile may already have reopened it.)
                view.check_for_pending_protection(window, cx);
                // The upload went on as it would have: to the review dialog,
                // or to sign-in when there is no login (as in a test).
                assert!(
                    view.dialogs.upload_dialog.is_some() || view.dialogs.sign_in_dialog.is_some()
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_unlock_action_lifts_every_protection(cx: &mut TestAppContext) {
        let window = osm_window(cx, "Boundary", empty_data(), EditMode::Select);
        window
            .update(cx, |view, window, cx| {
                let id = view.active_layer.unwrap();
                protect(view, id, true, true);
                view.on_clear_layer_protection(&ClearLayerProtection { index: 0 }, window, cx);
                assert!(!view.osm_layer_protection(id).unwrap().1.is_any());
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_script_action_protects_a_layer(cx: &mut TestAppContext) {
        let window = osm_window(cx, "Boundary", empty_data(), EditMode::Select);
        window
            .update(cx, |view, window, cx| {
                let id = view.active_layer.unwrap();
                view.on_protect_layer(
                    &crate::ProtectLayer {
                        index: 0,
                        locked: true,
                        no_upload: false,
                    },
                    window,
                    cx,
                );
                let (_, p) = view.osm_layer_protection(id).unwrap();
                assert!(p.locked && !p.no_upload);
            })
            .unwrap();
    }
}
