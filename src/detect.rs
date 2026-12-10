//! Finds things that look clickable in a screenshot: words, icons, outlined boxes.
//!
//! Edge detection -> dilation (merges letters into words, icon parts into icons)
//! -> connected components -> size/shape filtering -> drop boxes nested in others.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.x + o.w <= self.x + self.w && o.y + o.h <= self.y + self.h
    }
}

/// Grayscale image, one byte per pixel.
pub struct Gray<'a> {
    pub data: &'a [u8],
    pub w: usize,
    pub h: usize,
}

/// `scale` = physical pixels per logical pixel; thresholds are tuned in logical pixels.
/// Shapes closer than `merge` logical pixels horizontally become one target
/// (~8 joins letters into words, ~14 joins words into phrases).
pub fn detect(img: &Gray, scale: f64, merge: f64) -> Vec<Rect> {
    let (w, h) = (img.w, img.h);
    if w < 2 || h < 2 {
        return vec![];
    }
    let px = |l: f64| (l * scale).round().max(1.0) as usize;

    // 1. Edges: strong local contrast to the right or below.
    const THRESHOLD: i16 = 26;
    let mut edge = vec![false; w * h];
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let i = y * w + x;
            let g = img.data[i] as i16;
            let dx = (g - img.data[i + 1] as i16).abs();
            let dy = (g - img.data[i + w] as i16).abs();
            edge[i] = dx.max(dy) > THRESHOLD;
        }
    }

    // 2. Dilate: wide horizontally (join letters/words), narrow vertically (keep lines apart).
    //    Each side grows by half the gap, so gaps up to `merge` close.
    let dil = dilate_v(&dilate_h(&edge, w, h, px(merge / 2.0)), w, h, px(1.5));

    // 3. Connected components over the dilated mask; bbox from real edge pixels only.
    let (min_side, max_h, max_w) = (px(5.0) as i32, px(70.0) as i32, px(1400.0) as i32);
    let mut seen = vec![false; w * h];
    let mut stack = Vec::new();
    let mut boxes = Vec::new();
    for start in 0..w * h {
        if !dil[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let mut edges = 0usize;
        let mut too_big = false;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            if edge[i] {
                edges += 1;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            if !too_big && (x1.saturating_sub(x0) as i32 > max_w || y1.saturating_sub(y0) as i32 > max_h) {
                too_big = true;
            }
            let mut push = |j: usize| {
                if dil[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 { push(i - 1); }
            if x + 1 < w { push(i + 1); }
            if y > 0 { push(i - w); }
            if y + 1 < h { push(i + w); }
        }
        if too_big || edges == 0 {
            continue;
        }
        let r = Rect { x: x0 as i32, y: y0 as i32, w: (x1 - x0 + 1) as i32, h: (y1 - y0 + 1) as i32 };
        // Thin lines (separators, underlines) and specks.
        if r.h < min_side || r.w < min_side {
            continue;
        }
        // Very dense blobs are photos/video, not UI.
        let density = edges as f64 / (r.w as f64 * r.h as f64);
        if density > 0.6 && r.w * r.h > (px(40.0) * px(40.0)) as i32 {
            continue;
        }
        boxes.push(r);
    }

    // 4. Keep the outer box when one target sits inside another (e.g. text inside a button).
    boxes.sort_by_key(|r| std::cmp::Reverse(r.w * r.h));
    let mut out: Vec<Rect> = Vec::with_capacity(boxes.len());
    for b in boxes {
        if !out.iter().any(|o| o.contains(&b)) {
            out.push(b);
        }
    }
    // Reading order: top-to-bottom in bands, then left-to-right.
    let band = px(12.0) as i32;
    out.sort_by_key(|r| ((r.y + r.h / 2) / band, r.x));
    out
}

fn dilate_h(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for y in 0..h {
        let row = &m[y * w..(y + 1) * w];
        // Distance to the nearest set pixel on the left, then on the right.
        let mut last: Option<usize> = None;
        for x in 0..w {
            if row[x] {
                last = Some(x);
            }
            if last.is_some_and(|l| x - l <= r) {
                out[y * w + x] = true;
            }
        }
        last = None;
        for x in (0..w).rev() {
            if row[x] {
                last = Some(x);
            }
            if last.is_some_and(|l| l - x <= r) {
                out[y * w + x] = true;
            }
        }
    }
    out
}

fn dilate_v(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for x in 0..w {
        let mut last: Option<usize> = None;
        for y in 0..h {
            if m[y * w + x] {
                last = Some(y);
            }
            if last.is_some_and(|l| y - l <= r) {
                out[y * w + x] = true;
            }
        }
        last = None;
        for y in (0..h).rev() {
            if m[y * w + x] {
                last = Some(y);
            }
            if last.is_some_and(|l| l - y <= r) {
                out[y * w + x] = true;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: usize, h: usize) -> Vec<u8> {
        vec![30; w * h]
    }

    fn fill(img: &mut [u8], w: usize, x: usize, y: usize, rw: usize, rh: usize, v: u8) {
        for yy in y..y + rh {
            for xx in x..x + rw {
                img[yy * w + xx] = v;
            }
        }
    }

    #[test]
    fn finds_separate_blobs() {
        let (w, h) = (400, 200);
        let mut img = canvas(w, h);
        fill(&mut img, w, 20, 20, 40, 12, 220); // "word"
        fill(&mut img, w, 200, 120, 16, 16, 220); // "icon"
        let r = detect(&Gray { data: &img, w, h }, 1.0, 8.0);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].x <= 20 && r[0].y <= 20);
    }

    #[test]
    fn letters_merge_into_word() {
        let (w, h) = (300, 100);
        let mut img = canvas(w, h);
        for i in 0..5 {
            fill(&mut img, w, 20 + i * 9, 40, 6, 12, 220);
        }
        let r = detect(&Gray { data: &img, w, h }, 1.0, 8.0);
        assert_eq!(r.len(), 1, "{r:?}");
    }

    #[test]
    fn drops_lines_and_nested() {
        let (w, h) = (400, 200);
        let mut img = canvas(w, h);
        fill(&mut img, w, 10, 150, 300, 1, 220); // separator line
        // outlined button with text inside
        fill(&mut img, w, 100, 40, 120, 1, 220);
        fill(&mut img, w, 100, 70, 120, 1, 220);
        fill(&mut img, w, 100, 40, 1, 31, 220);
        fill(&mut img, w, 219, 40, 1, 31, 220);
        fill(&mut img, w, 140, 50, 30, 10, 220);
        let r = detect(&Gray { data: &img, w, h }, 1.0, 8.0);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!((r[0].w - 120).abs() <= 1, "{r:?}");
    }

    #[test]
    fn words_merge_into_phrase_only_with_bigger_merge() {
        let (w, h) = (400, 100);
        let mut img = canvas(w, h);
        fill(&mut img, w, 20, 40, 40, 12, 220);
        fill(&mut img, w, 70, 40, 40, 12, 220); // 10px gap
        assert_eq!(detect(&Gray { data: &img, w, h }, 1.0, 8.0).len(), 2);
        assert_eq!(detect(&Gray { data: &img, w, h }, 1.0, 14.0).len(), 1);
    }

    #[test]
    fn drops_huge_regions() {
        let (w, h) = (800, 600);
        let mut img = canvas(w, h);
        // noisy "photo"
        for y in 50..450 {
            for x in 50..650 {
                img[y * w + x] = if (x * 7 + y * 13) % 3 == 0 { 250 } else { 0 };
            }
        }
        let r = detect(&Gray { data: &img, w, h }, 1.0, 8.0);
        assert!(r.is_empty(), "{r:?}");
    }
}
