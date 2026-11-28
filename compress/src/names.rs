//! Name sets that stand for the union of every enclosing scope's names without copying them.
//!
//! `tighten_body` asks, per block and per `collapse` round, whether a name is bound here or in
//! any enclosing scope. Copying the toplevel's names into a fresh set for each block made that
//! quadratic on large modules; these share each scope's (cached) set instead.

use ast::fx::FxHashSet as HashSet;
use std::rc::Rc;

/// The union of shared name sets. A layer is not copied; `contains` asks each.
#[derive(Clone, Default, Debug)]
pub(crate) struct Names {
    layers: Vec<Rc<HashSet<String>>>,
}

impl Names {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Add `set` to the union (an empty one is skipped).
    pub(crate) fn push(&mut self, set: Rc<HashSet<String>>) {
        if !set.is_empty() {
            self.layers.push(set);
        }
    }

    pub(crate) fn push_set(&mut self, set: HashSet<String>) {
        if !set.is_empty() {
            self.layers.push(Rc::new(set));
        }
    }

    /// Add every layer of `other`.
    pub(crate) fn extend(&mut self, other: &Names) {
        self.layers.extend(other.layers.iter().cloned());
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.layers.iter().any(|l| l.contains(name))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
}

impl From<HashSet<String>> for Names {
    fn from(set: HashSet<String>) -> Self {
        let mut n = Names::new();
        n.push_set(set);
        n
    }
}

/// Names declared along a scope chain where an inner binding hides an outer one: built
/// outermost first, each step `set.retain(|n| !hides.contains(n)); set.extend(adds)`.
/// Answered from the innermost step without building the set.
#[derive(Clone, Default, Debug)]
pub(crate) struct Shadowed {
    /// (hides, adds) per step, outermost first.
    steps: Vec<(Rc<HashSet<String>>, Rc<HashSet<String>>)>,
}

impl Shadowed {
    pub(crate) fn push(&mut self, hides: Rc<HashSet<String>>, adds: Rc<HashSet<String>>) {
        self.steps.push((hides, adds));
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        for (hides, adds) in self.steps.iter().rev() {
            if adds.contains(name) {
                return true;
            }
            if hides.contains(name) {
                return false;
            }
        }
        false
    }
}
