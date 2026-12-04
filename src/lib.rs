//! Terrain storage and deterministic procedural generation for Baluarte 2D.
//!
//! The world is partitioned into fixed-size chunks. Chunks are allocated lazily,
//! stored by integer coordinates, and contain a contiguous row-major tile array.
//! Unallocated space still has stable procedural ground, without allocating memory.

use std::collections::HashMap;

/// Number of cells along one side of a chunk.
pub const CHUNK_SIZE: i32 = 32;
/// Total number of cells stored by one chunk.
pub const CHUNK_AREA: usize = (CHUNK_SIZE as usize) * (CHUNK_SIZE as usize);

/// A coordinate in world-cell space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCoord {
    pub x: i32,
    pub y: i32,
}

impl TileCoord {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A coordinate in chunk space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkCoord {
    pub x: i32,
    pub y: i32,
}

impl ChunkCoord {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Converts a world-cell coordinate into its chunk coordinate and local cell
/// coordinate. Euclidean division is important: it keeps local coordinates in
/// 0..CHUNK_SIZE even for negative world positions.
pub fn split_world_coord(world: TileCoord) -> (ChunkCoord, TileCoord) {
    let chunk_x = world.x.div_euclid(CHUNK_SIZE);
    let chunk_y = world.y.div_euclid(CHUNK_SIZE);
    let local_x = world.x.rem_euclid(CHUNK_SIZE);
    let local_y = world.y.rem_euclid(CHUNK_SIZE);

    (
        ChunkCoord::new(chunk_x, chunk_y),
        TileCoord::new(local_x, local_y),
    )
}

/// The terrain cell types needed by the initial storage layer.
/// Empty is the default and does not imply that procedural terrain exists.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Tile {
    #[default]
    Empty = 0,
    Grass = 1,
    Dirt = 2,
    Stone = 3,
    Water = 4,
    Coal = 5,
    Iron = 6,
}

/// One allocated chunk. Cells are contiguous and row-major:
/// index = local_x + local_y * CHUNK_SIZE.
#[derive(Debug)]
pub struct Chunk {
    coord: ChunkCoord,
    tiles: Box<[Tile; CHUNK_AREA]>,
    dirty: bool,
    revision: u64,
}

impl Chunk {
    fn new(coord: ChunkCoord, seed: u64) -> Self {
        let tiles = std::array::from_fn(|index| {
            let local_x = (index % CHUNK_SIZE as usize) as i32;
            let local_y = (index / CHUNK_SIZE as usize) as i32;
            procedural_tile(
                TileCoord::new(
                    coord.x * CHUNK_SIZE + local_x,
                    coord.y * CHUNK_SIZE + local_y,
                ),
                seed,
            )
        });
        Self {
            coord,
            tiles: Box::new(tiles),
            dirty: true,
            revision: 0,
        }
    }

    pub const fn coord(&self) -> ChunkCoord {
        self.coord
    }

    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    pub fn get_local(&self, local: TileCoord) -> Option<Tile> {
        let index = local_index(local)?;
        Some(self.tiles[index])
    }

