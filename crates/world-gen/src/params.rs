//! The shape of the land, from `data/worldgen.json`. The file may hold more than this crate
//! reads (voxel-engine keeps its trees, seasons, weather and underworld in the same file):
//! unknown top-level keys are ignored, the sections read here must be complete.
//!
//! Taken from `voxel-worldgen::data`, without the voxel-specific parts.

use serde::Deserialize;

/// The shipped terrain parameters.
pub const DEFAULT_WORLDGEN_JSON: &str = include_str!("../../../data/worldgen.json");

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseLayer {
    pub scale_m: f64,
    pub octaves: usize,
    #[serde(default)]
    pub amplitude_m: f64,
    #[serde(default)]
    pub offset_m: f64,
}

fn on() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiverParams {
    /// Off: no noise rivers (a [`crate::region::Region`] traces real ones instead).
    #[serde(default = "on")]
    pub enabled: bool,
    pub scale_m: f64,
    pub octaves: usize,
    /// Half width of the river bed in noise units (rivers follow the noise's zero line).
    pub width: f64,
    /// Width of the banks sloping down to the bed, in noise units.
    pub bank: f64,
    /// Depth of the bed below sea level.
    pub depth_m: f64,
    /// Rivers fade out towards this height (no canyons through mountains).
    pub max_height_m: f64,
}

/// Climate (seasons and weather, which voxel-engine adds here, are not read).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ClimateParams {
    pub temperature_scale_m: f64,
    pub moisture_scale_m: f64,
    /// Mean temperature at sea level on a flat world.
    pub flat_temperature_c: f64,
    /// Noise variation of the temperature (both topologies).
    pub variation_c: f64,
    /// Climate swings over whole regions (makes the borders of climate zones wander).
    pub large_scale_m: f64,
    pub large_variation_c: f64,
    pub equator_temperature_c: f64,
    pub pole_temperature_c: f64,
    /// Temperature drop per kilometre of height.
    pub lapse_c_per_km: f64,
}

/// Mountain ranges: ridges of a noise inside wide belts.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountainParams {
    /// Size of the regions that hold mountain ranges.
    pub belt_scale_m: f64,
    /// Belt noise above this holds ranges.
    pub belt_threshold: f64,
    /// Size of the ranges themselves (they follow the zero lines of a noise).
    pub ridge_scale_m: f64,
    /// Ridge sharpness (0..1) above which the land rises.
    pub ridge_threshold: f64,
    pub amplitude_m: f64,
    /// Craggy detail on the slopes.
    pub detail_scale_m: f64,
    pub detail_amplitude_m: f64,
}

/// Volcanoes: cones with a crater and a lava lake, scattered on a coarse grid.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolcanoParams {
    pub spacing_m: f64,
    /// Share of grid cells that hold a volcano.
    pub chance: f64,
    pub radius_m: [f64; 2],
    pub height_m: [f64; 2],
    /// Crater radius as a share of the cone radius.
    pub crater_fraction: f64,
    pub crater_depth_m: f64,
    /// How high lava fills the crater (share of its depth).
    pub lava_fill: f64,
}

/// Brooks: narrow water channels near rivers, along the zero lines of a finer noise.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrookParams {
    #[serde(default = "on")]
    pub enabled: bool,
    pub scale_m: f64,
    pub octaves: usize,
    /// Half width in noise units.
    pub width: f64,
    /// How deep the channel is cut into the ground.
    pub depth_m: f64,
    /// Water stands this far below the banks.
    pub water_below_bank_m: f64,
    /// Brooks only run where the river noise is below this (near rivers, which they join).
    pub river_band: f64,
    pub max_height_m: f64,
}

/// Planet-wide continents and oceans, sampled on the unit sphere (spheres only).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanetParams {
    /// Feature size as a fraction of the radius.
    pub scale_fraction: f64,
    pub octaves: usize,
    /// Depth of the ocean basins.
    pub ocean_depth_m: f64,
    /// Land rises this share of the ocean depth per unit of noise.
    pub land_factor: f64,
    /// Added to the noise: more land than sea for positive values.
    pub land_bias: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct TerrainParams {
    pub sea_level_m: f64,
    pub continents: NoiseLayer,
    pub hills: NoiseLayer,
    pub detail: NoiseLayer,
    pub rivers: RiverParams,
    pub climate: ClimateParams,
    pub woods: NoiseLayer,
    pub planet: PlanetParams,
    pub brooks: BrookParams,
    pub mountains: MountainParams,
    pub volcanoes: VolcanoParams,
    /// Land up to this height above the water is beach.
    pub beach_height_m: f64,
}

impl TerrainParams {
    pub fn parse(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("worldgen.json: {e}"))
    }

    /// The shipped parameters.
    pub fn embedded() -> Self {
        Self::parse(DEFAULT_WORLDGEN_JSON).expect("shipped worldgen.json is valid")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_parameters_load() {
        let t = TerrainParams::embedded();
        assert!(t.continents.scale_m > 0.0 && t.volcanoes.chance > 0.0);
    }

    #[test]
    fn incomplete_sections_are_rejected() {
        let bad = DEFAULT_WORLDGEN_JSON.replace("\"belt_threshold\"", "\"belt_thresh\"");
        assert!(TerrainParams::parse(&bad).is_err());
    }
}
