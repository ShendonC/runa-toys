use crate::screen::{create_top_down_dib, draw_text_str, VirtualRect};
use crate::theme::{rgb, WEIGHT_BOLD, WEIGHT_SEMIBOLD};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap,
    PixmapMut, Rect, Stroke, StrokeDash, Transform,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, DT_CALCRECT, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn to_skia(self) -> Color {
        Color::from_rgba8(self.r, self.g, self.b, self.a)
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

pub const PALETTE_SWATCHES: [(&str, Rgba); 8] = [
    ("Vermelho", Rgba::opaque(244, 63, 94)),
    ("Amarelo", Rgba::opaque(251, 191, 36)),
    ("Ciano", Rgba::opaque(56, 189, 248)),
    ("Verde", Rgba::opaque(52, 211, 153)),
    ("Violeta", Rgba::opaque(192, 132, 252)),
    ("Rosa", Rgba::opaque(255, 105, 180)),
    ("Branco", Rgba::opaque(248, 250, 252)),
    ("Preto", Rgba::opaque(12, 14, 22)),
];

pub const STROKE_SIZES: [f32; 4] = [2.0, 4.0, 7.0, 12.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkupTool {
    Select,
    Pen,
    Highlighter,
    Eraser,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Text,
    StepBadge,
    Blur,
}

impl MarkupTool {
    pub fn is_shape(self) -> bool {
        matches!(self, Self::Rect | Self::Ellipse | Self::Line | Self::Arrow)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// All coordinates inside an Annotation are relative to the active selection origin (0, 0),
/// so moving or cropping remains deterministic and resolution-independent.
#[derive(Debug, Clone)]
pub enum Annotation {
    Stroke {
        points: Vec<Pt>,
        color: Rgba,
        width: f32,
        highlighter: bool,
    },
    Rect {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: Option<Rgba>,
        fill: Option<Rgba>,
        width: f32,
    },
    Ellipse {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: Option<Rgba>,
        fill: Option<Rgba>,
        width: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Rgba,
        width: f32,
        arrow: bool,
    },
    Blur {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        block_size: u32,
    },
    StepBadge {
        cx: f32,
        cy: f32,
        number: u32,
        color: Rgba,
        radius: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: Rgba,
        font_px: i32,
        pill_bg: bool,
    },
}

impl Annotation {
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            Self::Stroke { points, width, .. } => {
                if points.is_empty() {
                    return (0.0, 0.0, 0.0, 0.0);
                }
                let mut min_x = f32::MAX;
                let mut min_y = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_y = f32::MIN;
                for p in points {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                let pad = (*width * 0.5).max(4.0);
                (min_x - pad, min_y - pad, max_x + pad, max_y + pad)
            }
            Self::Rect {
                x1,
                y1,
                x2,
                y2,
                width,
                ..
            }
            | Self::Ellipse {
                x1,
                y1,
                x2,
                y2,
                width,
                ..
            } => {
                let pad = (*width * 0.5).max(4.0);
                (x1.min(*x2) - pad, y1.min(*y2) - pad, x1.max(*x2) + pad, y1.max(*y2) + pad)
            }
            Self::Line {
                x1,
                y1,
                x2,
                y2,
                width,
                arrow,
                ..
            } => {
                let pad = if *arrow {
                    (*width * 3.0).max(12.0)
                } else {
                    (*width * 0.5).max(6.0)
                };
                (x1.min(*x2) - pad, y1.min(*y2) - pad, x1.max(*x2) + pad, y1.max(*y2) + pad)
            }
            Self::Blur { x1, y1, x2, y2, .. } => {
                (x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2))
            }
            Self::StepBadge { cx, cy, radius, .. } => {
                (cx - radius, cy - radius, cx + radius, cy + radius)
            }
            Self::Text {
                x,
                y,
                text,
                font_px,
                pill_bg,
                ..
            } => {
                let (tw, th) = measure_text_size(text, (*font_px).max(12), WEIGHT_SEMIBOLD);
                let (pad_x, pad_y) = if *pill_bg { (16.0, 8.0) } else { (4.0, 4.0) };
                (*x, *y, *x + tw as f32 + pad_x, *y + th as f32 + pad_y)
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            Self::Stroke { points, .. } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            Self::Rect { x1, y1, x2, y2, .. }
            | Self::Ellipse { x1, y1, x2, y2, .. }
            | Self::Line { x1, y1, x2, y2, .. }
            | Self::Blur { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            Self::StepBadge { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
            Self::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }

    pub fn hit_test(&self, px: f32, py: f32, tolerance: f32) -> bool {
        match self {
            Self::Stroke { points, width, .. } => {
                let tol = (*width * 0.65).max(tolerance);
                if points.len() == 1 {
                    return dist_pt(px, py, points[0].x, points[0].y) <= tol;
                }
                for seg in points.windows(2) {
                    if dist_point_to_segment(px, py, seg[0].x, seg[0].y, seg[1].x, seg[1].y) <= tol {
                        return true;
                    }
                }
                false
            }
            Self::Line {
                x1,
                y1,
                x2,
                y2,
                width,
                ..
            } => {
                let tol = (*width * 0.8).max(tolerance + 3.0);
                dist_point_to_segment(px, py, *x1, *y1, *x2, *y2) <= tol
            }
            Self::Rect {
                x1,
                y1,
                x2,
                y2,
                fill,
                width,
                ..
            } => {
                let l = x1.min(*x2);
                let r = x1.max(*x2);
                let t = y1.min(*y2);
                let b = y1.max(*y2);
                let tol = (*width * 0.7).max(tolerance);
                if fill.is_some() {
                    px >= l - tol && px <= r + tol && py >= t - tol && py <= b + tol
                } else {
                    let on_top = dist_point_to_segment(px, py, l, t, r, t) <= tol;
                    let on_bot = dist_point_to_segment(px, py, l, b, r, b) <= tol;
                    let on_left = dist_point_to_segment(px, py, l, t, l, b) <= tol;
                    let on_right = dist_point_to_segment(px, py, r, t, r, b) <= tol;
                    on_top || on_bot || on_left || on_right
                }
            }
            Self::Ellipse {
                x1,
                y1,
                x2,
                y2,
                fill,
                width,
                ..
            } => {
                let cx = (*x1 + *x2) * 0.5;
                let cy = (*y1 + *y2) * 0.5;
                let rx = ((*x2 - *x1).abs() * 0.5).max(1.0);
                let ry = ((*y2 - *y1).abs() * 0.5).max(1.0);
                let nx = (px - cx) / rx;
                let ny = (py - cy) / ry;
                let d = (nx * nx + ny * ny).sqrt();
                if fill.is_some() {
                    d <= 1.0 + tolerance / rx.min(ry)
                } else {
                    let band = ((*width * 0.7).max(tolerance)) / rx.min(ry);
                    (d - 1.0).abs() <= band.max(0.12)
                }
            }
            Self::Blur { x1, y1, x2, y2, .. } => {
                let l = x1.min(*x2);
                let r = x1.max(*x2);
                let t = y1.min(*y2);
                let b = y1.max(*y2);
                px >= l && px <= r && py >= t && py <= b
            }
            Self::StepBadge { cx, cy, radius, .. } => {
                dist_pt(px, py, *cx, *cy) <= *radius + tolerance
            }
            Self::Text { .. } => {
                let (l, t, r, b) = self.bounds();
                px >= l - 4.0 && px <= r + 4.0 && py >= t - 4.0 && py <= b + 4.0
            }
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct MarkupDoc {
    pub items: Vec<Annotation>,
    pub undo_history: Vec<Vec<Annotation>>,
    pub redo_history: Vec<Vec<Annotation>>,
    pub selected: Option<usize>,
    pub next_step: u32,
}

impl MarkupDoc {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_history: Vec::new(),
            redo_history: Vec::new(),
            selected: None,
            next_step: 1,
        }
    }

    pub fn snapshot_for_undo(&mut self) {
        self.undo_history.push(self.items.clone());
        if self.undo_history.len() > 80 {
            self.undo_history.remove(0);
        }
        self.redo_history.clear();
    }

    pub fn push(&mut self, item: Annotation) {
        self.snapshot_for_undo();
        if let Annotation::StepBadge { number, .. } = item {
            self.next_step = self.next_step.max(number + 1);
        }
        self.items.push(item);
        self.selected = Some(self.items.len() - 1);
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_history.pop() {
            self.redo_history.push(self.items.clone());
            self.items = prev;
            self.selected = None;
            self.recompute_next_step();
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_history.pop() {
            self.undo_history.push(self.items.clone());
            self.items = next;
            self.selected = None;
            self.recompute_next_step();
            true
        } else {
            false
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_history.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_history.is_empty()
    }

    pub fn hit_test_topmost(&self, px: f32, py: f32, tolerance: f32) -> Option<usize> {
        for i in (0..self.items.len()).rev() {
            if self.items[i].hit_test(px, py, tolerance) {
                return Some(i);
            }
        }
        None
    }

    #[cfg(test)]
    pub fn erase_at(&mut self, px: f32, py: f32, tolerance: f32) -> bool {
        if let Some(idx) = self.hit_test_topmost(px, py, tolerance) {
            self.snapshot_for_undo();
            self.items.remove(idx);
            self.selected = None;
            self.recompute_next_step();
            true
        } else {
            false
        }
    }

    pub fn erase_segment(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        tolerance: f32,
        snapshotted: &mut bool,
    ) -> bool {
        let dist = dist_pt(x1, y1, x2, y2);
        let steps = ((dist / 6.0).ceil() as usize).clamp(1, 32);
        let mut erased_any = false;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            let px = x1 + (x2 - x1) * t;
            let py = y1 + (y2 - y1) * t;
            if let Some(idx) = self.hit_test_topmost(px, py, tolerance) {
                if !*snapshotted {
                    self.snapshot_for_undo();
                    *snapshotted = true;
                }
                self.items.remove(idx);
                self.selected = None;
                self.recompute_next_step();
                erased_any = true;
            }
        }
        erased_any
    }

    pub fn delete_selected(&mut self) -> bool {
        if let Some(idx) = self.selected {
            if idx < self.items.len() {
                self.snapshot_for_undo();
                self.items.remove(idx);
                self.selected = None;
                self.recompute_next_step();
                return true;
            }
        }
        false
    }

    pub fn shift_all(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        for item in &mut self.items {
            item.translate(dx, dy);
        }
        for snap in &mut self.undo_history {
            for item in snap {
                item.translate(dx, dy);
            }
        }
        for snap in &mut self.redo_history {
            for item in snap {
                item.translate(dx, dy);
            }
        }
    }

    fn recompute_next_step(&mut self) {
        let max_num = self
            .items
            .iter()
            .filter_map(|i| match i {
                Annotation::StepBadge { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.next_step = max_num + 1;
    }
}

/// Constrains endpoint (x2, y2) when Shift is held:
/// - For boxes/ellipses: 1:1 square/circle.
/// - For lines/arrows: 45-degree angle snap.
pub fn constrain_shift(x1: f32, y1: f32, x2: f32, y2: f32, angle_snap: bool) -> (f32, f32) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    if angle_snap {
        let len = dx.hypot(dy);
        if len < 0.001 {
            return (x2, y2);
        }
        let step = std::f32::consts::FRAC_PI_4;
        let angle = (dy.atan2(dx) / step).round() * step;
        (x1 + len * angle.cos(), y1 + len * angle.sin())
    } else {
        let side = dx.abs().max(dy.abs());
        (
            x1 + side * if dx >= 0.0 { 1.0 } else { -1.0 },
            y1 + side * if dy >= 0.0 { 1.0 } else { -1.0 },
        )
    }
}

/// Renders the cropped base capture (BGRA8 full virtual screen) + all vector annotations +
/// optional live draft + optional freeform lasso mask into straight RGBA8 pixels ready for
/// clipboard/PNG/Pin or live overlay blitting.
pub fn render_composition_rgba(
    full_bgra: &[u8],
    full_w: i32,
    full_h: i32,
    crop: VirtualRect,
    freeform_poly_local: Option<&[Pt]>,
    doc: &MarkupDoc,
    draft: Option<&Annotation>,
    draw_selection_chrome: bool,
) -> Option<Vec<u8>> {
    if full_w <= 0
        || full_h <= 0
        || crop.is_empty()
        || crop.x < 0
        || crop.y < 0
        || crop.right() > full_w
        || crop.bottom() > full_h
    {
        return None;
    }
    let required_bytes = (full_w as usize)
        .checked_mul(full_h as usize)
        .and_then(|n| n.checked_mul(4))?;
    if full_bgra.len() < required_bytes {
        return None;
    }
    let w = crop.width as u32;
    let h = crop.height as u32;
    let mut pixmap = Pixmap::new(w, h)?;

    // Copy cropped BGRA -> premultiplied RGBA inside Pixmap
    {
        let dst = pixmap.data_mut();
        let src_stride = (full_w as usize) * 4;
        let row_px = crop.width as usize;
        for row in 0..crop.height as usize {
            let s_off = ((crop.y as usize) + row) * src_stride + (crop.x as usize) * 4;
            let d_off = row * row_px * 4;
            let src_row = &full_bgra[s_off..s_off + row_px * 4];
            let dst_row = &mut dst[d_off..d_off + row_px * 4];
            for (d, s) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
    }

    // 1. Apply Blur/Pixelate annotations first so arrows/text can sit cleanly above redacted zones
    for item in &doc.items {
        if let Annotation::Blur {
            x1,
            y1,
            x2,
            y2,
            block_size,
        } = item
        {
            apply_pixelate(&mut pixmap, *x1, *y1, *x2, *y2, *block_size);
        }
    }
    if let Some(Annotation::Blur {
        x1,
        y1,
        x2,
        y2,
        block_size,
    }) = draft
    {
        apply_pixelate(&mut pixmap, *x1, *y1, *x2, *y2, *block_size);
    }

    // 2. Render all non-blur vector annotations
    for item in &doc.items {
        if !matches!(item, Annotation::Blur { .. }) {
            draw_annotation(&mut pixmap.as_mut(), item);
        }
    }
    if let Some(d) = draft {
        if !matches!(d, Annotation::Blur { .. }) {
            draw_annotation(&mut pixmap.as_mut(), d);
        }
    }

    // 3. Optional selection box highlight (live editing only, omitted on final export!)
    if draw_selection_chrome {
        if let Some(sel_idx) = doc.selected {
            if let Some(item) = doc.items.get(sel_idx) {
                let (l, t, r, b) = item.bounds();
                draw_selection_box(&mut pixmap.as_mut(), l, t, r, b);
            }
        }
    }

    // 4. Optional freeform lasso mask (transparent outside polygon)
    if let Some(poly) = freeform_poly_local {
        if poly.len() >= 3 {
            apply_freeform_mask(&mut pixmap, poly);
        }
    }

    // Demultiply tiny-skia premultiplied RGBA -> straight RGBA8
    let mut out = pixmap.take();
    for px in out.chunks_exact_mut(4) {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = a as u16;
            px[0] = ((px[0] as u16 * 255) / af).min(255) as u8;
            px[1] = ((px[1] as u16 * 255) / af).min(255) as u8;
            px[2] = ((px[2] as u16 * 255) / af).min(255) as u8;
        }
    }
    Some(out)
}

fn apply_freeform_mask(pixmap: &mut Pixmap, poly: &[Pt]) {
    let mut pb = PathBuilder::new();
    pb.move_to(poly[0].x, poly[0].y);
    for p in &poly[1..] {
        pb.line_to(p.x, p.y);
    }
    pb.close();
    let Some(path) = pb.finish() else {
        return;
    };
    let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) else {
        return;
    };
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    let mask_data = mask.data();
    let pixels = pixmap.data_mut();
    for (px, &m) in pixels.chunks_exact_mut(4).zip(mask_data.iter()) {
        if m == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        } else if m < 255 {
            let mf = m as u16;
            px[0] = ((px[0] as u16 * mf) / 255) as u8;
            px[1] = ((px[1] as u16 * mf) / 255) as u8;
            px[2] = ((px[2] as u16 * mf) / 255) as u8;
            px[3] = ((px[3] as u16 * mf) / 255) as u8;
        }
    }
}

fn apply_pixelate(pixmap: &mut Pixmap, x1: f32, y1: f32, x2: f32, y2: f32, block_size: u32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let l = (x1.min(x2).floor() as i32).clamp(0, pw);
    let r = (x1.max(x2).ceil() as i32).clamp(0, pw);
    let t = (y1.min(y2).floor() as i32).clamp(0, ph);
    let b = (y1.max(y2).ceil() as i32).clamp(0, ph);
    if r <= l || b <= t {
        return;
    }

    let step = block_size.clamp(4, 32) as i32;
    let data = pixmap.data_mut();
    let mut by = t;
    while by < b {
        let by_end = (by + step).min(b);
        let mut bx = l;
        while bx < r {
            let bx_end = (bx + step).min(r);
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut count = 0u64;
            for y in by..by_end {
                for x in bx..bx_end {
                    let idx = ((y * pw + x) * 4) as usize;
                    sum_r += data[idx] as u64;
                    sum_g += data[idx + 1] as u64;
                    sum_b += data[idx + 2] as u64;
                    count += 1;
                }
            }
            if count > 0 {
                let ar = (sum_r / count) as u8;
                let ag = (sum_g / count) as u8;
                let ab = (sum_b / count) as u8;
                for y in by..by_end {
                    for x in bx..bx_end {
                        let idx = ((y * pw + x) * 4) as usize;
                        data[idx] = ar;
                        data[idx + 1] = ag;
                        data[idx + 2] = ab;
                        data[idx + 3] = 255;
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

fn draw_annotation(pm: &mut PixmapMut<'_>, ann: &Annotation) {
    match ann {
        Annotation::Stroke {
            points,
            color,
            width,
            highlighter,
        } => {
            if points.is_empty() {
                return;
            }
            let mut paint = Paint::default();
            paint.anti_alias = true;
            if *highlighter {
                // SourceOver translucent stroke stays vivid on BOTH dark-mode IDEs and light pages
                paint.set_color(color.with_alpha(96).to_skia());
                paint.blend_mode = BlendMode::SourceOver;
            } else {
                paint.set_color(color.to_skia());
            }

            if points.len() == 1 {
                if let Some(circle) = PathBuilder::from_circle(points[0].x, points[0].y, (*width * 0.5).max(1.0)) {
                    pm.fill_path(&circle, &paint, FillRule::Winding, Transform::identity(), None);
                }
                return;
            }

            let mut pb = PathBuilder::new();
            pb.move_to(points[0].x, points[0].y);
            if points.len() == 2 {
                pb.line_to(points[1].x, points[1].y);
            } else {
                for i in 1..points.len() - 1 {
                    let mid_x = (points[i].x + points[i + 1].x) * 0.5;
                    let mid_y = (points[i].y + points[i + 1].y) * 0.5;
                    pb.quad_to(points[i].x, points[i].y, mid_x, mid_y);
                }
                if let Some(last) = points.last() {
                    pb.line_to(last.x, last.y);
                }
            }

            if let Some(path) = pb.finish() {
                let stroke = Stroke {
                    width: width.max(1.0),
                    line_cap: if *highlighter { LineCap::Square } else { LineCap::Round },
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        Annotation::Rect {
            x1,
            y1,
            x2,
            y2,
            stroke,
            fill,
            width,
        } => {
            let Some(rect) = Rect::from_ltrb(x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2)) else {
                return;
            };
            let path = PathBuilder::from_rect(rect);
            if let Some(fc) = fill {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(fc.to_skia());
                pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(sc) = stroke {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(sc.to_skia());
                let st = Stroke {
                    width: width.max(1.0),
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &st, Transform::identity(), None);
            }
        }
        Annotation::Ellipse {
            x1,
            y1,
            x2,
            y2,
            stroke,
            fill,
            width,
        } => {
            let Some(rect) = Rect::from_ltrb(x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2)) else {
                return;
            };
            let Some(path) = PathBuilder::from_oval(rect) else {
                return;
            };
            if let Some(fc) = fill {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(fc.to_skia());
                pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(sc) = stroke {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(sc.to_skia());
                let st = Stroke {
                    width: width.max(1.0),
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &st, Transform::identity(), None);
            }
        }
        Annotation::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
            arrow,
        } => {
            let dx = *x2 - *x1;
            let dy = *y2 - *y1;
            let len = dx.hypot(dy);
            if len < 1.0 {
                return;
            }
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(color.to_skia());

            let head_len = if *arrow {
                (*width * 3.4).clamp(12.0, 34.0).min(len * 0.65)
            } else {
                0.0
            };
            let ux = dx / len;
            let uy = dy / len;
            let shaft_x2 = *x2 - ux * head_len * 0.72;
            let shaft_y2 = *y2 - uy * head_len * 0.72;

            let mut pb = PathBuilder::new();
            pb.move_to(*x1, *y1);
            pb.line_to(shaft_x2, shaft_y2);
            if let Some(path) = pb.finish() {
                let st = Stroke {
                    width: width.max(1.5),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pm.stroke_path(&path, &paint, &st, Transform::identity(), None);
            }

            if *arrow && head_len > 2.0 {
                let px = -uy;
                let py = ux;
                let half_w = head_len * 0.48;
                let base_x = *x2 - ux * head_len;
                let base_y = *y2 - uy * head_len;
                let mut head_pb = PathBuilder::new();
                head_pb.move_to(*x2, *y2);
                head_pb.line_to(base_x + px * half_w, base_y + py * half_w);
                head_pb.line_to(base_x - px * half_w, base_y - py * half_w);
                head_pb.close();
                if let Some(head_path) = head_pb.finish() {
                    pm.fill_path(&head_path, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
        }
        Annotation::Blur { .. } => {}
        Annotation::StepBadge {
            cx,
            cy,
            number,
            color,
            radius,
        } => {
            if let Some(ring) = PathBuilder::from_circle(*cx, *cy, *radius + 1.5) {
                let mut shadow = Paint::default();
                shadow.anti_alias = true;
                shadow.set_color(Color::from_rgba8(6, 7, 13, 210));
                pm.fill_path(&ring, &shadow, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(circle) = PathBuilder::from_circle(*cx, *cy, *radius) {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(color.to_skia());
                pm.fill_path(&circle, &paint, FillRule::Winding, Transform::identity(), None);
            }
            let label = number.to_string();
            let lum = 0.299 * color.r as f32 + 0.587 * color.g as f32 + 0.114 * color.b as f32;
            let text_col = if lum > 155.0 {
                Rgba::opaque(8, 10, 18)
            } else {
                Rgba::opaque(252, 253, 255)
            };
            let font_scale = if *number >= 100 {
                0.78
            } else if *number >= 10 {
                0.94
            } else {
                1.15
            };
            let font_px = (*radius * font_scale).round() as i32;
            blit_gdi_text_centered(pm, *cx, *cy, &label, text_col, font_px.max(10), WEIGHT_BOLD);
        }
        Annotation::Text {
            x,
            y,
            text,
            color,
            font_px,
            pill_bg,
        } => {
            if text.is_empty() {
                return;
            }
            blit_gdi_text_box(pm, *x, *y, text, *color, (*font_px).max(12), *pill_bg);
        }
    }
}

fn draw_selection_box(pm: &mut PixmapMut<'_>, l: f32, t: f32, r: f32, b: f32) {
    let Some(rect) = Rect::from_ltrb(l - 3.0, t - 3.0, r + 3.0, b + 3.0) else {
        return;
    };
    let path = PathBuilder::from_rect(rect);
    let mut paint = Paint::default();
    paint.anti_alias = true;
    paint.set_color(Color::from_rgba8(56, 189, 248, 235));
    let mut stroke = Stroke {
        width: 1.5,
        ..Stroke::default()
    };
    stroke.dash = StrokeDash::new(vec![5.0, 4.0], 0.0);
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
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

/// Grayscale-antialiased Segoe UI font (no ClearType RGB subpixel bloat when extracting alpha).
unsafe fn create_aa_ui_font(px_height: i32, weight: i32) -> HFONT {
    CreateFontW(
        -px_height.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        0,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        ANTIALIASED_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Segoe UI"),
    )
}

fn measure_text_size(text: &str, font_px: i32, weight: i32) -> (i32, i32) {
    if text.is_empty() {
        return (24, (font_px as f32 * 1.3).round() as i32);
    }
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return (
                ((text.chars().count() as f32) * font_px as f32 * 0.58).round() as i32 + 8,
                (font_px as f32 * 1.4).round() as i32,
            );
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return (
                ((text.chars().count() as f32) * font_px as f32 * 0.58).round() as i32 + 8,
                (font_px as f32 * 1.4).round() as i32,
            );
        }
        let font = create_aa_ui_font(font_px, weight);
        let old_f = SelectObject(mem_dc, font);
        let mut measure = RECT {
            left: 0,
            top: 0,
            right: 2048,
            bottom: 256,
        };
        draw_text_str(
            mem_dc,
            text,
            &mut measure,
            DT_CALCRECT | DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(mem_dc, old_f);
        let _ = DeleteObject(font);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
        (
            (measure.right - measure.left + 6).clamp(8, 2048),
            (measure.bottom - measure.top + 4).clamp(8, 256),
        )
    }
}

/// Renders crisp grayscale-antialiased Segoe UI text via an offscreen Win32 DIB and composites onto
/// the Pixmap so PT-BR diacritics render cleanly in both preview and PNG export.
fn rasterize_text_alpha(text: &str, font_px: i32, weight: i32) -> Option<(i32, i32, Vec<u8>)> {
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(HWND::default(), screen_dc);
            return None;
        }
        let font = create_aa_ui_font(font_px, weight);
        let old_f = SelectObject(mem_dc, font);

        let mut measure = RECT {
            left: 0,
            top: 0,
            right: 2048,
            bottom: 256,
        };
        draw_text_str(
            mem_dc,
            text,
            &mut measure,
            DT_CALCRECT | DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let w = (measure.right - measure.left + 6).clamp(8, 2048);
        let h = (measure.bottom - measure.top + 4).clamp(8, 256);

        let Ok((hbm, bits)) = create_top_down_dib(screen_dc, w, h) else {
            SelectObject(mem_dc, old_f);
            let _ = DeleteObject(font);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        let old_b = SelectObject(mem_dc, hbm);

        let px_len = (w as usize) * (h as usize) * 4;
        let slice = std::slice::from_raw_parts_mut(bits, px_len);
        slice.fill(0);

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        SetTextColor(mem_dc, rgb(255, 255, 255));
        let mut draw_rc = RECT {
            left: 2,
            top: 1,
            right: w - 2,
            bottom: h - 1,
        };
        draw_text_str(
            mem_dc,
            text,
            &mut draw_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let mut alpha = vec![0u8; (w as usize) * (h as usize)];
        for (dst_a, px) in alpha.iter_mut().zip(slice.chunks_exact(4)) {
            // Take max channel from ClearType/antialiased white-on-black text as crisp coverage alpha
            *dst_a = px[0].max(px[1]).max(px[2]);
        }

        SelectObject(mem_dc, old_b);
        SelectObject(mem_dc, old_f);
        let _ = DeleteObject(hbm);
        let _ = DeleteObject(font);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        Some((w, h, alpha))
    }
}

fn composite_alpha_mask(pm: &mut PixmapMut<'_>, ox: i32, oy: i32, mw: i32, mh: i32, mask: &[u8], col: Rgba) {
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let dst = pm.data_mut();
    for y in 0..mh {
        let dy = oy + y;
        if dy < 0 || dy >= ph {
            continue;
        }
        for x in 0..mw {
            let dx = ox + x;
            if dx < 0 || dx >= pw {
                continue;
            }
            let a = ((mask[(y * mw + x) as usize] as u16 * col.a as u16) / 255) as u16;
            if a == 0 {
                continue;
            }
            let inv = 255 - a;
            let idx = ((dy * pw + dx) * 4) as usize;
            let sr = (col.r as u16 * a) / 255;
            let sg = (col.g as u16 * a) / 255;
            let sb = (col.b as u16 * a) / 255;
            dst[idx] = (sr + (dst[idx] as u16 * inv) / 255).min(255) as u8;
            dst[idx + 1] = (sg + (dst[idx + 1] as u16 * inv) / 255).min(255) as u8;
            dst[idx + 2] = (sb + (dst[idx + 2] as u16 * inv) / 255).min(255) as u8;
            dst[idx + 3] = (a + (dst[idx + 3] as u16 * inv) / 255).min(255) as u8;
        }
    }
}

fn blit_gdi_text_centered(
    pm: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    text: &str,
    col: Rgba,
    font_px: i32,
    weight: i32,
) {
    let Some((w, h, mask)) = rasterize_text_alpha(text, font_px, weight) else {
        return;
    };
    let ox = (cx - w as f32 * 0.5).round() as i32;
    let oy = (cy - h as f32 * 0.5).round() as i32;
    composite_alpha_mask(pm, ox, oy, w, h, &mask, col);
}

fn blit_gdi_text_box(
    pm: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    text: &str,
    col: Rgba,
    font_px: i32,
    pill_bg: bool,
) {
    let Some((w, h, mask)) = rasterize_text_alpha(text, font_px, WEIGHT_SEMIBOLD) else {
        return;
    };
    if pill_bg {
        let pad_x = 8.0f32;
        let pad_y = 4.0f32;
        if let Some(bg_path) = rounded_rect_path(x, y, w as f32 + pad_x * 2.0, h as f32 + pad_y * 2.0, 6.0) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(Color::from_rgba8(10, 12, 20, 220));
            pm.fill_path(&bg_path, &paint, FillRule::Winding, Transform::identity(), None);
        }
        composite_alpha_mask(pm, (x + pad_x).round() as i32, (y + pad_y).round() as i32, w, h, &mask, col);
    } else {
        // Subtle 1px dark shadow for legibility on bright backgrounds
        composite_alpha_mask(
            pm,
            x.round() as i32 + 1,
            y.round() as i32 + 1,
            w,
            h,
            &mask,
            Rgba::new(0, 0, 0, 170),
        );
        composite_alpha_mask(pm, x.round() as i32, y.round() as i32, w, h, &mask, col);
    }
}

#[inline]
fn dist_pt(x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    (x2 - x1).hypot(y2 - y1)
}

fn dist_point_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-6 {
        return dist_pt(px, py, x1, y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x1 + t * dx;
    let proj_y = y1 + t * dy;
    dist_pt(px, py, proj_x, proj_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_and_eraser_manage_annotations_cleanly() {
        let mut doc = MarkupDoc::new();
        doc.push(Annotation::Line {
            x1: 10.0,
            y1: 10.0,
            x2: 90.0,
            y2: 10.0,
            color: Rgba::opaque(255, 0, 0),
            width: 4.0,
            arrow: true,
        });
        doc.push(Annotation::StepBadge {
            cx: 40.0,
            cy: 40.0,
            number: 1,
            color: Rgba::opaque(56, 189, 248),
            radius: 14.0,
        });
        assert_eq!(doc.items.len(), 2);
        assert_eq!(doc.next_step, 2);

        // Hit-test eraser on the step badge
        assert!(doc.erase_at(42.0, 42.0, 6.0));
        assert_eq!(doc.items.len(), 1);
        assert_eq!(doc.next_step, 1);

        // Undo restores the erased badge
        assert!(doc.undo());
        assert_eq!(doc.items.len(), 2);
        assert_eq!(doc.next_step, 2);

        // Redo removes it again
        assert!(doc.redo());
        assert_eq!(doc.items.len(), 1);
    }

    #[test]
    fn renders_arrows_ellipses_blur_and_freeform_mask_into_rgba() {
        let full_w = 80;
        let full_h = 80;
        // Solid white background in BGRA
        let mut full_bgra = vec![255u8; (full_w * full_h * 4) as usize];
        // Put bright red pixel at (20, 20) to verify blur averages it
        let idx = ((20 * full_w + 20) * 4) as usize;
        full_bgra[idx] = 0;
        full_bgra[idx + 1] = 0;
        full_bgra[idx + 2] = 255;

        let mut doc = MarkupDoc::new();
        doc.push(Annotation::Blur {
            x1: 16.0,
            y1: 16.0,
            x2: 32.0,
            y2: 32.0,
            block_size: 8,
        });
        doc.push(Annotation::Ellipse {
            x1: 5.0,
            y1: 5.0,
            x2: 50.0,
            y2: 50.0,
            stroke: Some(Rgba::opaque(244, 63, 94)),
            fill: None,
            width: 4.0,
        });
        doc.push(Annotation::Line {
            x1: 10.0,
            y1: 60.0,
            x2: 70.0,
            y2: 60.0,
            color: Rgba::opaque(56, 189, 248),
            width: 4.0,
            arrow: true,
        });

        let mask = [
            Pt::new(10.0, 10.0),
            Pt::new(70.0, 10.0),
            Pt::new(70.0, 70.0),
            Pt::new(10.0, 70.0),
        ];
        let out = render_composition_rgba(
            &full_bgra,
            full_w,
            full_h,
            VirtualRect::new(0, 0, 80, 80),
            Some(&mask),
            &doc,
            None,
            false,
        )
        .expect("render composition");
        assert_eq!(out.len(), (80 * 80 * 4) as usize);
        // Corner (0,0) outside freeform polygon must be transparent
        assert_eq!(out[3], 0);
        // Interior pixel on arrow shaft (35, 60) must be opaque cyan
        let shaft = ((60 * 80 + 35) * 4) as usize;
        assert_eq!(out[shaft + 3], 255);
        assert!(out[shaft + 2] > 200);
    }

    #[test]
    fn shift_constrain_snaps_45_deg_and_squares() {
        let (sx, sy) = constrain_shift(0.0, 0.0, 100.0, 40.0, false);
        assert!((sx - 100.0).abs() < 1e-3 && (sy - 100.0).abs() < 1e-3);

        let (ax, ay) = constrain_shift(0.0, 0.0, 100.0, 10.0, true);
        assert!(ax > 95.0 && ay.abs() < 1e-3);
    }

    #[test]
    fn shift_all_keeps_undo_and_redo_histories_aligned() {
        let mut doc = MarkupDoc::new();
        doc.push(Annotation::StepBadge {
            cx: 50.0,
            cy: 60.0,
            number: 1,
            color: Rgba::opaque(255, 0, 0),
            radius: 12.0,
        });
        doc.push(Annotation::StepBadge {
            cx: 80.0,
            cy: 90.0,
            number: 2,
            color: Rgba::opaque(0, 255, 0),
            radius: 12.0,
        });
        doc.shift_all(10.0, -5.0);
        assert!(doc.undo());
        match &doc.items[0] {
            Annotation::StepBadge { cx, cy, .. } => {
                assert!((*cx - 60.0).abs() < 1e-3);
                assert!((*cy - 55.0).abs() < 1e-3);
            }
            _ => panic!("expected StepBadge"),
        }
        assert!(doc.redo());
        match &doc.items[1] {
            Annotation::StepBadge { cx, cy, .. } => {
                assert!((*cx - 90.0).abs() < 1e-3);
                assert!((*cy - 85.0).abs() < 1e-3);
            }
            _ => panic!("expected StepBadge"),
        }
    }

    #[test]
    fn highlighter_stays_visible_on_dark_mode_background() {
        let full_w = 40;
        let full_h = 40;
        // Pure Obsidian dark background (#06070D in BGRA)
        let mut dark_bgra = vec![0u8; (full_w * full_h * 4) as usize];
        for px in dark_bgra.chunks_exact_mut(4) {
            px[0] = 13;
            px[1] = 7;
            px[2] = 6;
            px[3] = 255;
        }
        let mut doc = MarkupDoc::new();
        doc.push(Annotation::Stroke {
            points: vec![Pt::new(5.0, 20.0), Pt::new(35.0, 20.0)],
            color: Rgba::opaque(251, 191, 36), // Solar Gold highlighter
            width: 16.0,
            highlighter: true,
        });
        let out = render_composition_rgba(
            &dark_bgra,
            full_w,
            full_h,
            VirtualRect::new(0, 0, 40, 40),
            None,
            &doc,
            None,
            false,
        )
        .expect("dark mode highlight render");
        let center = ((20 * 40 + 20) * 4) as usize;
        // Must clearly brighten the dark background (Multiply would have darkened it to <= 6!)
        assert!(out[center] > 70, "expected visible red channel, got {}", out[center]);
        assert!(out[center + 1] > 50, "expected visible green channel, got {}", out[center + 1]);
    }

    #[test]
    fn erase_segment_batches_undo_and_catches_fast_swipes() {
        let mut doc = MarkupDoc::new();
        doc.push(Annotation::Line {
            x1: 50.0,
            y1: 10.0,
            x2: 50.0,
            y2: 90.0,
            color: Rgba::opaque(255, 0, 0),
            width: 2.0,
            arrow: false,
        });
        doc.push(Annotation::Line {
            x1: 70.0,
            y1: 10.0,
            x2: 70.0,
            y2: 90.0,
            color: Rgba::opaque(0, 255, 0),
            width: 2.0,
            arrow: false,
        });
        let mut snapshotted = false;
        // Fast horizontal swipe jumping straight from x=10 to x=95 crosses both thin vertical lines
        assert!(doc.erase_segment(10.0, 50.0, 95.0, 50.0, 6.0, &mut snapshotted));
        assert!(snapshotted);
        assert!(doc.items.is_empty());
        // Single Undo restores BOTH lines erased during that single drag!
        assert!(doc.undo());
        assert_eq!(doc.items.len(), 2);
    }

    #[test]
    fn render_composition_rejects_short_bgra_buffer_without_panicking() {
        let doc = MarkupDoc::new();
        let tiny = vec![0u8; 16];
        assert!(render_composition_rgba(
            &tiny,
            100,
            100,
            VirtualRect::new(0, 0, 10, 10),
            None,
            &doc,
            None,
            false,
        )
        .is_none());
    }
}
