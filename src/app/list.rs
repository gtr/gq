use crossterm::event::KeyCode;

#[derive(Clone, Copy)]
pub(super) enum Movement {
    Previous,
    Next,
    First,
    Last,
    Stay,
}

impl Movement {
    pub fn from_key(key: KeyCode) -> Option<Self> {
        match key {
            KeyCode::Char('j') | KeyCode::Down => Some(Self::Next),
            KeyCode::Char('k') | KeyCode::Up => Some(Self::Previous),
            KeyCode::Home => Some(Self::First),
            KeyCode::End => Some(Self::Last),
            _ => None,
        }
    }

    fn index(self, current: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        match self {
            Self::Previous => current.saturating_sub(1),
            Self::Next => current.saturating_add(1),
            Self::First => 0,
            Self::Last => last,
            Self::Stay => current,
        }
        .min(last)
    }

    /// Skip separators in the direction of travel. At a boundary, look back.
    pub fn seek<T>(self, current: usize, rows: &[T], selectable: impl Fn(&T) -> bool) -> usize {
        let start = self.index(current, rows.len());
        let forward = || (start..rows.len()).find(|&i| selectable(&rows[i]));
        let backward = || {
            (0..=start)
                .rev()
                .find(|&i| rows.get(i).is_some_and(&selectable))
        };
        match self {
            Self::Previous | Self::Last => backward().or_else(forward),
            _ => forward().or_else(backward),
        }
        .unwrap_or(0)
    }
}

/// A flat list. Status and Log have additional non-selectable rows.
pub struct List<T> {
    items: Option<Vec<T>>,
    selected: usize,
    offset: usize,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            items: None,
            selected: 0,
            offset: 0,
        }
    }
}

impl<T> List<T> {
    pub fn items(&self) -> &[T] {
        self.items.as_deref().unwrap_or_default()
    }

    pub fn loaded(&self) -> bool {
        self.items.is_some()
    }

    pub fn selected(&self) -> Option<&T> {
        self.items().get(self.selected)
    }

    pub fn replace(&mut self, items: Vec<T>) {
        self.selected = self.selected.min(items.len().saturating_sub(1));
        self.items = Some(items);
    }

    /// Preserve identity across a reorder, falling back to the active checkout.
    pub fn restore(
        &mut self,
        items: Vec<T>,
        same: impl Fn(&T, &T) -> bool,
        active: impl Fn(&T) -> bool,
    ) {
        self.selected = self
            .selected()
            .and_then(|old| items.iter().position(|item| same(old, item)))
            .or_else(|| items.iter().position(active))
            .unwrap_or(0);
        self.items = Some(items);
    }

    pub fn navigate(&mut self, key: KeyCode) -> bool {
        let Some(movement) = Movement::from_key(key) else {
            return false;
        };
        self.selected = movement.index(self.selected, self.items().len());
        true
    }

    pub fn visible(&mut self, height: usize) -> impl Iterator<Item = (bool, &T)> {
        self.offset = scrolled(self.selected, self.offset, height);
        self.items()
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(height)
            .map(|(i, item)| (i == self.selected, item))
    }
}

pub fn scrolled(selected: usize, offset: usize, height: usize) -> usize {
    if height == 0 {
        return 0;
    }
    offset.clamp((selected + 1).saturating_sub(height), selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_separators_and_stops_at_edges() {
        use Movement::*;
        let rows = [false, true, false, true, false];
        let seek = |m: Movement, i| m.seek(i, &rows, |&ok| ok);
        assert_eq!(seek(First, 3), 1);
        assert_eq!(seek(Previous, 1), 1);
        assert_eq!(seek(Next, 1), 3);
        assert_eq!(seek(Last, 0), 3);
        assert_eq!(seek(Next, 3), 3);
        assert_eq!(seek(Previous, 3), 1);
        assert_eq!(Stay.seek(1, &[] as &[bool], |&ok| ok), 0);
    }

    #[test]
    fn navigation_survives_refresh_and_resize() {
        let mut list = List::default();
        assert!(!list.loaded());
        list.navigate(KeyCode::End);
        list.replace(vec![1, 2, 3]);
        list.navigate(KeyCode::End);
        assert_eq!(
            list.visible(2).collect::<Vec<_>>(),
            [(false, &2), (true, &3)]
        );
        list.restore(vec![3, 2, 1], PartialEq::eq, |n| *n == 1);
        assert_eq!(list.visible(1).next(), Some((true, &3)));
        list.restore(vec![2, 1], PartialEq::eq, |n| *n == 1);
        assert_eq!(list.selected(), Some(&1));
        list.replace(vec![]);
        assert!(list.loaded());
        assert_eq!(list.selected(), None);
        assert_eq!(list.visible(0).count(), 0);
    }
}
