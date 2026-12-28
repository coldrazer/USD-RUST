use std::collections::HashSet;
use std::hash::Hash;

/// An editable list, the counterpart of `SdfListOp`.
#[derive(Clone, PartialEq, Debug)]
pub struct ListOp<T> {
    pub is_explicit: bool,
    pub explicit: Vec<T>,
    pub added: Vec<T>,
    pub prepended: Vec<T>,
    pub appended: Vec<T>,
    pub deleted: Vec<T>,
    pub ordered: Vec<T>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListOpKind {
    Explicit,
    Added,
    Deleted,
    Ordered,
    Prepended,
    Appended,
}

impl<T> Default for ListOp<T> {
    fn default() -> Self {
        ListOp {
            is_explicit: false,
            explicit: vec![],
            added: vec![],
            prepended: vec![],
            appended: vec![],
            deleted: vec![],
            ordered: vec![],
        }
    }
}

impl<T: Clone + PartialEq> ListOp<T> {
    pub fn explicit(items: Vec<T>) -> Self {
        ListOp { is_explicit: true, explicit: items, ..Default::default() }
    }
    pub fn prepended(items: Vec<T>) -> Self {
        ListOp { prepended: items, ..Default::default() }
    }
    pub fn appended(items: Vec<T>) -> Self {
        ListOp { appended: items, ..Default::default() }
    }

    /// Set one list. Switching between explicit and edit mode clears the rest.
    pub fn set(&mut self, kind: ListOpKind, items: Vec<T>) {
        let explicit = kind == ListOpKind::Explicit;
        if explicit != self.is_explicit {
            *self = ListOp { is_explicit: explicit, ..Default::default() };
        }
        *self.list_mut(kind) = items;
    }
    pub fn list_mut(&mut self, kind: ListOpKind) -> &mut Vec<T> {
        match kind {
            ListOpKind::Explicit => &mut self.explicit,
            ListOpKind::Added => &mut self.added,
            ListOpKind::Deleted => &mut self.deleted,
            ListOpKind::Ordered => &mut self.ordered,
            ListOpKind::Prepended => &mut self.prepended,
            ListOpKind::Appended => &mut self.appended,
        }
    }
    pub fn lists(&self) -> [&Vec<T>; 6] {
        [&self.explicit, &self.added, &self.prepended, &self.appended, &self.deleted, &self.ordered]
    }
    /// True when the op says something: any edit, or an explicit list even if
    /// that list is empty.
    pub fn has_keys(&self) -> bool {
        self.is_explicit || self.lists().iter().any(|l| !l.is_empty())
    }

    /// Rewrite every item, dropping those mapped to `None`.
    pub fn map<U>(&self, mut f: impl FnMut(&T) -> Option<U>) -> ListOp<U> {
        let mut m = |v: &Vec<T>| v.iter().filter_map(&mut f).collect::<Vec<U>>();
        ListOp {
            is_explicit: self.is_explicit,
            explicit: m(&self.explicit),
            added: m(&self.added),
            prepended: m(&self.prepended),
            appended: m(&self.appended),
            deleted: m(&self.deleted),
            ordered: m(&self.ordered),
        }
    }
}

impl<T: Clone + Eq + Hash> ListOp<T> {
    /// Apply this op to a weaker list.
    pub fn apply(&self, v: &mut Vec<T>) {
        if self.is_explicit {
            v.clear();
            let mut seen = HashSet::new();
            v.extend(self.explicit.iter().filter(|x| seen.insert(*x)).cloned());
            return;
        }
        if !self.deleted.is_empty() {
            let del: HashSet<&T> = self.deleted.iter().collect();
            v.retain(|x| !del.contains(x));
        }
        for x in &self.added {
            if !v.contains(x) {
                v.push(x.clone());
            }
        }
        for x in self.prepended.iter().rev() {
            if v.first() != Some(x) {
                v.retain(|y| y != x);
                v.insert(0, x.clone());
            }
        }
        for x in &self.appended {
            if v.last() != Some(x) {
                v.retain(|y| y != x);
                v.push(x.clone());
            }
        }
        apply_order(v, &self.ordered);
    }

