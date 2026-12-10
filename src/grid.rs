//! Screen grid layout and label assignment. Pure logic, no Wayland.

/// Home row first so the most common labels are the easiest to type.
pub const DEFAULT_ALPHABET: &str = "asdfghjklqwertyuiopzxcvbnm";

#[derive(Debug, Clone)]
pub struct Cell {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Cell {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone)]
pub struct Grid {
    pub cells: Vec<Cell>,
}

impl Grid {
    /// Splits a `width` x `height` area into cells of roughly `target` size,
    /// shrinking the grid if needed so every cell gets a label of at most two characters.
    pub fn new(width: f64, height: f64, target: f64, alphabet: &[char]) -> Grid {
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
        let label_len = if cols * rows <= n { 1 } else { 2 };
        let (cw, ch) = (width / cols as f64, height / rows as f64);

        let cells = (0..rows * cols)
            .map(|i| Cell {
                label: label(i, label_len, alphabet),
                x: (i % cols) as f64 * cw,
                y: (i / cols) as f64 * ch,
                w: cw,
                h: ch,
            })
            .collect();
        Grid { cells }
    }

    /// True if at least one label starts with `prefix`.
    pub fn has_prefix(&self, prefix: &str) -> bool {
        self.cells.iter().any(|c| c.label.starts_with(prefix))
    }

    pub fn find(&self, label: &str) -> Option<&Cell> {
        self.cells.iter().find(|c| c.label == label)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn abc() -> Vec<char> {
        DEFAULT_ALPHABET.chars().collect()
    }

    #[test]
    fn labels_are_unique_and_two_chars() {
        let g = Grid::new(1536.0, 864.0, 48.0, &abc());
        assert_eq!(g.cells.len(), 32 * 18);
        let set: HashSet<_> = g.cells.iter().map(|c| c.label.clone()).collect();
        assert_eq!(set.len(), g.cells.len());
        assert!(g.cells.iter().all(|c| c.label.chars().count() == 2));
    }

    #[test]
    fn grid_shrinks_to_fit_alphabet() {
        let g = Grid::new(4000.0, 4000.0, 10.0, &['a', 'b', 'c']);
        assert!(g.cells.len() <= 9);
    }

    #[test]
    fn single_char_labels_when_few_cells() {
        let g = Grid::new(100.0, 100.0, 50.0, &abc());
        assert_eq!(g.cells.len(), 4);
        assert!(g.cells.iter().all(|c| c.label.len() == 1));
    }

    #[test]
    fn find_and_prefix() {
        let g = Grid::new(1536.0, 864.0, 48.0, &abc());
        assert!(g.has_prefix("a"));
        let c = g.find("as").unwrap();
        assert_eq!(c.label, "as");
        assert!(g.find("zz").is_none() || g.has_prefix("z"));
    }

    #[test]
    fn cells_cover_screen() {
        let g = Grid::new(1536.0, 864.0, 48.0, &abc());
        let last = g.cells.last().unwrap();
        assert!((last.x + last.w - 1536.0).abs() < 1e-6);
        assert!((last.y + last.h - 864.0).abs() < 1e-6);
    }
}
