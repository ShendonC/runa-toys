use crate::screen::draw_text_str;
use crate::theme::{
    create_mono_font, create_ui_font, rgb, ACCENT_AMBER_RGB, ACCENT_GOLD_RGB, BG_ELEVATED_RGB,
    BG_HOVER_RGB, BG_SURFACE_RGB, BG_VOID_RGB, BORDER_STRONG_RGB, BORDER_SUBTLE_RGB,
    STATUS_DANGER_RGB, WEIGHT_BOLD, WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GdiFlush, SelectObject, SetBkMode, SetTextColor, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC, HFONT, TRANSPARENT,
};

// ============================================================================
// Runa Suite Obsidian OLED 90/10 + Solar Cyber Gold (Canonical theme.rs SSOT)
// ============================================================================

pub const COL_GLASS_BG: (u8, u8, u8, u8) =
    (BG_SURFACE_RGB.0, BG_SURFACE_RGB.1, BG_SURFACE_RGB.2, 248); // #0D0F1A Obsidian OLED
pub const COL_POPUP_BG: (u8, u8, u8, u8) =
    (BG_ELEVATED_RGB.0, BG_ELEVATED_RGB.1, BG_ELEVATED_RGB.2, 252); // #131626 Elevated
pub const COL_BORDER: (u8, u8, u8, u8) =
    (BORDER_STRONG_RGB.0, BORDER_STRONG_RGB.1, BORDER_STRONG_RGB.2, 235); // #2E3759
pub const COL_BEVEL_TOP: (u8, u8, u8, u8) = (248, 250, 252, 18);
pub const COL_HOVER_BG: (u8, u8, u8, u8) =
    (BG_HOVER_RGB.0, BG_HOVER_RGB.1, BG_HOVER_RGB.2, 242); // #1D2238
pub const COL_ACTIVE_BG: (u8, u8, u8, u8) = (36, 42, 68, 250);
pub const COL_SUBTLE_BG: (u8, u8, u8, u8) =
    (BG_ELEVATED_RGB.0, BG_ELEVATED_RGB.1, BG_ELEVATED_RGB.2, 244); // #131626
pub const COL_KBD_BG: (u8, u8, u8, u8) =
    (BG_VOID_RGB.0, BG_VOID_RGB.1, BG_VOID_RGB.2, 248); // #06070D keycap pill
pub const COL_SEP: (u8, u8, u8, u8) =
    (BORDER_SUBTLE_RGB.0, BORDER_SUBTLE_RGB.1, BORDER_SUBTLE_RGB.2, 235); // #1F253D

pub const COL_GOLD: (u8, u8, u8, u8) =
    (ACCENT_GOLD_RGB.0, ACCENT_GOLD_RGB.1, ACCENT_GOLD_RGB.2, 255); // #FBBF24
pub const COL_GOLD_HOVER: (u8, u8, u8, u8) = (253, 210, 82, 255);
pub const COL_GOLD_SPLIT: (u8, u8, u8, u8) =
    (ACCENT_AMBER_RGB.0, ACCENT_AMBER_RGB.1, ACCENT_AMBER_RGB.2, 255); // #F59E0B
pub const COL_INK_ON_GOLD: (u8, u8, u8, u8) =
    (BG_VOID_RGB.0, BG_VOID_RGB.1, BG_VOID_RGB.2, 255); // #06070D (Brand Bible inversion)

pub const COL_INK_PRIMARY: (u8, u8, u8, u8) = (248, 250, 252, 255); // #F8FAFC (19.23:1 AAA)
pub const COL_ICON_IDLE: (u8, u8, u8, u8) = (184, 194, 217, 255); // #B8C2D9 (11.26:1 AAA)
pub const COL_INK_SECONDARY: (u8, u8, u8, u8) = (184, 194, 217, 255); // #B8C2D9
pub const COL_INK_MUTED: (u8, u8, u8, u8) = (138, 149, 176, 255); // #8A95B0 (7.0:1 AAA)
pub const COL_INK_DISABLED: (u8, u8, u8, u8) = (92, 102, 128, 255); // #5C6680
pub const COL_DANGER: (u8, u8, u8, u8) =
    (STATUS_DANGER_RGB.0, STATUS_DANGER_RGB.1, STATUS_DANGER_RGB.2, 255); // #F43F5E
pub const COL_DANGER_HOVER_BG: (u8, u8, u8, u8) = (68, 22, 34, 240);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudIcon {
    ShapeRect,
    ShapeWindow,
    ShapeFullScreen,
    ShapeFreeform,
    QuickMarkup,
    Eyedropper,
    Ocr,
    Close,
    Copy,
    Save,
    Pin,
    SelectCursor,
    Pen,
    Highlighter,
    ToolRect,
    ToolEllipse,
    ToolArrow,
    ToolLine,
    ToolText,
    ToolStep,
    ToolBlur,
    Eraser,
    Undo,
    Redo,
    Trash,
    CaretDown,
    Check,
}

struct PendingText {
    rc: RECT,
    text: String,
    font_px: i32,
    weight: i32,
    mono: bool,
    align: DRAW_TEXT_FORMAT,
    color: (u8, u8, u8),
}

/// Offscreen anti-aliased HUD canvas backed by tiny-skia, composited onto the BGRA overlay
/// backbuffer with native Windows ClearType text flushed directly onto the panel surface.
pub struct HudCanvas {
    pub ox: i32,
    pub oy: i32,
    pub pixmap: Pixmap,
    texts: Vec<PendingText>,
}

impl HudCanvas {
    pub fn new(ox: i32, oy: i32, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let pixmap = Pixmap::new(width as u32, height as u32)?;
        Some(Self {
            ox,
            oy,
            pixmap,
            texts: Vec::new(),
        })
    }

    pub fn for_rect(rc: RECT, margin: i32) -> Option<Self> {
        let m = margin.max(0);
        Self::new(
            rc.left - m,
            rc.top - m,
            (rc.right - rc.left) + m * 2,
            (rc.bottom - rc.top) + m * 2,
        )
    }

    #[inline]
    fn lx(&self, x: i32) -> f32 {
        (x - self.ox) as f32
    }

    #[inline]
    fn ly(&self, y: i32) -> f32 {
        (y - self.oy) as f32
    }