    fn set_local(&mut self, local: TileCoord, tile: Tile) -> bool {
        let Some(index) = local_index(local) else {
            return false;
        };

        if self.tiles[index] == tile {
            return false;
        }

        self.tiles[index] = tile;
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Exposes a read-only view for future mesh generation and serialization.
    pub fn tiles(&self) -> &[Tile; CHUNK_AREA] {
        &self.tiles
    }
}

/// Stable coordinate hash used to generate each terrain tile independently.
fn terrain_hash(x: i32, y: i32, seed: u64) -> u64 {
    let mut value = seed
        ^ (x as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u32 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Procedural ground distribution, evaluated independently for every 1x1 tile:
/// 1% coal, 1% iron, 3% exposed stone, 5% dirt and 90% grass.
pub fn procedural_tile(world: TileCoord, seed: u64) -> Tile {
    match terrain_hash(world.x, world.y, seed) % 100 {
        0 => Tile::Coal,
        1 => Tile::Iron,
        2..=4 => Tile::Stone,
        5..=9 => Tile::Dirt,
        _ => Tile::Grass,
    }
}

fn local_index(local: TileCoord) -> Option<usize> {
    if !(0..CHUNK_SIZE).contains(&local.x) || !(0..CHUNK_SIZE).contains(&local.y) {
        return None;
    }

    Some((local.x + local.y * CHUNK_SIZE) as usize)
}

const DEFAULT_TERRAIN_SEED: u64 = 0xB4A1_7E2D_91C3_5F07;

/// Sparse world storage. Only modified or explicitly loaded chunks occupy memory.
#[derive(Debug)]
pub struct Terrain {
    chunks: HashMap<ChunkCoord, Chunk>,
    seed: u64,
}

impl Default for Terrain {
    fn default() -> Self {
        Self {
            chunks: HashMap::new(),
            seed: DEFAULT_TERRAIN_SEED,
        }
    }
}

impl Terrain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_seed(seed: u64) -> Self {
        Self {
            chunks: HashMap::new(),
            seed,
        }
    }

    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Returns a tile without allocating a missing chunk. Missing space is
    /// generated deterministically from its world coordinate and the world seed.
    pub fn get_tile(&self, world: TileCoord) -> Tile {
        let (chunk_coord, local) = split_world_coord(world);
        self.chunks
            .get(&chunk_coord)
            .and_then(|chunk| chunk.get_local(local))
            .unwrap_or_else(|| procedural_tile(world, self.seed))
    }

    /// Sets one tile, allocating its chunk on demand. Returns true only when
    /// the stored value actually changes.
    pub fn set_tile(&mut self, world: TileCoord, tile: Tile) -> bool {
        let (chunk_coord, local) = split_world_coord(world);
        let changed = self
            .chunks
            .entry(chunk_coord)
            .or_insert_with(|| Chunk::new(chunk_coord, self.seed))
            .set_local(local, tile);

        if changed {
            self.mark_border_neighbors_dirty(chunk_coord, local);
        }

        changed
    }

    /// Allocates an empty chunk if it does not already exist.
    pub fn ensure_chunk(&mut self, coord: ChunkCoord) -> &mut Chunk {
        self.chunks
            .entry(coord)
            .or_insert_with(|| Chunk::new(coord, self.seed))
    }

    pub fn get_chunk(&self, coord: ChunkCoord) -> Option<&Chunk> {
        self.chunks.get(&coord)
    }

    pub fn get_chunk_mut(&mut self, coord: ChunkCoord) -> Option<&mut Chunk> {
        self.chunks.get_mut(&coord)
    }

    /// Removes a chunk from memory. Persistence/serialization is intentionally
    /// outside this first terrain-storage milestone.
    pub fn unload_chunk(&mut self, coord: ChunkCoord) -> Option<Chunk> {
        self.chunks.remove(&coord)
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn chunks(&self) -> impl Iterator<Item = (&ChunkCoord, &Chunk)> {
        self.chunks.iter()
    }

    fn mark_border_neighbors_dirty(&mut self, coord: ChunkCoord, local: TileCoord) {
        // A future chunk mesh may inspect neighboring cells at chunk borders.
        // Mark the corresponding loaded neighbor dirty when such a border cell
        // changes, so its mesh can be rebuilt without scanning the whole world.
        let mut neighbors = [None; 2];
        let mut count = 0;

        if local.x == 0 {
            neighbors[count] = Some(ChunkCoord::new(coord.x - 1, coord.y));
            count += 1;
        } else if local.x == CHUNK_SIZE - 1 {
            neighbors[count] = Some(ChunkCoord::new(coord.x + 1, coord.y));
            count += 1;
        }

        if local.y == 0 {
            neighbors[count] = Some(ChunkCoord::new(coord.x, coord.y - 1));
            count += 1;
        } else if local.y == CHUNK_SIZE - 1 {
            neighbors[count] = Some(ChunkCoord::new(coord.x, coord.y + 1));
            count += 1;
        }

        for neighbor_coord in neighbors.into_iter().take(count).flatten() {
            if let Some(chunk) = self.chunks.get_mut(&neighbor_coord) {
                chunk.dirty = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_coordinates_map_to_expected_chunks() {
        assert_eq!(
            split_world_coord(TileCoord::new(0, 0)),
            (ChunkCoord::new(0, 0), TileCoord::new(0, 0))
        );
        assert_eq!(
            split_world_coord(TileCoord::new(31, 31)),
            (ChunkCoord::new(0, 0), TileCoord::new(31, 31))
        );
        assert_eq!(
            split_world_coord(TileCoord::new(32, 32)),
            (ChunkCoord::new(1, 1), TileCoord::new(0, 0))
        );
    }

    #[test]
    fn negative_coordinates_use_euclidean_division() {
        assert_eq!(
            split_world_coord(TileCoord::new(-1, -1)),
            (ChunkCoord::new(-1, -1), TileCoord::new(31, 31))
        );
        assert_eq!(
            split_world_coord(TileCoord::new(-32, -32)),
            (ChunkCoord::new(-1, -1), TileCoord::new(0, 0))
        );
        assert_eq!(
            split_world_coord(TileCoord::new(-33, 5)),
            (ChunkCoord::new(-2, 0), TileCoord::new(31, 5))
        );
    }

    #[test]
    fn reading_missing_space_generates_tiles_without_allocating_chunks() {
        let terrain = Terrain::new();
        let coord = TileCoord::new(100, 100);
        assert_eq!(
            terrain.get_tile(coord),
            procedural_tile(coord, terrain.seed())
        );
        assert_eq!(terrain.chunk_count(), 0);
    }

    #[test]
    fn setting_and_reading_tiles_allocates_only_required_chunk() {
        let mut terrain = Terrain::new();
        assert!(terrain.set_tile(TileCoord::new(33, 2), Tile::Stone));
        assert_eq!(terrain.get_tile(TileCoord::new(33, 2)), Tile::Stone);
        assert_eq!(terrain.chunk_count(), 1);
        let untouched = TileCoord::new(1, 2);
        assert_eq!(
            terrain.get_tile(untouched),
            procedural_tile(untouched, terrain.seed())
        );
    }

    #[test]
    fn writing_the_same_value_does_not_increase_revision() {
        let mut terrain = Terrain::new();
        let coord = TileCoord::new(4, 4);
        let initial = terrain.get_tile(coord);
        let replacement = if initial == Tile::Grass {
            Tile::Stone
        } else {
            Tile::Grass
        };
        assert!(terrain.set_tile(coord, replacement));
        let revision = terrain.get_chunk(ChunkCoord::new(0, 0)).unwrap().revision();
        assert!(!terrain.set_tile(coord, replacement));
        assert_eq!(
            terrain.get_chunk(ChunkCoord::new(0, 0)).unwrap().revision(),
            revision
        );
    }

    #[test]
    fn changing_border_cell_marks_loaded_neighbor_dirty() {
        let mut terrain = Terrain::new();
        terrain.ensure_chunk(ChunkCoord::new(0, 0)).mark_clean();
        terrain.ensure_chunk(ChunkCoord::new(1, 0)).mark_clean();

        terrain.set_tile(TileCoord::new(31, 10), Tile::Dirt);

        assert!(terrain.get_chunk(ChunkCoord::new(0, 0)).unwrap().is_dirty());
        assert!(terrain.get_chunk(ChunkCoord::new(1, 0)).unwrap().is_dirty());
    }

    #[test]
    fn changing_corner_cell_marks_both_loaded_neighbors_dirty() {
        let mut terrain = Terrain::new();
        terrain.ensure_chunk(ChunkCoord::new(0, 0)).mark_clean();
        terrain.ensure_chunk(ChunkCoord::new(1, 0)).mark_clean();
        terrain.ensure_chunk(ChunkCoord::new(0, 1)).mark_clean();

        terrain.set_tile(TileCoord::new(31, 31), Tile::Stone);

        assert!(terrain.get_chunk(ChunkCoord::new(0, 0)).unwrap().is_dirty());
        assert!(terrain.get_chunk(ChunkCoord::new(1, 0)).unwrap().is_dirty());
        assert!(terrain.get_chunk(ChunkCoord::new(0, 1)).unwrap().is_dirty());
    }

    #[test]
    fn chunks_can_be_unloaded() {
        let mut terrain = Terrain::new();
        terrain.ensure_chunk(ChunkCoord::new(-2, 3));
        assert_eq!(terrain.chunk_count(), 1);
        assert!(terrain.unload_chunk(ChunkCoord::new(-2, 3)).is_some());
        assert_eq!(terrain.chunk_count(), 0);
    }

    #[test]
    fn procedural_terrain_is_deterministic_with_stone_and_dirt_tiles() {
        let first = Terrain::with_seed(12345);
        let second = Terrain::with_seed(12345);
        let mut coal = 0usize;
        let mut iron = 0usize;
        let mut stone = 0usize;
        let mut dirt = 0usize;
        let mut grass = 0usize;
        const SAMPLE_SIDE: usize = 1_000;
        let total = SAMPLE_SIDE * SAMPLE_SIDE;

        for y in -500..500 {
            for x in -500..500 {
                let coord = TileCoord::new(x, y);
                let tile = first.get_tile(coord);
                assert_eq!(tile, second.get_tile(coord));
                match tile {
                    Tile::Coal => coal += 1,
                    Tile::Iron => iron += 1,
                    Tile::Stone => stone += 1,
                    Tile::Dirt => dirt += 1,
                    Tile::Grass => grass += 1,
                    _ => panic!("unexpected procedural tile"),
                }
            }
        }

        let ratio = |count: usize| count as f64 / total as f64;
        assert!(
            (0.009..0.011).contains(&ratio(coal)),
            "coal: {:.4}",
            ratio(coal)
        );
        assert!(
            (0.009..0.011).contains(&ratio(iron)),
            "iron: {:.4}",
            ratio(iron)
        );
        assert!(
            (0.029..0.031).contains(&ratio(stone)),
            "stone: {:.4}",
            ratio(stone)
        );
        assert!(
            (0.049..0.051).contains(&ratio(dirt)),
            "dirt: {:.4}",
            ratio(dirt)
        );
        assert_eq!(coal + iron + stone + dirt + grass, total);
        assert_eq!(
            first.chunk_count(),
            0,
            "read-only queries must not allocate"
        );
    }

    #[test]
    fn terrain_chunk_allocations_start_with_the_same_procedural_contents() {
        let mut terrain = Terrain::with_seed(777);
        let neighbor = TileCoord::new(10, -12);
        let expected = terrain.get_tile(neighbor);
        terrain.set_tile(TileCoord::new(9, -12), Tile::Stone);
        assert_eq!(terrain.get_tile(neighbor), expected);
    }

    #[test]
    fn local_access_rejects_out_of_bounds_coordinates() {
        let chunk = Chunk::new(ChunkCoord::new(0, 0), DEFAULT_TERRAIN_SEED);
        assert_eq!(chunk.get_local(TileCoord::new(32, 0)), None);
        assert_eq!(chunk.get_local(TileCoord::new(0, -1)), None);
    }
}
