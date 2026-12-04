//! Player resource stockpile displayed in the in-game HUD.

use baluarte_2d::Tile;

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

    /// Returns the resource yielded by continuously mining one terrain tile.
    /// Dirt and exposed stone provide stone; grass is not mineable.
    pub const fn mined_from(tile: Tile) -> Self {
        match tile {
            Tile::Dirt | Tile::Stone => Self {
                stone: 1,
                ..Self::EMPTY
            },
            Tile::Iron => Self {
                iron: 1,
                ..Self::EMPTY
            },
            Tile::Coal => Self {
                coal: 1,
                ..Self::EMPTY
            },
            Tile::Empty | Tile::Grass | Tile::Water => Self::EMPTY,
        }
    }

    pub const EMPTY: Self = Self {
        wood: 0,
        stone: 0,
        iron: 0,
        coal: 0,
    };

    pub const fn can_afford(self, cost: Self) -> bool {
        self.wood >= cost.wood
            && self.stone >= cost.stone
            && self.iron >= cost.iron
            && self.coal >= cost.coal
    }

    /// Deducts a recipe atomically. An unaffordable recipe leaves inventory unchanged.
    pub fn try_spend(&mut self, cost: Self) -> bool {
        if !self.can_afford(cost) {
            return false;
        }
        self.wood -= cost.wood;
        self.stone -= cost.stone;
        self.iron -= cost.iron;
        self.coal -= cost.coal;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_inventory_starts_empty() {
        assert_eq!(ResourceInventory::default(), ResourceInventory::EMPTY);
    }

    #[test]
    fn mining_ground_gives_stone_and_ores_give_their_own_resource() {
        assert_eq!(
            ResourceInventory::mined_from(Tile::Grass),
            ResourceInventory::EMPTY
        );
        assert_eq!(ResourceInventory::mined_from(Tile::Dirt).stone, 1);
        assert_eq!(ResourceInventory::mined_from(Tile::Stone).stone, 1);
        assert_eq!(ResourceInventory::mined_from(Tile::Iron).iron, 1);
        assert_eq!(ResourceInventory::mined_from(Tile::Coal).coal, 1);
        assert_eq!(
            ResourceInventory::mined_from(Tile::Water),
            ResourceInventory::EMPTY
        );
        assert_eq!(
            ResourceInventory::mined_from(Tile::Empty),
            ResourceInventory::EMPTY
        );
    }

    #[test]
    fn recipe_spending_is_atomic_and_checks_all_resource_types() {
        let cost = ResourceInventory {
            iron: 10,
            stone: 5,
            coal: 2,
            ..ResourceInventory::EMPTY
        };
        let mut insufficient = ResourceInventory {
            iron: 10,
            stone: 4,
            coal: 2,
            ..ResourceInventory::EMPTY
        };
        let before = insufficient;
        assert!(!insufficient.try_spend(cost));
        assert_eq!(insufficient, before);

        let mut enough = ResourceInventory {
            iron: 12,
            stone: 8,
            coal: 5,
            ..ResourceInventory::EMPTY
        };
        assert!(enough.try_spend(cost));
        assert_eq!(
            enough,
            ResourceInventory {
                iron: 2,
                stone: 3,
                coal: 3,
                ..ResourceInventory::EMPTY
            }
        );
    }
}