    /// Draws a floating Obsidian panel with soft offset drop shadow, crisp hairline border,
    /// and a subtle 1px top specular edge (matches Linear / Raycast / CleanShot X depth).
    pub fn draw_floating_panel(&mut self, rc: RECT, radius: f32, bg: (u8, u8, u8, u8)) {
        let x = self.lx(rc.left);
        let y = self.ly(rc.top);
        let w = (rc.right - rc.left) as f32;
        let h = (rc.bottom - rc.top) as f32;

        // 3-layer soft offset drop shadow (key + ambient, zero colored halo)
        let shadow_layers: [(f32, f32, f32, u8); 3] = [
            (0.0, 8.0, 9.0, 26),
            (0.0, 5.0, 5.0, 40),
            (0.0, 2.0, 2.0, 58),
        ];
        for (dx, dy, spread, alpha) in shadow_layers {
            if let Some(p) = rounded_rect_path(
                x - spread + dx,
                y - spread * 0.4 + dy,
                w + spread * 2.0,
                h + spread * 1.4,
                radius + spread * 0.65,
            ) {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(Color::from_rgba8(2, 3, 8, alpha));
                self.pixmap
                    .fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }

        // Translucent frosted panel body
        if let Some(p) = rounded_rect_path(x, y, w, h, radius) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(bg));
            self.pixmap
                .fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
        }

