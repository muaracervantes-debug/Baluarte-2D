//! Player resource stockpile displayed in the in-game HUD.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceInventory {
    pub wood: u32,
    pub stone: u32,
    pub iron: u32,
    pub coal: u32,
}

impl ResourceInventory {
    pub fn add(&mut self, other: Self) {
        self.wood = self.wood.saturating_add(other.wood);
        self.stone = self.stone.saturating_add(other.stone);
        self.iron = self.iron.saturating_add(other.iron);
        self.coal = self.coal.saturating_add(other.coal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_inventory_starts_empty() {
        assert_eq!(
            ResourceInventory::default(),
            ResourceInventory {
                wood: 0,
                stone: 0,
                iron: 0,
                coal: 0,
            }
        );
    }
}
