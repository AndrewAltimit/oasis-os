//! Per-frame SDI sync: icon objects, z bands, selection/hover highlights.

use super::vector_icons::has_container;
use super::{DashboardState, IconGeometry};
use crate::active_theme::ActiveTheme;
use crate::backend::{Color, SdiBackend};
use crate::error::Result;
use crate::sdi::SdiRegistry;
use crate::sdi::helpers::hide_objects;

/// Base-layer z for dashboard icons: above the skin's layout chrome
/// (auto z stays in low single digits) and the selection highlight
/// (`FREE_ICON_Z - 10`), below the overlay pass (bars, start menu).
const FREE_ICON_Z: i32 = 50;
/// z for the icon being dragged, raised above its siblings.
const FREE_ICON_DRAG_Z: i32 = 60;
/// Hover highlight opacity relative to the selection highlight colour.
const HOVER_HIGHLIGHT_ALPHA_PCT: u16 = 45;
/// Selection and hover highlight objects.
const HIGHLIGHT_NAMES: [&str; 2] = ["cursor_highlight", "hover_highlight"];

/// `(x, y, w, h)` of a highlight.
type HighlightRect = (i32, i32, u32, u32);

impl DashboardState {
    /// Synchronize SDI objects to reflect current dashboard state.
    /// Creates/updates icons (style-dependent), text labels, and cursor highlight.
    ///
    /// Accepts an `ActiveTheme` for skin-driven colors. Pass
    /// `&ActiveTheme::default()` for legacy behaviour.
    pub fn update_sdi(&mut self, sdi: &mut SdiRegistry, at: &ActiveTheme) {
        self.fit_free_cells(at);
        let page_apps = self.current_page_apps();
        let slide_offset = self.slide_offset(at);
        let origins = self.page_cell_origins();

        for (i, names) in self.icon_names.iter().enumerate() {
            for name in names.all() {
                if !sdi.contains(name) {
                    sdi.create(name);
                }
            }

            let (Some(app), Some(&(ox, oy))) = (page_apps.get(i), origins.get(i)) else {
                hide_objects(sdi, &names.all());
                continue;
            };

            let cell_x = ox + slide_offset;
            let (ix, iy) = self.icon_origin(i, (cell_x, oy), at);
            let geo = IconGeometry {
                ix,
                iy,
                icon_w: at.icon_width,
                icon_h: at.icon_height,
                cell_x,
                text_pad: at.icon_label_pad,
                left_align: self.config.left_align_icons,
                lift: self.hover_lift_px(i, at),
                selected: i == self.selected,
            };
            match at.icon.style.as_str() {
                "card" => self.draw_card_icon(sdi, at, names, geo, app),
                "circle" => self.draw_circle_icon(sdi, at, names, geo, app),
                "vector" => self.draw_vector_icon(sdi, at, names, geo, i, app),
                _ => self.draw_document_icon(sdi, at, names, geo, i, app),
            }

            // Lift icons into an explicit z band above the skin's
            // base-layer chrome (layout objects take single-digit auto z)
            // and the selection/hover highlights, with a dragged icon
            // raised above its siblings so it stays visible while crossing
            // them.
            let z = if self.drag_index == Some(i) {
                FREE_ICON_DRAG_Z
            } else {
                FREE_ICON_Z
            };
            for name in names.all() {
                if let Ok(obj) = sdi.get_mut(name) {
                    obj.z = z;
                }
            }
            // Label backing goes below the text: at an equal z the shadow
            // painted over the glyphs it is meant to lift.
            for (name, below) in [(&names.plate, 2), (&names.shadow, 1), (&names.shadow2, 1)] {
                if let Ok(obj) = sdi.get_mut(name) {
                    obj.z = z - below;
                }
            }
        }

        self.update_highlights(sdi, at, &origins, slide_offset);
    }

