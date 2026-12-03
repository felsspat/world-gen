//! Biomes from `data/biomes.json`: which climate (temperature, moisture, height) each one
//! covers, and what it is made of and grows, by name. Games map the names to what they draw
//! (voxel-engine to blocks, a smooth terrain to textures and tree models).
//!
//! The climate part of `voxel-worldgen::data::Biome`; the block resolution stays there.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The shipped biomes.
pub const DEFAULT_BIOMES_JSON: &str = include_str!("../../../data/biomes.json");

fn no_limit() -> f64 {
    f64::INFINITY
}

#[derive(Debug, Deserialize)]
struct BiomesFile {
    sets: BTreeMap<String, Vec<String>>,
    biomes: Vec<Biome>,
}

/// A tree or plant species and how often it grows, by name.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Weighted {
    pub species: String,
    pub weight: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Biome {
    pub id: String,
    /// Text key of its name (`biome.temperate`).
    pub name_key: String,
    pub temperature_c: [f64; 2],
    pub moisture: [f64; 2],
    /// Only up to this height (swamps lie low).
    #[serde(default = "no_limit")]
    pub max_height_m: f64,
    /// Share of the ground covered by shallow pools.
    #[serde(default)]
    pub pools: f64,
    /// Materials by name: the ground, below it, beaches, lake and sea beds, snow, rock.
    pub surface: String,
    pub subsurface: String,
    pub beach: String,
    pub underwater: String,
    pub snow: String,
    pub rock: String,
    pub snowline_m: f64,
    /// Land colder than this is covered in snow.
    pub snow_below_c: f64,
    pub treeline_m: f64,
    /// How readily its land burns, 0 not at all … 1 like dry grass.
    #[serde(default)]
    pub fire_fuel: f64,
    /// Above this only conifers grow.
    #[serde(default = "no_limit")]
    pub conifers_only_above_m: f64,
    pub woods_threshold: f64,
    pub woods_ramp: f64,
    pub forest_tree_chance: f64,
    pub meadow_tree_chance: f64,
    pub trees: Vec<Weighted>,
}

impl Biome {
    /// How far a climate lies outside this biome's ranges (0 inside).
    pub fn climate_distance(&self, temperature_c: f64, moisture: f64, height: f64) -> f64 {
        if height > self.max_height_m {
            return f64::INFINITY;
        }
        let outside = |v: f64, [lo, hi]: [f64; 2]| (lo - v).max(v - hi).max(0.0);
        // A tenth of the moisture range weighs like one degree.
        outside(temperature_c, self.temperature_c) + outside(moisture, self.moisture) * 10.0
    }

    /// Woodland density 0..1 from the raw woods noise ([`crate::Column::woods`]).
    pub fn woods_density(&self, woods_noise: f64) -> f64 {
        ((woods_noise - self.woods_threshold) / self.woods_ramp).clamp(0.0, 1.0)
    }
}

/// The biomes of one set (`temperate`: one biome, `earth`: all eight).
#[derive(Clone, Debug, PartialEq)]
pub struct BiomeSet {
    pub biomes: Vec<Biome>,
}

impl BiomeSet {
    pub fn load(biomes_json: &str, set: &str) -> Result<Self, String> {
        let file: BiomesFile =
            serde_json::from_str(biomes_json).map_err(|e| format!("biomes.json: {e}"))?;
        let names = file
            .sets
            .get(set)
            .ok_or_else(|| format!("biomes.json: no biome set \"{set}\""))?;
        let mut biomes = Vec::new();
        for name in names {
            let b = file.biomes.iter().find(|b| &b.id == name).ok_or_else(|| {
                format!("biomes.json: set \"{set}\" names unknown biome \"{name}\"")
            })?;
            if b.woods_ramp <= 0.0 {
                return Err(format!(
                    "biomes.json: biome \"{}\" needs a positive woods_ramp",
                    b.id
                ));
            }
            biomes.push(b.clone());
        }
        if biomes.is_empty() {
            return Err(format!("biomes.json: biome set \"{set}\" is empty"));
        }
        Ok(Self { biomes })
    }

    /// The shipped biomes of `set`.
    pub fn embedded(set: &str) -> Result<Self, String> {
        Self::load(DEFAULT_BIOMES_JSON, set)
    }

    /// Index of the biome for a climate: the first whose ranges contain it, else the closest.
    pub fn select(&self, temperature_c: f64, moisture: f64, height: f64) -> usize {
        let mut best = (f64::INFINITY, 0);
        for (i, b) in self.biomes.iter().enumerate() {
            let d = b.climate_distance(temperature_c, moisture, height);
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.biomes.iter().position(|b| b.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_sets_load() {
        assert_eq!(BiomeSet::embedded("temperate").unwrap().biomes.len(), 1);
        let earth = BiomeSet::embedded("earth").unwrap();
        assert_eq!(earth.biomes.len(), 8);
        assert_eq!(earth.biomes[0].surface, "grass");
        assert!(BiomeSet::embedded("atlantis").is_err());
    }

    #[test]
    fn closest_biome_is_chosen() {
        let earth = BiomeSet::embedded("earth").unwrap();
        let desert = earth.index_of("desert").unwrap();
        let tundra = earth.index_of("tundra").unwrap();
        assert_eq!(earth.select(35.0, 0.02, 100.0), desert);
        assert_eq!(earth.select(-20.0, 0.4, 100.0), tundra);
        let t = BiomeSet::embedded("temperate").unwrap();
        assert_eq!(t.select(-40.0, 0.2, 20.0), 0);
    }
}
