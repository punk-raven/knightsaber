//! Follows who needs whom, to tell packages that are only used for development.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use super::Usage;

/// The packages of a lock file by a key that is unique in it.
pub(super) struct Graph<K> {
    needs: HashMap<K, Vec<K>>,
    /// What the project itself asks for.
    production: Vec<K>,
    development: Vec<K>,
}

impl<K> Default for Graph<K> {
    fn default() -> Self {
        Self {
            needs: HashMap::new(),
            production: Vec::new(),
            development: Vec::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> Graph<K> {
    pub fn add_root(&mut self, key: K, is_development: bool) {
        if is_development {
            self.development.push(key);
        } else {
            self.production.push(key);
        }
    }

    pub fn add_needs(&mut self, key: K, needs: impl IntoIterator<Item = K>) {
        self.needs.entry(key).or_default().extend(needs);
    }

    pub fn usages(&self) -> Usages<K> {
        let roots = self.production.iter().chain(&self.development);
        Usages {
            direct: roots.cloned().collect(),
            production: self.reachable(&self.production),
            development: self.reachable(&self.development),
        }
    }

    /// Looks at every package once, so circles do not matter.
    fn reachable(&self, roots: &[K]) -> HashSet<K> {
        let mut reached: HashSet<K> = roots.iter().cloned().collect();
        let mut waiting: Vec<&K> = roots.iter().collect();
        while let Some(key) = waiting.pop() {
            for need in self.needs.get(key).into_iter().flatten() {
                if reached.insert(need.clone()) {
                    waiting.push(need);
                }
            }
        }
        reached
    }
}

pub(super) struct Usages<K> {
    direct: HashSet<K>,
    production: HashSet<K>,
    development: HashSet<K>,
}

impl<K: Eq + Hash> Usages<K> {
    /// A package that nothing leads to has no known usage.
    pub fn of(&self, key: &K) -> Usage {
        let is_in_production = self.production.contains(key);
        let is_known = is_in_production || self.development.contains(key);
        Usage {
            is_direct: is_known.then(|| self.direct.contains(key)),
            is_only_for_development: is_known.then_some(!is_in_production),
        }
    }
}
