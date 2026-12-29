//! O(1) safe-Rust LRU memory/VRAM byte budgeter.

use std::collections::HashMap;

use crate::guid::AssetId;

#[derive(Debug, Clone)]
struct LruNode {
    id: AssetId,
    bytes: u64,
    prev: Option<usize>, // closer to MRU head
    next: Option<usize>, // closer to LRU tail
    alive: bool,
}

/// Safe, O(1) index-based doubly-linked LRU tracker bounded by a byte budget.
#[derive(Debug, Clone)]
pub struct LruBudget {
    budget_bytes: u64,
    used_bytes: u128,
    nodes: Vec<LruNode>,
    free_list: Vec<usize>,
    index: HashMap<AssetId, usize>,
    head: Option<usize>, // most recently used
    tail: Option<usize>, // least recently used
}

impl LruBudget {
    /// Creates an empty budgeter with the specified byte limit.
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            budget_bytes,
            used_bytes: 0,
            nodes: Vec::new(),
            free_list: Vec::new(),
            index: HashMap::new(),
            head: None,
            tail: None,
        }
    }

    /// Returns the configured byte budget.
    #[inline]
    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// Updates the configured byte budget.
    #[inline]
    pub fn set_budget_bytes(&mut self, budget_bytes: u64) {
        self.budget_bytes = budget_bytes;
    }

    /// Returns the resident byte total, saturated at u64::MAX.
    #[inline]
    pub fn used_bytes(&self) -> u64 {
        self.used_bytes.min(u128::from(u64::MAX)) as u64
    }

    /// Number of tracked assets.
    #[inline]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Returns `true` if no assets are tracked.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Returns `true` if `id` is currently tracked.
    #[inline]
    pub fn contains(&self, id: AssetId) -> bool {
        self.index.contains_key(&id)
    }

    /// Returns the tracked byte size of `id`, if present.
    pub fn size_of(&self, id: AssetId) -> Option<u64> {
        let &slot = self.index.get(&id)?;
        self.nodes.get(slot).filter(|n| n.alive).map(|n| n.bytes)
    }

    /// Returns the least recently used [`AssetId`], if any.
    pub fn peek_lru(&self) -> Option<AssetId> {
        self.tail
            .and_then(|slot| self.nodes.get(slot))
            .map(|n| n.id)
    }

    /// Inserts or updates `id` with size `bytes` and marks it most recently used.
    pub fn register(&mut self, id: AssetId, bytes: u64) {
        if let Some(&slot) = self.index.get(&id) {
            if let Some(node) = self.nodes.get_mut(slot) {
                self.used_bytes -= u128::from(node.bytes);
                node.bytes = bytes;
                self.used_bytes += u128::from(bytes);
            }
            self.move_to_front(slot);
            return;
        }

        let slot = if let Some(reused) = self.free_list.pop() {
            if let Some(node) = self.nodes.get_mut(reused) {
                *node = LruNode {
                    id,
                    bytes,
                    prev: None,
                    next: None,
                    alive: true,
                };
            }
            reused
        } else {
            let slot = self.nodes.len();
            self.nodes.push(LruNode {
                id,
                bytes,
                prev: None,
                next: None,
                alive: true,
            });
            slot
        };

        self.index.insert(id, slot);
        self.used_bytes += u128::from(bytes);
        self.push_front(slot);
    }

    /// Marks `id` as most recently used. Returns `true` if `id` was present.
    pub fn touch(&mut self, id: AssetId) -> bool {
        let Some(&slot) = self.index.get(&id) else {
            return false;
        };
        self.move_to_front(slot);
        true
    }

    /// Removes `id` from tracking, returning its byte size if present.
    pub fn remove(&mut self, id: AssetId) -> Option<u64> {
        let slot = self.index.remove(&id)?;
        let bytes = self.unlink_and_free(slot)?;
        self.used_bytes -= u128::from(bytes);
        Some(bytes)
    }

    /// Evicts least recently used entries until `used_bytes <= budget_bytes`.
    pub fn evict_to_budget(&mut self) -> Vec<AssetId> {
        self.evict_to_budget_with(|_| true)
    }

    /// Evicts least recently used entries satisfying `can_evict` until
    /// `used_bytes <= budget_bytes` or no evictable entries remain.
    pub fn evict_to_budget_with<F>(&mut self, mut can_evict: F) -> Vec<AssetId>
    where
        F: FnMut(AssetId) -> bool,
    {
        let mut evicted = Vec::new();
        let mut cursor = self.tail;

        while self.used_bytes > u128::from(self.budget_bytes) {
            let Some(slot) = cursor else {
                break;
            };
            let Some(node) = self.nodes.get(slot) else {
                break;
            };
            let prev = node.prev;
            let id = node.id;
            if can_evict(id) {
                self.index.remove(&id);
                if let Some(bytes) = self.unlink_and_free(slot) {
                    self.used_bytes -= u128::from(bytes);
                }
                evicted.push(id);
            }
            cursor = prev;
        }

        evicted
    }

    fn push_front(&mut self, slot: usize) {
        let old_head = self.head;
        if let Some(node) = self.nodes.get_mut(slot) {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(head_slot) = old_head
            && let Some(head_node) = self.nodes.get_mut(head_slot)
        {
            head_node.prev = Some(slot);
        } else {
            self.tail = Some(slot);
        }
        self.head = Some(slot);
    }

    fn unlink(&mut self, slot: usize) {
        let (prev, next) = match self.nodes.get(slot) {
            Some(node) => (node.prev, node.next),
            None => return,
        };
        if let Some(prev_slot) = prev
            && let Some(prev_node) = self.nodes.get_mut(prev_slot)
        {
            prev_node.next = next;
        } else {
            self.head = next;
        }
        if let Some(next_slot) = next
            && let Some(next_node) = self.nodes.get_mut(next_slot)
        {
            next_node.prev = prev;
        } else {
            self.tail = prev;
        }
        if let Some(node) = self.nodes.get_mut(slot) {
            node.prev = None;
            node.next = None;
        }
    }

    fn move_to_front(&mut self, slot: usize) {
        if self.head == Some(slot) {
            return;
        }
        self.unlink(slot);
        self.push_front(slot);
    }

    fn unlink_and_free(&mut self, slot: usize) -> Option<u64> {
        self.unlink(slot);
        let node = self.nodes.get_mut(slot)?;
        if !node.alive {
            return None;
        }
        node.alive = false;
        let bytes = node.bytes;
        self.free_list.push(slot);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_oldest_untouched_entries_first() {
        let mut budget = LruBudget::new(200);
        let a = AssetId(1);
        let b = AssetId(2);
        let c = AssetId(3);

        budget.register(a, 100);
        budget.register(b, 100);
        assert!(budget.touch(a)); // b is now LRU
        budget.register(c, 100); // used = 300, order MRU->LRU: c, a, b

        assert_eq!(budget.used_bytes(), 300);
        assert_eq!(budget.peek_lru(), Some(b));

        let evicted = budget.evict_to_budget();
        assert_eq!(evicted, vec![b]);
        assert_eq!(budget.used_bytes(), 200);
        assert!(budget.contains(a));
        assert!(budget.contains(c));
        assert!(!budget.contains(b));
    }

    #[test]
    fn lru_update_replaces_size_and_promotes_to_mru() {
        let mut budget = LruBudget::new(150);
        let a = AssetId(1);
        let b = AssetId(2);

        budget.register(a, 80);
        budget.register(b, 60);
        budget.register(a, 120); // used = 180, b is now LRU

        assert_eq!(budget.used_bytes(), 180);
        assert_eq!(budget.size_of(a), Some(120));
        assert_eq!(budget.peek_lru(), Some(b));

        let evicted = budget.evict_to_budget();
        assert_eq!(evicted, vec![b]);
        assert_eq!(budget.used_bytes(), 120);
    }

    #[test]
    fn lru_remove_and_free_list_reuse_keep_invariants() {
        let mut budget = LruBudget::new(100);
        let a = AssetId(1);
        let b = AssetId(2);
        let c = AssetId(3);

        budget.register(a, 40);
        budget.register(b, 40);
        assert_eq!(budget.remove(a), Some(40));
        assert_eq!(budget.remove(a), None);
        assert_eq!(budget.used_bytes(), 40);
        assert!(!budget.touch(a));

        budget.register(c, 90);
        assert_eq!(budget.used_bytes(), 130);
        let evicted = budget.evict_to_budget();
        assert_eq!(evicted, vec![b]);
        assert_eq!(budget.used_bytes(), 90);
        assert_eq!(budget.len(), 1);
    }

    #[test]
    fn lru_evict_with_predicate_skips_pinned_entries() {
        let mut budget = LruBudget::new(100);
        let pinned = AssetId(1);
        let unpinned = AssetId(2);
        let newest = AssetId(3);

        budget.register(pinned, 60);
        budget.register(unpinned, 60);
        budget.register(newest, 40);

        let evicted = budget.evict_to_budget_with(|id| id != pinned);
        assert_eq!(evicted, vec![unpinned]);
        assert_eq!(budget.used_bytes(), 100);
        assert!(budget.contains(pinned));
        assert!(budget.contains(newest));
    }

    #[test]
    fn overflow_does_not_hide_resident_bytes() {
        let mut budget = LruBudget::new(u64::MAX);
        budget.register(AssetId(1), u64::MAX);
        budget.register(AssetId(2), 7);
        assert_eq!(budget.evict_to_budget(), [AssetId(1)]);
        assert_eq!(budget.used_bytes(), 7);
    }
}