    /// The op equivalent to applying `inner` first and `self` second, when one
    /// exists. Ops with `add` or `reorder` do not compose.
    pub fn compose(&self, inner: &ListOp<T>) -> Option<ListOp<T>> {
        if self.is_explicit {
            return Some(self.clone());
        }
        if !self.added.is_empty() || !self.ordered.is_empty() {
            if inner.is_explicit {
                let mut v = inner.explicit.clone();
                self.apply(&mut v);
                return Some(ListOp::explicit(v));
            }
            return None;
        }
        if inner.is_explicit {
            let mut v = inner.explicit.clone();
            self.apply(&mut v);
            return Some(ListOp::explicit(v));
        }
        if !inner.added.is_empty() || !inner.ordered.is_empty() {
            return None;
        }
        let mut del = inner.deleted.clone();
        let mut pre = inner.prepended.clone();
        let mut app = inner.appended.clone();
        for x in &self.deleted {
            pre.retain(|y| y != x);
            app.retain(|y| y != x);
            if !del.contains(x) {
                del.push(x.clone());
            }
        }
        for x in &self.prepended {
            del.retain(|y| y != x);
            pre.retain(|y| y != x);
            app.retain(|y| y != x);
        }
        for x in &self.appended {
            del.retain(|y| y != x);
            pre.retain(|y| y != x);
            app.retain(|y| y != x);
        }
        let mut p = self.prepended.clone();
        p.extend(pre);
        app.extend(self.appended.iter().cloned());
        Some(ListOp { prepended: p, appended: app, deleted: del, ..Default::default() })
    }
}

/// Reorder `v` by `order`. Each ordered item carries along the unordered items
/// that follow it; items ahead of every ordered one stay in front.
pub fn apply_order<T: Clone + Eq + Hash>(v: &mut Vec<T>, order: &[T]) {
    if order.is_empty() || v.is_empty() {
        return;
    }
    let mut set = HashSet::new();
    let unique: Vec<&T> = order.iter().filter(|x| set.insert(*x)).collect();
    let mut taken = vec![false; v.len()];
    let mut tail = Vec::with_capacity(v.len());
    for o in unique {
        if let Some(i) = v.iter().position(|x| x == o) {
            let end = (i + 1..v.len()).find(|&k| set.contains(&v[k])).unwrap_or(v.len());
            for (k, t) in taken.iter_mut().enumerate().take(end).skip(i) {
                *t = true;
                tail.push(v[k].clone());
            }
        }
    }
    let mut out: Vec<T> =
        v.iter().zip(&taken).filter(|(_, t)| !**t).map(|(x, _)| x.clone()).collect();
    out.extend(tail);
    *v = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_edits() {
        let mut v = vec![1, 2, 3, 4];
        ListOp { prepended: vec![4, 9], appended: vec![1], deleted: vec![2], ..Default::default() }
            .apply(&mut v);
        assert_eq!(v, [4, 9, 3, 1]);
        ListOp::explicit(vec![7, 7, 8]).apply(&mut v);
        assert_eq!(v, [7, 8]);
    }

    #[test]
    fn reorder_moves_chunks() {
        let mut v = vec!["x", "a", "a1", "b", "b1", "c"];
        apply_order(&mut v, &["c", "a", "zzz"]);
        assert_eq!(v, ["x", "c", "a", "a1", "b", "b1"]);
    }

    #[test]
    fn compose_agrees_with_sequential_application() {
        let a = ListOp { prepended: vec![1, 2], appended: vec![3], deleted: vec![4], ..Default::default() };
        let b = ListOp { prepended: vec![4, 3], appended: vec![1, 5], deleted: vec![2], ..Default::default() };
        let c = a.compose(&b).unwrap();
        let (mut x, mut y) = (vec![9, 4, 2, 1], vec![9, 4, 2, 1]);
        b.apply(&mut x);
        a.apply(&mut x);
        c.apply(&mut y);
        assert_eq!(x, y);
    }
}
