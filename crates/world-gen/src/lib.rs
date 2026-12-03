//! Deterministic land for any game: heights, water, climate and biomes, on flat maps and on
//! planets, at every level of detail. The same seed gives the same land on every machine.
//! The real Earth comes from an atlas file (see [`atlas`]) refined with seeded detail.
//!
//! Moved here from voxel-engine's `voxel-worldgen` (terrain, atlas, earth), without voxels:
//! a game samples [`Terrain::column`] at points in metres and draws what it likes.
//!
//! ```
//! use world_gen::{Terrain, WorldgenData};
//! let terrain = Terrain::new(42, WorldgenData::embedded("earth").unwrap());
//! let c = terrain.column(glam::DVec3::new(1000.0, 2000.0, 0.0), None);
//! let biome = &terrain.data().biomes.biomes[c.biome];
//! assert!(!biome.id.is_empty());
//! ```

pub mod atlas;
pub mod biomes;
pub mod cache;
pub mod earth;
pub mod params;
pub mod region;
pub mod terrain;

pub use atlas::{Atlas, EARTH_RADIUS, LatLon};
pub use biomes::{Biome, BiomeSet};
pub use earth::Earth;
pub use params::TerrainParams;
pub use region::{Region, RegionParams, River, RiverPoint};
pub use terrain::{Column, Terrain};

/// Everything the terrain is made from: its shape and the biomes of one set.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldgenData {
    pub terrain: TerrainParams,
    pub biomes: BiomeSet,
}

impl WorldgenData {
    /// The shipped data with the biome set `set` (`temperate` or `earth`).
    pub fn embedded(set: &str) -> Result<Self, String> {
        Ok(Self {
            terrain: TerrainParams::parse(params::DEFAULT_WORLDGEN_JSON)?,
            biomes: BiomeSet::embedded(set)?,
        })
    }

    /// From JSON texts (a game's own `worldgen.json` and `biomes.json`).
    pub fn load(worldgen_json: &str, biomes_json: &str, set: &str) -> Result<Self, String> {
        Ok(Self {
            terrain: TerrainParams::parse(worldgen_json)?,
            biomes: BiomeSet::load(biomes_json, set)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    /// Heights voxel-engine's `voxel-worldgen` gave at these points (3.12.2026; 96 000 columns
    /// on flat maps and planets were compared bit for bit when the code moved here). Changing
    /// them changes every world of every game.
    #[test]
    fn heights_match_voxel_engine() {
        let t = Terrain::new(42, WorldgenData::embedded("earth").unwrap());
        for (x, y, bits) in [
            (0.0, 0.0, 13_836_183_955_189_006_336u64),
            (1234.5, -987.0, 4_629_949_491_581_814_727),
            (50000.0, 20000.0, 4_616_665_688_023_725_104),
            (-300000.0, 120000.0, 4_639_571_252_956_678_974),
        ] {
            let h = t.column(DVec3::new(x, y, 0.0), None).height;
            assert_eq!(h.to_bits(), bits, "at {x},{y}: {h}");
        }
    }
}
