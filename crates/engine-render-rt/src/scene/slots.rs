//! Slot storage behind the scene's generation-checked handles.

pub(super) struct Slot<T> {
    generation: u32,
    pub(super) value: Option<T>,
}

/// Slot storage with generation-checked handles and a free list.
pub(super) struct Slots<T> {
    pub(super) slots: Vec<Slot<T>>,
    free: Vec<u32>,
    pub(super) live: u32,
}

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            live: 0,
        }
    }
}

impl<T> Slots<T> {
    pub(super) fn insert(&mut self, value: T) -> (u32, u32) {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.value = Some(value);
            return (index, slot.generation);
        }
        self.slots.push(Slot {
            generation: 0,
            value: Some(value),
        });
        ((self.slots.len() - 1) as u32, 0)
    }

    pub(super) fn get(&self, index: u32, generation: u32) -> Option<&T> {
        self.slots
            .get(index as usize)
            .filter(|s| s.generation == generation)
            .and_then(|s| s.value.as_ref())
    }

    pub(super) fn get_mut(&mut self, index: u32, generation: u32) -> Option<&mut T> {
        self.slots
            .get_mut(index as usize)
            .filter(|s| s.generation == generation)
            .and_then(|s| s.value.as_mut())
    }

    pub(super) fn remove(&mut self, index: u32, generation: u32) -> Option<T> {
        let slot = self
            .slots
            .get_mut(index as usize)
            .filter(|s| s.generation == generation)?;
        let value = slot.value.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(index);
        self.live -= 1;
        Some(value)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (u32, &T)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.value.as_ref().map(|v| (i as u32, v)))
    }

    pub(super) fn len(&self) -> u32 {
        self.slots.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_reject_stale_handles_and_reuse_indices() {
        let mut slots = Slots::default();
        let (a, ga) = slots.insert("a");
        let (b, _) = slots.insert("b");
        assert_eq!((a, b), (0, 1));
        assert_eq!(slots.remove(a, ga), Some("a"));
        assert_eq!(slots.get(a, ga), None);
        assert_eq!(slots.remove(a, ga), None);
        let (c, gc) = slots.insert("c");
        assert_eq!(c, a);
        assert_ne!(gc, ga);
        assert_eq!(slots.get(c, gc), Some(&"c"));
        assert_eq!(slots.live, 2);
        assert_eq!(slots.iter().count(), 2);
    }
}
