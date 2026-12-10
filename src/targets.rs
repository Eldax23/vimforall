//! Click targets (hint boxes or grid cells) and their labels. Pure logic, no Wayland.

/// Home row first so the most common labels are the easiest to type.
pub const DEFAULT_ALPHABET: &str = "asdfghjklqwertyuiopzxcvbnm";

/// A labeled rectangle in logical overlay coordinates.
#[derive(Debug, Clone)]
pub struct Target {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Target {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// `n` distinct labels of equal length (so none is a prefix of another).
pub fn labels(n: usize, alphabet: &[char]) -> Vec<String> {
    let k = alphabet.len().max(2);
    let mut len = 1;
    while k.pow(len as u32) < n {
        len += 1;
    }
    (0..n).map(|i| label(i, len, alphabet)).collect()
}

/// `i` written in base `alphabet.len()` with exactly `len` digits.
fn label(mut i: usize, len: usize, alphabet: &[char]) -> String {
    let n = alphabet.len();
    let mut out = vec![alphabet[0]; len];
    for slot in out.iter_mut().rev() {
        *slot = alphabet[i % n];
        i /= n;
    }
    out.into_iter().collect()
}

/// Labels rectangles given as (x, y, w, h).
pub fn from_rects(rects: &[(f64, f64, f64, f64)], alphabet: &[char]) -> Vec<Target> {
    labels(rects.len(), alphabet)
        .into_iter()
        .zip(rects)
        .map(|(label, &(x, y, w, h))| Target { label, x, y, w, h })
        .collect()
}

/// Splits a `width` x `height` area into cells of roughly `target` size,
/// shrinking the grid if needed so every cell gets a label of at most two characters.
pub fn grid(width: f64, height: f64, target: f64, alphabet: &[char]) -> Vec<Target> {
    let n = alphabet.len().max(1);
    let target = target.max(1.0);
    let mut cols = ((width / target).round() as usize).max(1);
    let mut rows = ((height / target).round() as usize).max(1);
    while cols * rows > n * n {
        if cols >= rows {
            cols -= 1;
        } else {
            rows -= 1;
        }
    }
    let (cw, ch) = (width / cols as f64, height / rows as f64);
    let rects: Vec<_> = (0..rows * cols)
        .map(|i| ((i % cols) as f64 * cw, (i / cols) as f64 * ch, cw, ch))
        .collect();
    from_rects(&rects, alphabet)
}

pub fn has_prefix(targets: &[Target], prefix: &str) -> bool {
    targets.iter().any(|t| t.label.starts_with(prefix))
}

pub fn find<'a>(targets: &'a [Target], label: &str) -> Option<&'a Target> {
    targets.iter().find(|t| t.label == label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn abc() -> Vec<char> {
        DEFAULT_ALPHABET.chars().collect()
    }

    #[test]
    fn grid_labels_unique_two_chars() {
        let g = grid(1536.0, 864.0, 48.0, &abc());
        assert_eq!(g.len(), 32 * 18);
        let set: HashSet<_> = g.iter().map(|c| c.label.clone()).collect();
        assert_eq!(set.len(), g.len());
        assert!(g.iter().all(|c| c.label.chars().count() == 2));
    }

    #[test]
    fn grid_shrinks_to_fit_alphabet() {
        assert!(grid(4000.0, 4000.0, 10.0, &['a', 'b', 'c']).len() <= 9);
    }

    #[test]
    fn label_lengths_grow_with_count() {
        assert!(labels(26, &abc()).iter().all(|l| l.len() == 1));
        assert!(labels(27, &abc()).iter().all(|l| l.len() == 2));
        let many = labels(1000, &abc());
        assert!(many.iter().all(|l| l.len() == 3));
        assert_eq!(many.iter().collect::<HashSet<_>>().len(), 1000);
    }

    #[test]
    fn find_and_prefix() {
        let g = grid(1536.0, 864.0, 48.0, &abc());
        assert!(has_prefix(&g, "a"));
        assert_eq!(find(&g, "as").unwrap().label, "as");
    }

    #[test]
    fn grid_covers_area() {
        let g = grid(1536.0, 864.0, 48.0, &abc());
        let last = g.last().unwrap();
        assert!((last.x + last.w - 1536.0).abs() < 1e-6);
        assert!((last.y + last.h - 864.0).abs() < 1e-6);
    }
}