        // Subtle 1px top highlight bevel
        let mut bevel = PathBuilder::new();
        bevel.move_to(x + radius, y + 1.0);
        bevel.line_to(x + w - radius, y + 1.0);
        if let Some(bp) = bevel.finish() {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(COL_BEVEL_TOP));
            let st = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&bp, &paint, &st, Transform::identity(), None);
        }

        // Crisp 1px outer border
        if let Some(p) = rounded_rect_path(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(COL_BORDER));
            let st = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&p, &paint, &st, Transform::identity(), None);
        }
    }

    pub fn fill_rounded_rect(
        &mut self,
        rc: RECT,
        radius: f32,
        fill: (u8, u8, u8, u8),
        border: Option<(u8, u8, u8, u8)>,
    ) {
        let x = self.lx(rc.left);
        let y = self.ly(rc.top);
        let w = (rc.right - rc.left) as f32;
        let h = (rc.bottom - rc.top) as f32;
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        if let Some(p) = rounded_rect_path(x, y, w, h, radius) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(fill));
            self.pixmap
                .fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
        }
        if let Some(bc) = border {
            if let Some(p) = rounded_rect_path(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius) {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(rgba_to_skia(bc));
                let st = Stroke {
                    width: 1.0,
                    ..Stroke::default()
                };
                self.pixmap
                    .stroke_path(&p, &paint, &st, Transform::identity(), None);
            }
        }
    }

    /// Unified split CTA pill (left main action + right caret cap joined seamlessly).
    pub fn draw_split_cta(
        &mut self,
        left_rc: RECT,
        right_rc: RECT,
        radius: f32,
        left_fill: (u8, u8, u8, u8),
        right_fill: (u8, u8, u8, u8),
    ) {
        let full = RECT {
            left: left_rc.left,
            top: left_rc.top,
            right: right_rc.right,
            bottom: right_rc.bottom,
        };
        self.fill_rounded_rect(full, radius, left_fill, None);

        // Right cap with right-only rounded corners
        let rx = self.lx(right_rc.left);
        let ry = self.ly(right_rc.top);
        let rw = (right_rc.right - right_rc.left) as f32;
        let rh = (right_rc.bottom - right_rc.top) as f32;
        if let Some(p) = right_rounded_rect_path(rx, ry, rw, rh, radius) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(right_fill));
            self.pixmap
                .fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
        }

        // Hairline internal divider between Copy and dropdown arrow
        let mut pb = PathBuilder::new();
        pb.move_to(rx + 0.5, ry + 5.0);
        pb.line_to(rx + 0.5, ry + rh - 5.0);
        if let Some(p) = pb.finish() {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(Color::from_rgba8(11, 13, 21, 56));
            let st = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&p, &paint, &st, Transform::identity(), None);
        }
    }

    /// Active indicator dot centered near the bottom edge of a selected tool button.
    pub fn draw_active_dot(&mut self, rc: RECT, color: (u8, u8, u8, u8), scale: f32) {
        let cx = (self.lx(rc.left) + self.lx(rc.right)) * 0.5;
        let cy = self.ly(rc.bottom) - 3.0 * scale;
        if let Some(c) = PathBuilder::from_circle(cx, cy, 1.8 * scale) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(color));
            self.pixmap
                .fill_path(&c, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    pub fn draw_vsep(&mut self, x: i32, y1: i32, y2: i32) {
        let lx = self.lx(x) + 0.5;
        let mut pb = PathBuilder::new();
        pb.move_to(lx, self.ly(y1));
        pb.line_to(lx, self.ly(y2));
        if let Some(p) = pb.finish() {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(COL_SEP));
            let st = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&p, &paint, &st, Transform::identity(), None);
        }
    }

    /// Silky anti-aliased Figma/Linear-style color swatch circle with recessed outer ring when active.
    pub fn draw_color_swatch(
        &mut self,
        rc: RECT,
        col: (u8, u8, u8),
        active: bool,
        hovered: bool,
        scale: f32,
    ) {
        let cx = (self.lx(rc.left) + self.lx(rc.right)) * 0.5;
        let cy = (self.ly(rc.top) + self.ly(rc.bottom)) * 0.5;
        let outer_r = ((rc.right - rc.left).min(rc.bottom - rc.top) as f32 * 0.5) - 1.5 * scale;
        let dot_r = if active { outer_r - 2.6 * scale } else { outer_r - 1.4 * scale };

        if active {
            if let Some(ring) = PathBuilder::from_circle(cx, cy, outer_r) {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(Color::from_rgba8(248, 250, 252, 235));
                let st = Stroke {
                    width: 1.5 * scale,
                    ..Stroke::default()
                };
                self.pixmap
                    .stroke_path(&ring, &paint, &st, Transform::identity(), None);
            }
        } else if hovered {
            if let Some(ring) = PathBuilder::from_circle(cx, cy, outer_r) {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(Color::from_rgba8(176, 187, 212, 160));
                let st = Stroke {
                    width: 1.2 * scale,
                    ..Stroke::default()
                };
                self.pixmap
                    .stroke_path(&ring, &paint, &st, Transform::identity(), None);
            }
        }

        if let Some(dot) = PathBuilder::from_circle(cx, cy, dot_r.max(3.0)) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(Color::from_rgba8(col.0, col.1, col.2, 255));
            self.pixmap
                .fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);

            // Subtle hairline border so very dark or very white swatches stay distinct on dark glass
            let is_very_dark = col.0 < 45 && col.1 < 45 && col.2 < 45;
            let mut bpaint = Paint::default();
            bpaint.anti_alias = true;
            bpaint.set_color(if is_very_dark {
                Color::from_rgba8(148, 163, 192, 165)
            } else {
                Color::from_rgba8(255, 255, 255, 48)
            });
            let st = Stroke {
                width: if is_very_dark { 1.15 * scale } else { 0.9 * scale },
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&dot, &bpaint, &st, Transform::identity(), None);
        }
    }

    pub fn draw_circle_dot(&mut self, cx: i32, cy: i32, radius: f32, color: (u8, u8, u8, u8)) {
        if let Some(c) = PathBuilder::from_circle(self.lx(cx), self.ly(cy), radius) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(rgba_to_skia(color));
            self.pixmap
                .fill_path(&c, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    pub fn draw_slash_circle(&mut self, cx: i32, cy: i32, radius: f32, color: (u8, u8, u8, u8), scale: f32) {
        let fx = self.lx(cx);
        let fy = self.ly(cy);
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(rgba_to_skia(color));
        let st = Stroke {
            width: 1.4 * scale,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        if let Some(c) = PathBuilder::from_circle(fx, fy, radius) {
            self.pixmap
                .stroke_path(&c, &paint, &st, Transform::identity(), None);
        }
        let d = radius * 0.68;
        let mut pb = PathBuilder::new();
        pb.move_to(fx - d, fy + d);
        pb.line_to(fx + d, fy - d);
        if let Some(p) = pb.finish() {
            self.pixmap
                .stroke_path(&p, &paint, &st, Transform::identity(), None);
        }
    }

    /// Draws cohesive Lucide-style anti-aliased vector icons on a 16x16 optical coordinate system.
    pub fn draw_icon(&mut self, rc: RECT, icon: HudIcon, color: (u8, u8, u8, u8), scale: f32) {
        let cx = (self.lx(rc.left) + self.lx(rc.right)) * 0.5;
        let cy = (self.ly(rc.top) + self.ly(rc.bottom)) * 0.5;
        let u = scale.clamp(0.85, 2.5);
        let ox = cx - 8.0 * u;
        let oy = cy - 8.0 * u;
        let pt = |gx: f32, gy: f32| (ox + gx * u, oy + gy * u);

        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(rgba_to_skia(color));
        let st = Stroke {
            width: 1.65 * u,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        let st_thin = Stroke {
            width: 1.35 * u,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };

        let stroke_p = |pm: &mut Pixmap, pb: PathBuilder, s: &Stroke| {
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &paint, s, Transform::identity(), None);
            }
        };

        match icon {
            HudIcon::ShapeRect => {
                // Dashed crop corners
                let mut pb = PathBuilder::new();
                for (x0, y0, x1, y1, x2, y2) in [
                    (2.5, 5.5, 2.5, 2.5, 5.5, 2.5),
                    (10.5, 2.5, 13.5, 2.5, 13.5, 5.5),
                    (2.5, 10.5, 2.5, 13.5, 5.5, 13.5),
                    (10.5, 13.5, 13.5, 13.5, 13.5, 10.5),
                ] {
                    let (a, b) = pt(x0, y0);
                    let (c, d) = pt(x1, y1);
                    let (e, f) = pt(x2, y2);
                    pb.move_to(a, b);
                    pb.line_to(c, d);
                    pb.line_to(e, f);
                }
                stroke_p(&mut self.pixmap, pb, &st);
                if let Some(r) = rounded_rect_path(ox + 5.2 * u, oy + 5.2 * u, 5.6 * u, 5.6 * u, 1.2 * u) {
                    let mut p2 = paint.clone();
                    p2.set_color(Color::from_rgba8(color.0, color.1, color.2, 110));
                    self.pixmap
                        .fill_path(&r, &p2, FillRule::Winding, Transform::identity(), None);
                }
            }
            HudIcon::ShapeWindow => {
                if let Some(r) = rounded_rect_path(ox + 2.0 * u, oy + 2.8 * u, 12.0 * u, 10.4 * u, 2.0 * u) {
                    self.pixmap
                        .stroke_path(&r, &paint, &st, Transform::identity(), None);
                }
                let mut pb = PathBuilder::new();
                let (a, b) = pt(2.2, 6.2);
                let (c, d) = pt(13.8, 6.2);
                pb.move_to(a, b);
                pb.line_to(c, d);
                stroke_p(&mut self.pixmap, pb, &st_thin);
                for dx in [4.5, 6.6, 8.7] {
                    let (x, y) = pt(dx, 4.5);
                    if let Some(dot) = PathBuilder::from_circle(x, y, 0.7 * u) {
                        self.pixmap
                            .fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
            HudIcon::ShapeFullScreen => {
                if let Some(r) = rounded_rect_path(ox + 2.0 * u, oy + 2.5 * u, 12.0 * u, 8.5 * u, 1.6 * u) {
                    self.pixmap
                        .stroke_path(&r, &paint, &st, Transform::identity(), None);
                }
                let mut pb = PathBuilder::new();
                let (a, b) = pt(5.5, 13.5);
                let (c, d) = pt(10.5, 13.5);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(8.0, 11.0);
                let (g, h) = pt(8.0, 13.5);
                pb.move_to(e, f);
                pb.line_to(g, h);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::ShapeFreeform => {
                let mut pb = PathBuilder::new();
                let (x0, y0) = pt(4.5, 12.5);
                pb.move_to(x0, y0);
                let (c1x, c1y) = pt(1.5, 9.5);
                let (c2x, c2y) = pt(2.5, 4.0);
                let (p1x, p1y) = pt(7.5, 3.0);
                pb.cubic_to(c1x, c1y, c2x, c2y, p1x, p1y);
                let (c3x, c3y) = pt(13.0, 2.0);
                let (c4x, c4y) = pt(14.5, 8.0);
                let (p2x, p2y) = pt(11.0, 11.5);
                pb.cubic_to(c3x, c3y, c4x, c4y, p2x, p2y);
                let (c5x, c5y) = pt(8.8, 13.5);
                let (c6x, c6y) = pt(6.2, 14.0);
                pb.cubic_to(c5x, c5y, c6x, c6y, x0, y0);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::QuickMarkup => {
                // Clean edit-square + pen nib
                let mut pb = PathBuilder::new();
                let (a, b) = pt(8.5, 3.0);
                let (c, d) = pt(3.5, 3.0);
                let (e, f) = pt(3.5, 13.0);
                let (g, h) = pt(13.0, 13.0);
                let (i, j) = pt(13.0, 8.0);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.line_to(e, f);
                pb.line_to(g, h);
                pb.line_to(i, j);
                stroke_p(&mut self.pixmap, pb, &st);

                let mut pen = PathBuilder::new();
                let (p0, q0) = pt(7.5, 9.0);
                let (p1, q1) = pt(13.2, 3.3);
                pen.move_to(p0, q0);
                pen.line_to(p1, q1);
                stroke_p(&mut self.pixmap, pen, &st);
            }
            HudIcon::Eyedropper => {
                // Crisp Lucide-style pipette: fat rounded squeeze bulb, distinct flange collar, hollow tapered barrel
                let mut bulb = PathBuilder::new();
                let (b0, b1) = pt(10.7, 5.3);
                let (b2, b3) = pt(12.7, 3.3);
                bulb.move_to(b0, b1);
                bulb.line_to(b2, b3);
                let st_bulb = Stroke {
                    width: 3.7 * u,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                stroke_p(&mut self.pixmap, bulb, &st_bulb);

                let mut collar = PathBuilder::new();
                let (c0, c1) = pt(7.8, 3.6);
                let (c2, c3) = pt(12.4, 8.2);
                collar.move_to(c0, c1);
                collar.line_to(c2, c3);
                let st_collar = Stroke {
                    width: 1.75 * u,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                stroke_p(&mut self.pixmap, collar, &st_collar);

                let mut barrel = PathBuilder::new();
                let (p0, q0) = pt(8.8, 4.9);
                let (p1, q1) = pt(4.0, 9.7);
                let (p2, q2) = pt(3.3, 11.7);
                let (p3, q3) = pt(2.2, 13.8);
                let (p4, q4) = pt(4.3, 12.7);
                let (p5, q5) = pt(6.3, 12.0);
                let (p6, q6) = pt(11.1, 7.2);
                barrel.move_to(p0, q0);
                barrel.line_to(p1, q1);
                barrel.line_to(p2, q2);
                barrel.line_to(p3, q3);
                barrel.line_to(p4, q4);
                barrel.line_to(p5, q5);
                barrel.line_to(p6, q6);
                stroke_p(&mut self.pixmap, barrel, &st_thin);
            }
            HudIcon::Ocr => {
                let mut pb = PathBuilder::new();
                for (x0, y0, x1, y1, x2, y2) in [
                    (2.5, 5.2, 2.5, 2.5, 5.2, 2.5),
                    (10.8, 2.5, 13.5, 2.5, 13.5, 5.2),
                    (2.5, 10.8, 2.5, 13.5, 5.2, 13.5),
                    (10.8, 13.5, 13.5, 13.5, 13.5, 10.8),
                ] {
                    let (a, b) = pt(x0, y0);
                    let (c, d) = pt(x1, y1);
                    let (e, f) = pt(x2, y2);
                    pb.move_to(a, b);
                    pb.line_to(c, d);
                    pb.line_to(e, f);
                }
                for (y, x1) in [(6.0, 10.8), (8.2, 11.2), (10.4, 9.2)] {
                    let (a, b) = pt(5.0, y);
                    let (c, d) = pt(x1, y);
                    pb.move_to(a, b);
                    pb.line_to(c, d);
                }
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Close => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(4.2, 4.2);
                let (c, d) = pt(11.8, 11.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(11.8, 4.2);
                let (g, h) = pt(4.2, 11.8);
                pb.move_to(e, f);
                pb.line_to(g, h);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::Copy => {
                if let Some(r) = rounded_rect_path(ox + 5.5 * u, oy + 5.0 * u, 7.5 * u, 8.5 * u, 1.5 * u) {
                    self.pixmap
                        .stroke_path(&r, &paint, &st_thin, Transform::identity(), None);
                }
                let mut pb = PathBuilder::new();
                let (a, b) = pt(4.0, 10.8);
                let (c, d) = pt(3.0, 10.8);
                let (e, f) = pt(3.0, 3.0);
                let (g, h) = pt(10.0, 3.0);
                let (i, j) = pt(10.0, 3.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.line_to(e, f);
                pb.line_to(g, h);
                pb.line_to(i, j);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Save => {
                // Clean download-to-tray icon (modern, immediately recognizable)
                let mut pb = PathBuilder::new();
                let (a, b) = pt(8.0, 2.5);
                let (c, d) = pt(8.0, 10.2);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(5.0, 7.4);
                let (g, h) = pt(8.0, 10.4);
                let (i, j) = pt(11.0, 7.4);
                pb.move_to(e, f);
                pb.line_to(g, h);
                pb.line_to(i, j);
                let (t0, u0) = pt(2.8, 10.8);
                let (t1, u1) = pt(2.8, 13.2);
                let (t2, u2) = pt(13.2, 13.2);
                let (t3, u3) = pt(13.2, 10.8);
                pb.move_to(t0, u0);
                pb.line_to(t1, u1);
                pb.line_to(t2, u2);
                pb.line_to(t3, u3);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::Pin => {
                // Crisp angled thumbtack
                let mut pb = PathBuilder::new();
                let (a, b) = pt(9.2, 2.8);
                let (c, d) = pt(13.2, 6.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(10.0, 3.6);
                let (g, h) = pt(6.5, 7.0);
                let (i, j) = pt(4.8, 6.8);
                let (k, l) = pt(9.2, 11.2);
                let (m, n) = pt(9.0, 9.5);
                let (o, p) = pt(12.4, 6.0);
                pb.move_to(e, f);
                pb.line_to(g, h);
                pb.line_to(i, j);
                pb.line_to(k, l);
                pb.line_to(m, n);
                pb.line_to(o, p);
                let (n0, n1) = pt(7.0, 9.0);
                let (n2, n3) = pt(2.8, 13.2);
                pb.move_to(n0, n1);
                pb.line_to(n2, n3);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::SelectCursor => {
                let mut pb = PathBuilder::new();
                let (x0, y0) = pt(4.0, 2.5);
                let (x1, y1) = pt(4.0, 13.2);
                let (x2, y2) = pt(7.2, 10.2);
                let (x3, y3) = pt(12.4, 10.0);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.line_to(x3, y3);
                pb.close();
                if let Some(p) = pb.finish() {
                    self.pixmap
                        .stroke_path(&p, &paint, &st_thin, Transform::identity(), None);
                }
            }
            HudIcon::Pen => {
                let mut pb = PathBuilder::new();
                let (x0, y0) = pt(3.0, 13.0);
                let (x1, y1) = pt(4.2, 9.4);
                let (x2, y2) = pt(10.8, 2.8);
                let (x3, y3) = pt(13.2, 5.2);
                let (x4, y4) = pt(6.6, 11.8);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.line_to(x3, y3);
                pb.line_to(x4, y4);
                pb.close();
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Highlighter => {
                let mut pb = PathBuilder::new();
                let (x0, y0) = pt(3.2, 12.8);
                let (x1, y1) = pt(6.0, 12.8);
                let (x2, y2) = pt(13.0, 5.8);
                let (x3, y3) = pt(10.2, 3.0);
                let (x4, y4) = pt(3.2, 10.0);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.line_to(x3, y3);
                pb.line_to(x4, y4);
                pb.close();
                stroke_p(&mut self.pixmap, pb, &st_thin);
                let mut line = PathBuilder::new();
                let (a, b) = pt(2.6, 13.5);
                let (c, d) = pt(9.5, 13.5);
                line.move_to(a, b);
                line.line_to(c, d);
                stroke_p(&mut self.pixmap, line, &st_thin);
            }
            HudIcon::ToolRect => {
                if let Some(r) = rounded_rect_path(ox + 2.5 * u, oy + 3.5 * u, 11.0 * u, 9.0 * u, 1.8 * u) {
                    self.pixmap
                        .stroke_path(&r, &paint, &st, Transform::identity(), None);
                }
            }
            HudIcon::ToolEllipse => {
                if let Some(c) = PathBuilder::from_circle(cx, cy, 5.4 * u) {
                    self.pixmap
                        .stroke_path(&c, &paint, &st, Transform::identity(), None);
                }
            }
            HudIcon::ToolArrow => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(3.2, 12.8);
                let (c, d) = pt(12.6, 3.4);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(7.2, 3.4);
                let (g, h) = pt(12.6, 3.4);
                let (i, j) = pt(12.6, 8.8);
                pb.move_to(e, f);
                pb.line_to(g, h);
                pb.line_to(i, j);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::ToolLine => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(3.2, 12.8);
                let (c, d) = pt(12.8, 3.2);
                pb.move_to(a, b);
                pb.line_to(c, d);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::ToolText => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(3.5, 3.8);
                let (c, d) = pt(12.5, 3.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (e, f) = pt(8.0, 3.8);
                let (g, h) = pt(8.0, 12.8);
                pb.move_to(e, f);
                pb.line_to(g, h);
                let (i, j) = pt(5.8, 12.8);
                let (k, l) = pt(10.2, 12.8);
                pb.move_to(i, j);
                pb.line_to(k, l);
                stroke_p(&mut self.pixmap, pb, &st);
            }
            HudIcon::ToolStep => {
                if let Some(c) = PathBuilder::from_circle(cx, cy, 5.8 * u) {
                    self.pixmap
                        .stroke_path(&c, &paint, &st_thin, Transform::identity(), None);
                }
                let mut pb = PathBuilder::new();
                let (a, b) = pt(6.8, 6.4);
                let (c, d) = pt(8.2, 5.2);
                let (e, f) = pt(8.2, 10.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.line_to(e, f);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::ToolBlur => {
                // Clean 3x3 mosaic rounded squares with alternating opacity
                let cell = 2.9 * u;
                let step = 3.9 * u;
                let base_x = cx - step - cell * 0.5;
                let base_y = cy - step - cell * 0.5;
                for r in 0..3 {
                    for k in 0..3 {
                        let a = if (r + k) % 2 == 0 { color.3 } else { (color.3 as u16 * 95 / 255) as u8 };
                        let mut p2 = Paint::default();
                        p2.anti_alias = true;
                        p2.set_color(Color::from_rgba8(color.0, color.1, color.2, a));
                        if let Some(sq) = rounded_rect_path(
                            base_x + k as f32 * step,
                            base_y + r as f32 * step,
                            cell,
                            cell,
                            0.7 * u,
                        ) {
                            self.pixmap
                                .fill_path(&sq, &p2, FillRule::Winding, Transform::identity(), None);
                        }
                    }
                }
            }
            HudIcon::Eraser => {
                let mut pb = PathBuilder::new();
                let (x0, y0) = pt(6.5, 12.8);
                let (x1, y1) = pt(3.2, 9.5);
                let (x2, y2) = pt(8.8, 3.8);
                let (x3, y3) = pt(12.8, 7.8);
                let (x4, y4) = pt(7.8, 12.8);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.line_to(x3, y3);
                pb.line_to(x4, y4);
                pb.close();
                let (l0, m0) = pt(5.5, 12.8);
                let (l1, m1) = pt(13.2, 12.8);
                pb.move_to(l0, m0);
                pb.line_to(l1, m1);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Undo => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(4.0, 6.8);
                let (c, d) = pt(10.2, 6.8);
                let (ctrl_x, ctrl_y) = pt(13.2, 6.8);
                let (e, f) = pt(13.2, 9.8);
                let (ctrl2_x, ctrl2_y) = pt(13.2, 12.2);
                let (g, h) = pt(10.2, 12.2);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.quad_to(ctrl_x, ctrl_y, e, f);
                pb.quad_to(ctrl2_x, ctrl2_y, g, h);
                let (p0, q0) = pt(6.6, 4.2);
                let (p1, q1) = pt(3.8, 6.8);
                let (p2, q2) = pt(6.6, 9.4);
                pb.move_to(p0, q0);
                pb.line_to(p1, q1);
                pb.line_to(p2, q2);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Redo => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(12.0, 6.8);
                let (c, d) = pt(5.8, 6.8);
                let (ctrl_x, ctrl_y) = pt(2.8, 6.8);
                let (e, f) = pt(2.8, 9.8);
                let (ctrl2_x, ctrl2_y) = pt(2.8, 12.2);
                let (g, h) = pt(5.8, 12.2);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.quad_to(ctrl_x, ctrl_y, e, f);
                pb.quad_to(ctrl2_x, ctrl2_y, g, h);
                let (p0, q0) = pt(9.4, 4.2);
                let (p1, q1) = pt(12.2, 6.8);
                let (p2, q2) = pt(9.4, 9.4);
                pb.move_to(p0, q0);
                pb.line_to(p1, q1);
                pb.line_to(p2, q2);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Trash => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(3.0, 4.8);
                let (c, d) = pt(13.0, 4.8);
                pb.move_to(a, b);
                pb.line_to(c, d);
                let (h0, i0) = pt(6.0, 4.8);
                let (h1, i1) = pt(6.0, 3.0);
                let (h2, i2) = pt(10.0, 3.0);
                let (h3, i3) = pt(10.0, 4.8);
                pb.move_to(h0, i0);
                pb.line_to(h1, i1);
                pb.line_to(h2, i2);
                pb.line_to(h3, i3);
                let (b0, c0) = pt(4.4, 5.0);
                let (b1, c1) = pt(5.0, 13.0);
                let (b2, c2) = pt(11.0, 13.0);
                let (b3, c3) = pt(11.6, 5.0);
                pb.move_to(b0, c0);
                pb.line_to(b1, c1);
                pb.line_to(b2, c2);
                pb.line_to(b3, c3);
                let (f0, g0) = pt(6.8, 7.4);
                let (f1, g1) = pt(6.8, 10.8);
                pb.move_to(f0, g0);
                pb.line_to(f1, g1);
                let (f2, g2) = pt(9.2, 7.4);
                let (f3, g3) = pt(9.2, 10.8);
                pb.move_to(f2, g2);
                pb.line_to(f3, g3);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::CaretDown => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(5.2, 6.6);
                let (c, d) = pt(8.0, 9.6);
                let (e, f) = pt(10.8, 6.6);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.line_to(e, f);
                stroke_p(&mut self.pixmap, pb, &st_thin);
            }
            HudIcon::Check => {
                let mut pb = PathBuilder::new();
                let (a, b) = pt(3.8, 8.2);
                let (c, d) = pt(6.8, 11.2);
                let (e, f) = pt(12.2, 5.0);
                pb.move_to(a, b);
                pb.line_to(c, d);
                pb.line_to(e, f);
                stroke_p(&mut self.pixmap, pb, &st);
            }
        }
    }

    /// Queues crisp native ClearType Segoe UI text to render directly onto the composited panel.
    pub fn draw_text(
        &mut self,
        rc: RECT,
        text: &str,
        font_px: i32,
        bold: bool,
        centered: bool,
        color: (u8, u8, u8, u8),
    ) {
        if text.is_empty() {
            return;
        }
        self.texts.push(PendingText {
            rc,
            text: text.to_string(),
            font_px,
            weight: if bold { WEIGHT_BOLD } else { WEIGHT_SEMIBOLD },
            mono: false,
            align: if centered { DT_CENTER } else { DT_LEFT },
            color: (color.0, color.1, color.2),
        });
    }

    /// Queues crisp native ClearType Cascadia Mono text (matches Control Panel keycaps & metrics).
    pub fn draw_mono_text(
        &mut self,
        rc: RECT,
        text: &str,
        font_px: i32,
        bold: bool,
        centered: bool,
        color: (u8, u8, u8, u8),
    ) {
        if text.is_empty() {
            return;
        }
        self.texts.push(PendingText {
            rc,
            text: text.to_string(),
            font_px,
            weight: if bold { WEIGHT_BOLD } else { WEIGHT_SEMIBOLD },
            mono: true,
            align: if centered { DT_CENTER } else { DT_LEFT },
            color: (color.0, color.1, color.2),
        });
    }

    pub fn draw_mono_right(
        &mut self,
        rc: RECT,
        text: &str,
        font_px: i32,
        color: (u8, u8, u8, u8),
    ) {
        if text.is_empty() {
            return;
        }
        self.texts.push(PendingText {
            rc,
            text: text.to_string(),
            font_px,
            weight: WEIGHT_NORMAL,
            mono: true,
            align: DT_RIGHT,
            color: (color.0, color.1, color.2),
        });
    }

    /// Composites the anti-aliased tiny-skia vector layer onto `dst_bgra` and then renders all
    /// queued text directly into `hdc` with native Windows ClearType subpixel hinting (reusing HFONTs).
    pub unsafe fn composite_onto_hdc(
        &self,
        hdc: HDC,
        dst_bgra: &mut [u8],
        dst_w: i32,
        dst_h: i32,
    ) {
        self.composite_onto_bgra(dst_bgra, dst_w, dst_h);
        if self.texts.is_empty() || hdc.is_invalid() {
            return;
        }
        let _ = SetBkMode(hdc, TRANSPARENT);
        let mut cached_key: Option<(i32, i32, bool)> = None;
        let mut cached_font = HFONT::default();
        let mut orig_font = None;

        for item in &self.texts {
            let key = (item.font_px, item.weight, item.mono);
            if cached_key != Some(key) {
                let new_font = if item.mono {
                    create_mono_font(item.font_px, item.weight)
                } else {
                    create_ui_font(item.font_px, item.weight)
                };
                let prev = SelectObject(hdc, new_font);
                if orig_font.is_none() {
                    orig_font = Some(prev);
                }
                if !cached_font.is_invalid() {
                    let _ = DeleteObject(cached_font);
                }
                cached_font = new_font;
                cached_key = Some(key);
            }
            SetTextColor(hdc, rgb(item.color.0, item.color.1, item.color.2));
            let mut tr = item.rc;
            draw_text_str(
                hdc,
                &item.text,
                &mut tr,
                item.align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        if let Some(of) = orig_font {
            SelectObject(hdc, of);
        }
        if !cached_font.is_invalid() {
            let _ = DeleteObject(cached_font);
        }
        let _ = GdiFlush();
    }

    /// Alpha-blends this premultiplied RGBA tiny-skia HUD canvas directly onto a top-down 32bpp BGRA backbuffer.
    pub fn composite_onto_bgra(&self, dst_bgra: &mut [u8], dst_w: i32, dst_h: i32) {
        let src = self.pixmap.data();
        let sw = self.pixmap.width() as i32;
        let sh = self.pixmap.height() as i32;
        for y in 0..sh {
            let dy = self.oy + y;
            if dy < 0 || dy >= dst_h {
                continue;
            }
            let x_start = (-self.ox).max(0);
            let x_end = sw.min(dst_w - self.ox);
            if x_end <= x_start {
                continue;
            }
            for x in x_start..x_end {
                let s_idx = ((y * sw + x) * 4) as usize;
                let a = src[s_idx + 3] as u16;
                if a == 0 {
                    continue;
                }
                let d_idx = ((dy * dst_w + (self.ox + x)) * 4) as usize;
                if a == 255 {
                    dst_bgra[d_idx] = src[s_idx + 2];
                    dst_bgra[d_idx + 1] = src[s_idx + 1];
                    dst_bgra[d_idx + 2] = src[s_idx];
                    dst_bgra[d_idx + 3] = 255;
                } else {
                    let inv = 255 - a;
                    dst_bgra[d_idx] =
                        (src[s_idx + 2] as u16 + (dst_bgra[d_idx] as u16 * inv) / 255).min(255) as u8;
                    dst_bgra[d_idx + 1] =
                        (src[s_idx + 1] as u16 + (dst_bgra[d_idx + 1] as u16 * inv) / 255).min(255) as u8;
                    dst_bgra[d_idx + 2] =
                        (src[s_idx] as u16 + (dst_bgra[d_idx + 2] as u16 * inv) / 255).min(255) as u8;
                    dst_bgra[d_idx + 3] = 255;
                }
            }
        }
    }
}

#[inline]
fn blend_pixel_bgra(dst: &mut [u8], vw: i32, vh: i32, x: i32, y: i32, col: (u8, u8, u8, u8)) {
    if x < 0 || x >= vw || y < 0 || y >= vh || col.3 == 0 {
        return;
    }
    let idx = ((y * vw + x) * 4) as usize;
    let a = col.3 as u16;
    if a == 255 {
        dst[idx] = col.2;
        dst[idx + 1] = col.1;
        dst[idx + 2] = col.0;
        dst[idx + 3] = 255;
    } else {
        let inv = 255 - a;
        dst[idx] = ((col.2 as u16 * a + dst[idx] as u16 * inv) / 255) as u8;
        dst[idx + 1] = ((col.1 as u16 * a + dst[idx + 1] as u16 * inv) / 255) as u8;
        dst[idx + 2] = ((col.0 as u16 * a + dst[idx + 2] as u16 * inv) / 255) as u8;
        dst[idx + 3] = 255;
    }
}

/// Zero-allocation analytical anti-aliased rounded capsule segment directly on BGRA pixels.
fn draw_capsule_bgra(
    dst: &mut [u8],
    vw: i32,
    vh: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    col: (u8, u8, u8, u8),
) {
    let min_x = ((x0.min(x1) - radius - 1.0).floor() as i32).max(0);
    let max_x = ((x0.max(x1) + radius + 1.0).ceil() as i32).min(vw - 1);
    let min_y = ((y0.min(y1) - radius - 1.0).floor() as i32).max(0);
    let max_y = ((y0.max(y1) + radius + 1.0).ceil() as i32).min(vh - 1);
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;

    for py in min_y..=max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let t = if len_sq > 1e-4 {
                (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist = (fx - cx).hypot(fy - cy);
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = ((col.3 as f32 * cov).round() as u8).min(255);
                blend_pixel_bgra(dst, vw, vh, px, py, (col.0, col.1, col.2, a));
            }
        }
    }
}

/// Zero-allocation O(perimeter) anti-aliased selection chrome (crisp hairline border + smooth
/// rounded white corner L-caps and edge midpoint pills) directly on the BGRA backbuffer.
pub fn draw_antialiased_selection_chrome(
    dst_bgra: &mut [u8],
    vw: i32,
    vh: i32,
    r: crate::screen::VirtualRect,
    editing: bool,
    scale: f32,
) {
    let x0 = (r.x - 1).max(0);
    let y0 = (r.y - 1).max(0);
    let x1 = r.right().min(vw - 1);
    let y1 = r.bottom().min(vh - 1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let dark = (6u8, 7u8, 13u8, 185u8);
    if editing {
        let light = (248u8, 250u8, 252u8, 232u8);
        let dash = (5.0 * scale).round().max(4.0) as i32;
        let period = dash + (4.0 * scale).round().max(3.0) as i32;

        for x in x0..=x1 {
            let on = ((x - x0) % period) < dash;
            blend_pixel_bgra(dst_bgra, vw, vh, x, y0 - 1, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x, y0, if on { light } else { dark });
            blend_pixel_bgra(dst_bgra, vw, vh, x, y1 + 1, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x, y1, if on { light } else { dark });
        }
        for y in y0..=y1 {
            let on = ((y - y0) % period) < dash;
            blend_pixel_bgra(dst_bgra, vw, vh, x0 - 1, y, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x0, y, if on { light } else { dark });
            blend_pixel_bgra(dst_bgra, vw, vh, x1 + 1, y, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x1, y, if on { light } else { dark });
        }

        // Smooth rounded corner L-brackets + midpoint pills (0 bytes heap!)
        let rw = r.width as f32;
        let rh = r.height as f32;
        let arm = (14.0 * scale).min(rw * 0.28).min(rh * 0.28).max(6.0);
        let rad = (1.6 * scale).max(1.3);
        let sh_rad = rad + 1.0;
        let l = (r.x as f32 - rad * 1.4).max(sh_rad + 0.5);
        let t = (r.y as f32 - rad * 1.4).max(sh_rad + 0.5);
        let rr = (r.right() as f32 + rad * 1.4).min(vw as f32 - sh_rad - 0.5);
        let bb = (r.bottom() as f32 + rad * 1.4).min(vh as f32 - sh_rad - 0.5);
        let mx = r.x as f32 + rw * 0.5;
        let my = r.y as f32 + rh * 0.5;
        let hb = (10.0 * scale).min(rw * 0.18).max(4.0);
        let hv = (10.0 * scale).min(rh * 0.18).max(4.0);

        let segments = [
            // Top-Left, Top-Right, Bottom-Left, Bottom-Right corner L-arms
            (l, t, l + arm, t),
            (l, t, l, t + arm),
            (rr - arm, t, rr, t),
            (rr, t, rr, t + arm),
            (l, bb, l + arm, bb),
            (l, bb - arm, l, bb),
            (rr - arm, bb, rr, bb),
            (rr, bb - arm, rr, bb),
            // 4 edge midpoint pills
            (mx - hb, t, mx + hb, t),
            (mx - hb, bb, mx + hb, bb),
            (l, my - hv, l, my + hv),
            (rr, my - hv, rr, my + hv),
        ];
        let shadow = (6u8, 7u8, 13u8, 170u8);
        let white = (248u8, 250u8, 252u8, 255u8);
        for (ax, ay, bx, by) in segments {
            draw_capsule_bgra(dst_bgra, vw, vh, ax, ay, bx, by, sh_rad, shadow);
        }
        for (ax, ay, bx, by) in segments {
            draw_capsule_bgra(dst_bgra, vw, vh, ax, ay, bx, by, rad, white);
        }
    } else {
        let thick = (2.0 * scale).round().max(2.0) as i32;
        for x in (x0 - 1)..=(x1 + 1) {
            blend_pixel_bgra(dst_bgra, vw, vh, x, y0 - 1, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x, y0 + thick, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x, y1 - thick, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x, y1 + 1, dark);
        }
        for y in (y0 - 1)..=(y1 + 1) {
            blend_pixel_bgra(dst_bgra, vw, vh, x0 - 1, y, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x0 + thick, y, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x1 - thick, y, dark);
            blend_pixel_bgra(dst_bgra, vw, vh, x1 + 1, y, dark);
        }
        for k in 0..thick {
            for x in x0..=x1 {
                blend_pixel_bgra(dst_bgra, vw, vh, x, y0 + k, COL_GOLD);
                blend_pixel_bgra(dst_bgra, vw, vh, x, y1 - k, COL_GOLD);
            }
            for y in y0..=y1 {
                blend_pixel_bgra(dst_bgra, vw, vh, x0 + k, y, COL_GOLD);
                blend_pixel_bgra(dst_bgra, vw, vh, x1 - k, y, COL_GOLD);
            }
        }
    }
}

/// Draws a silky anti-aliased freeform lasso path with dark contrast backing.
pub fn draw_antialiased_freeform_lasso(
    dst_bgra: &mut [u8],
    vw: i32,
    vh: i32,
    pts: &[super::markup::Pt],
    scale: f32,
) {
    if pts.len() < 2 {
        return;
    }
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for p in pts {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    let pad = (8.0 * scale).ceil() as i32;
    let ox = (min_x.floor() as i32 - pad).max(0);
    let oy = (min_y.floor() as i32 - pad).max(0);
    let right = (max_x.ceil() as i32 + pad).min(vw);
    let bottom = (max_y.ceil() as i32 + pad).min(vh);
    let Some(mut hud) = HudCanvas::new(ox, oy, right - ox, bottom - oy) else {
        return;
    };

    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x - ox as f32, pts[0].y - oy as f32);
    for p in &pts[1..] {
        pb.line_to(p.x - ox as f32, p.y - oy as f32);
    }
    if pts.len() >= 3 {
        pb.close();
    }
    if let Some(path) = pb.finish() {
        let mut dark = Paint::default();
        dark.anti_alias = true;
        dark.set_color(Color::from_rgba8(6, 7, 13, 180));
        let st_bg = Stroke {
            width: 3.4 * scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        hud.pixmap
            .stroke_path(&path, &dark, &st_bg, Transform::identity(), None);

        let mut gold = Paint::default();
        gold.anti_alias = true;
        gold.set_color(rgba_to_skia(COL_GOLD));
        let st_fg = Stroke {
            width: 1.8 * scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        hud.pixmap
            .stroke_path(&path, &gold, &st_fg, Transform::identity(), None);
    }

    hud.composite_onto_bgra(dst_bgra, vw, vh);
}

/// Measures single-line ClearType text width directly on an existing HDC (zero GetDC/CreateCompatibleDC churn).
pub unsafe fn measure_hud_text_on_dc(hdc: HDC, text: &str, font_px: i32, bold: bool) -> i32 {
    measure_named_text_on_dc(hdc, text, font_px, bold, false)
}

pub unsafe fn measure_mono_text_on_dc(hdc: HDC, text: &str, font_px: i32, bold: bool) -> i32 {
    measure_named_text_on_dc(hdc, text, font_px, bold, true)
}

unsafe fn measure_named_text_on_dc(
    hdc: HDC,
    text: &str,
    font_px: i32,
    bold: bool,
    mono: bool,
) -> i32 {
    if text.is_empty() {
        return 0;
    }
    if hdc.is_invalid() {
        return text.chars().count() as i32 * (font_px / 2).max(6);
    }
    let weight = if bold { WEIGHT_BOLD } else { WEIGHT_SEMIBOLD };
    let font = if mono {
        create_mono_font(font_px, weight)
    } else {
        create_ui_font(font_px, weight)
    };
    let old_f = SelectObject(hdc, font);
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 128,
    };
    draw_text_str(
        hdc,
        text,
        &mut measure,
        DT_CALCRECT | DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, old_f);
    let _ = DeleteObject(font);
    (measure.right - measure.left + 2).max(4)
}

#[inline]
fn rgba_to_skia(c: (u8, u8, u8, u8)) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, c.3)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + rad, y);
    pb.line_to(x + w - rad, y);
    pb.quad_to(x + w, y, x + w, y + rad);
    pb.line_to(x + w, y + h - rad);
    pb.quad_to(x + w, y + h, x + w - rad, y + h);
    pb.line_to(x + rad, y + h);
    pb.quad_to(x, y + h, x, y + h - rad);
    pb.line_to(x, y + rad);
    pb.quad_to(x, y, x + rad, y);
    pb.close();
    pb.finish()
}

fn right_rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rad = r.min(w).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + w - rad, y);
    pb.quad_to(x + w, y, x + w, y + rad);
    pb.line_to(x + w, y + h - rad);
    pb.quad_to(x + w, y + h, x + w - rad, y + h);
    pb.line_to(x, y + h);
    pb.close();
    pb.finish()
}