    /// Themed highlight behind the selected icon (skin `cursor_style`:
    /// "stroke" outlines it, "fill" paints a backdrop, "none" disables),
    /// in grid and free layouts alike so d-pad users always see the
    /// selection. A fainter copy marks the pointer-hovered icon.
    ///
    /// Returns `(rect, color)` for the selected and the hovered icon.
    fn highlights(
        &self,
        at: &ActiveTheme,
        origins: &[(i32, i32)],
        slide_offset: i32,
    ) -> [(Option<HighlightRect>, Color); 2] {
        // A container reaches past the icon's own box; go around it.
        let contained = at.icon.style == "vector" && has_container(at);
        let reach = if contained {
            i32::from(at.icon.container_padding)
        } else {
            0
        };
        let pad = self.config.cursor_pad.max(0) + reach;
        let rect = |i: usize| -> Option<HighlightRect> {
            if at.icon.cursor_style == "none" || self.drag_index.is_some() {
                return None;
            }
            let &(ox, oy) = origins.get(i)?;
            let (ix, iy) = self.icon_origin(i, (ox + slide_offset, oy), at);
            Some((
                ix - pad,
                iy - pad,
                at.icon_width + 2 * pad as u32,
                at.icon_height + 2 * pad as u32,
            ))
        };
        let hovered = self.hover_index.filter(|&h| h != self.selected);
        let c = at.icon.cursor_color;
        let hover_alpha = (u16::from(c.a) * HOVER_HIGHLIGHT_ALPHA_PCT / 100) as u8;
        [
            (rect(self.selected), c),
            (hovered.and_then(rect), c.with_alpha(hover_alpha)),
        ]
    }

    /// Sync the highlight objects. Vector icons are painted after the base
    /// pass and the skin's background layers, which would cover the
    /// highlight, so there the objects stay transparent (they still tell the
    /// dirty tracking that the selection moved) and
    /// [`Self::draw_highlights`] paints.
    fn update_highlights(
        &self,
        sdi: &mut SdiRegistry,
        at: &ActiveTheme,
        origins: &[(i32, i32)],
        slide_offset: i32,
    ) {
        let vector = at.icon.style == "vector";
        let highlights = self.highlights(at, origins, slide_offset);
        for (i, (name, (rect, color))) in HIGHLIGHT_NAMES.into_iter().zip(highlights).enumerate() {
            if !sdi.contains(name) {
                sdi.create(name);
            }
            let Ok(cursor) = sdi.get_mut(name) else {
                continue;
            };
            let Some((x, y, w, h)) = rect else {
                cursor.visible = false;
                continue;
            };
            cursor.visible = true;
            cursor.x = x;
            cursor.y = y;
            cursor.w = w;
            cursor.h = h;
            cursor.z = FREE_ICON_Z - 10 - i as i32;
            cursor.text = None;
            cursor.border_radius = Some(at.icon.cursor_border_radius);
            cursor.color = Color::rgba(0, 0, 0, 0);
            cursor.stroke_width = None;
            cursor.stroke_color = None;
            if vector {
                continue;
            }
            if at.icon.cursor_style == "fill" {
                cursor.color = color;
            } else {
                cursor.stroke_width = Some(at.icon.cursor_stroke_width);
                cursor.stroke_color = Some(color);
            }
        }
    }

    /// Paint the highlights under the vector icons.
    pub(super) fn draw_highlights(
        &self,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
        origins: &[(i32, i32)],
        slide_offset: i32,
    ) -> Result<()> {
        let radius = at.icon.cursor_border_radius;
        for (rect, color) in self.highlights(at, origins, slide_offset) {
            let Some((x, y, w, h)) = rect else {
                continue;
            };
            if at.icon.cursor_style == "fill" {
                backend.fill_rounded_rect(x, y, w, h, radius, color)?;
            } else {
                let width = at.icon.cursor_stroke_width;
                backend.stroke_rounded_rect(x, y, w, h, radius, width, color)?;
            }
        }
        Ok(())
    }

    /// Hide all dashboard SDI objects.
    pub fn hide_sdi(&self, sdi: &mut SdiRegistry) {
        for names in &self.icon_names {
            hide_objects(sdi, &names.all());
        }
        hide_objects(sdi, &HIGHLIGHT_NAMES);
    }
}
