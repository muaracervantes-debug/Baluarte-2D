//! Player resource stockpile displayed in the in-game HUD.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceInventory {
    pub wood: u32,
    pub stone: u32,
    pub iron: u32,
    pub coal: u32,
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
