//! Noise fields that describe the land: height, water level, climate and woodland. Sampled
//! at points in world metres on the reference surface, so the same functions serve flat
//! worlds and planets and every level of detail.

use std::f64::consts::FRAC_PI_2;

use basics_rng::Rng;
use basics_rng::hash_ints as hash_parts;
use glam::DVec3;
use noise::{Fbm, MultiFractal, NoiseFn, Perlin};

const VOLCANO_SALT: u64 = 0x701C_A40E_0000_0004;
/// Typical size of swamp pools.
const POOL_SCALE_M: f64 = 18.0;

use std::sync::Arc;

use crate::WorldgenData;
use crate::earth::{Earth, EarthNoise};
use crate::params::NoiseLayer;

/// The Earth's seeded detail (scale in metres, octaves): hills a kilometre across, rolling
/// land, roughened coasts.
const EARTH_HILLS: (f64, usize) = (900.0, 5);
const EARTH_ROLLING: (f64, usize) = (4000.0, 3);
const EARTH_COAST: (f64, usize) = (2500.0, 5);

/// Everything known about one column of the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    /// Ground height in metres (under water: the bed).
    pub height: f64,
    /// Height of the water surface; water fills the column between `height` and this.
    pub water_level: f64,
    pub temperature_c: f64,
    /// 0 (dry) to 1 (wet).
    pub moisture: f64,
    /// Raw woods noise; the biome turns it into a density.
    pub woods: f64,
    /// Index into [`crate::BiomeSet::biomes`].
    pub biome: usize,
    /// Surface of a lava lake (in a volcano's crater) above the ground, if any.
    pub lava_level: Option<f64>,
}

impl Column {
    pub fn is_underwater(&self) -> bool {
        self.height < self.water_level
    }
}

fn fbm(seed: u64, salt: i64, layer: &NoiseLayer) -> Fbm<Perlin> {
    Fbm::<Perlin>::new(hash_parts(seed, &[salt]) as u32)
        .set_octaves(layer.octaves.max(1))
        .set_frequency(1.0 / layer.scale_m)
}

/// The sources of [`fbm`] with the same seeds, one per octave, as `Fbm` seeds them.
fn octaves(seed: u64, salt: i64, layer: &NoiseLayer) -> Vec<Perlin> {
    let base = hash_parts(seed, &[salt]) as u32;
    (0..layer.octaves.max(1))
        .map(|x| Perlin::new(base.wrapping_add(x as u32)))
        .collect()
}

/// `f` at `a` without the octaves smaller than about four times `feature` (faded out
/// smoothly), and the share of its amplitude that is kept. Equals `f.get(a)` for
/// `feature` 0. `sources` are the octaves of `f` (see [`octaves`]).
fn low_pass(f: &Fbm<Perlin>, sources: &[Perlin], a: [f64; 3], feature: f64) -> (f64, f64) {
    let mut point = a.map(|v| v * f.frequency);
    let (mut attenuation, mut result, mut kept, mut total) = (f.persistence, 0.0, 0.0, 0.0);
    let mut scale_m = 1.0 / f.frequency;
    for source in sources.iter().take(f.octaves) {
        let w = if feature <= 0.0 {
            1.0
        } else {
            smoothstep(2.0 * feature, 4.0 * feature, scale_m)
        };
        if w > 0.0 {
            result += source.get(point) * attenuation * w;
        }
        kept += attenuation * w;
        total += attenuation;
        attenuation *= f.persistence;
        point = point.map(|v| v * f.lacunarity);
        scale_m /= f.lacunarity;
    }
    (result / total, kept / total)
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub struct Terrain {
    data: WorldgenData,
    continents: Fbm<Perlin>,
    hills: Fbm<Perlin>,
    detail: Fbm<Perlin>,
    rivers: Fbm<Perlin>,
    temperature: Fbm<Perlin>,
    moisture: Fbm<Perlin>,
    /// The octaves of `moisture` one by one, for coarse views that leave out the small ones.
    moisture_octaves: Vec<Perlin>,
    woods: Fbm<Perlin>,
    planet: Fbm<Perlin>,
    belts: Fbm<Perlin>,
    ridges: Fbm<Perlin>,
    crags: Fbm<Perlin>,
    brooks: Fbm<Perlin>,
    climate_large: Fbm<Perlin>,
    pools: Fbm<Perlin>,
    /// The octaves of the layers that shape the ground and the climate, one by one, so
    /// coarse views leave out the octaves smaller than their cells (see [`low_pass`]):
    /// continents, hills, detail, belts, ridges, crags, temperature, large climate, and the
    /// Earth's hills, rolling land and coasts.
    layer_octaves: [Vec<Perlin>; 11],
    /// The real Earth, which replaces the made-up continents, mountains, volcanoes and
    /// rivers on a planet.
    earth: Option<Arc<Earth>>,
    earth_hills: Fbm<Perlin>,
    earth_rolling: Fbm<Perlin>,
    earth_coast: Fbm<Perlin>,
    seed: u64,
    /// Tells this terrain apart in the per-thread cache of [`Terrain::volcano_near`].
    id: u64,
}

/// The volcanoes (unscaled centre, radius, height) of the cells around one cell, in the
/// order [`Terrain::volcano_near`] tries them.
type VolcanoCandidates = Vec<(DVec3, f64, f64)>;

/// A cell [`Terrain::volcano_near`] looked around: (terrain id, cell, layered).
type VolcanoCellKey = (u64, [i64; 3], bool);

/// The last cell looked around and its volcanoes.
type LastVolcanoCell = Option<(VolcanoCellKey, std::rc::Rc<VolcanoCandidates>)>;

thread_local! {
    /// The last cell [`Terrain::volcano_near`] looked around, by (terrain id, cell, layered):
    /// neighbouring columns ask for the same cell again and again.
    static VOLCANO_CELL: std::cell::RefCell<LastVolcanoCell> =
        const { std::cell::RefCell::new(None) };
}

static NEXT_TERRAIN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Terrain {
    pub fn new(seed: u64, data: WorldgenData) -> Self {
        let t = &data.terrain;
        let climate = |scale_m| NoiseLayer {
            scale_m,
            octaves: 3,
            amplitude_m: 0.0,
            offset_m: 0.0,
        };
        let layer = |scale_m, octaves| NoiseLayer {
            scale_m,
            octaves,
            amplitude_m: 0.0,
            offset_m: 0.0,
        };
        let river_layer = NoiseLayer {
            scale_m: t.rivers.scale_m,
            octaves: t.rivers.octaves,
            amplitude_m: 0.0,
            offset_m: 0.0,
        };
        Self {
            continents: fbm(seed, 1, &t.continents),
            hills: fbm(seed, 2, &t.hills),
            detail: fbm(seed, 3, &t.detail),
            rivers: fbm(seed, 4, &river_layer),
            temperature: fbm(seed, 5, &climate(t.climate.temperature_scale_m)),
            moisture: fbm(seed, 6, &climate(t.climate.moisture_scale_m)),
            moisture_octaves: octaves(seed, 6, &climate(t.climate.moisture_scale_m)),
            woods: fbm(seed, 7, &t.woods),
            planet: fbm(
                seed,
                8,
                &NoiseLayer {
                    scale_m: t.planet.scale_fraction,
                    octaves: t.planet.octaves,
                    amplitude_m: 0.0,
                    offset_m: 0.0,
                },
            ),
            belts: fbm(seed, 9, &layer(t.mountains.belt_scale_m, 3)),
            ridges: fbm(seed, 10, &layer(t.mountains.ridge_scale_m, 4)),
            crags: fbm(seed, 11, &layer(t.mountains.detail_scale_m, 4)),
            brooks: fbm(seed, 12, &layer(t.brooks.scale_m, t.brooks.octaves)),
            climate_large: fbm(seed, 13, &layer(t.climate.large_scale_m, 3)),
            pools: fbm(seed, 14, &layer(POOL_SCALE_M, 3)),
            layer_octaves: [
                octaves(seed, 1, &t.continents),
                octaves(seed, 2, &t.hills),
                octaves(seed, 3, &t.detail),
                octaves(seed, 9, &layer(t.mountains.belt_scale_m, 3)),
                octaves(seed, 10, &layer(t.mountains.ridge_scale_m, 4)),
                octaves(seed, 11, &layer(t.mountains.detail_scale_m, 4)),
                octaves(seed, 5, &climate(t.climate.temperature_scale_m)),
                octaves(seed, 13, &layer(t.climate.large_scale_m, 3)),
                octaves(seed, 20, &layer(EARTH_HILLS.0, EARTH_HILLS.1)),
                octaves(seed, 21, &layer(EARTH_ROLLING.0, EARTH_ROLLING.1)),
                octaves(seed, 22, &layer(EARTH_COAST.0, EARTH_COAST.1)),
            ],
            earth: None,
            earth_hills: fbm(seed, 20, &layer(EARTH_HILLS.0, EARTH_HILLS.1)),
            earth_rolling: fbm(seed, 21, &layer(EARTH_ROLLING.0, EARTH_ROLLING.1)),
            earth_coast: fbm(seed, 22, &layer(EARTH_COAST.0, EARTH_COAST.1)),
            seed,
            id: NEXT_TERRAIN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            data,
        }
    }

    /// This terrain on the real Earth: the atlas gives the land on a planet instead of the
    /// made-up continents, mountains, volcanoes and rivers (flat worlds stay made up).
    pub fn with_earth(mut self, earth: Arc<Earth>) -> Self {
        self.earth = Some(earth);
        self
    }

    /// The real Earth this terrain shows, if any.
    pub fn earth(&self) -> Option<&Arc<Earth>> {
        self.earth.as_ref()
    }

    pub fn data(&self) -> &WorldgenData {
        &self.data
    }

    /// The ground of the real Earth at `p` (direction `dir`): (height, lava, water).
    fn earth_shape(
        &self,
        earth: &Earth,
        p: DVec3,
        dir: DVec3,
        feature: f64,
    ) -> (f64, Option<f64>, Option<f64>) {
        let a = [p.x, p.y, p.z];
        let noise = EarthNoise {
            hills: self.layer(&self.earth_hills, 8, a, feature),
            rolling: self.layer(&self.earth_rolling, 9, a, feature),
            coast: self.layer(&self.earth_coast, 10, a, feature),
        };
        let g = earth.ground(p, dir, feature, noise);
        let t = &self.data.terrain;
        // The finest roughness of the made-up land, a metre or so, on dry land only.
        let detail = self.layer(&self.detail, 2, a, feature) * t.detail.amplitude_m;
        let dry = g.water.is_none_or(|w| g.height > w + 1.0) && g.height > t.sea_level_m + 1.0;
        let height = if dry { g.height + detail } else { g.height };
        (height, None, g.water)
    }

    /// Ground height without water bodies, at a point in world metres. `up` is the unit
    /// direction from the planet's centre, `None` on a flat world.
    /// [`Self::height`] without features smaller than `feature` metres.
    pub fn height_detail(&self, p: DVec3, up: Option<DVec3>, feature: f64) -> f64 {
        self.shape(p, up, feature).0
    }

    /// The raw noises whose zero lines are the rivers and the brooks at `p`.
    pub fn channel_noise(&self, p: DVec3) -> (f64, f64) {
        let a = [p.x, p.y, p.z];
        (self.rivers.get(a), self.brooks.get(a))
    }

    pub fn height(&self, p: DVec3, up: Option<DVec3>) -> f64 {
        self.shape(p, up, 0.0).0
    }

    /// Ground height and, inside a volcano's crater, the height of its lava lake.
    /// `feature` is the smallest feature size worth drawing (0 for full detail): noise
    /// layers finer than that fade out, so coarse views show no speckle.
    fn shape(&self, p: DVec3, up: Option<DVec3>, feature: f64) -> (f64, Option<f64>, Option<f64>) {
        if let (Some(earth), Some(dir)) = (&self.earth, up) {
            return self.earth_shape(earth, p, dir, feature);
        }
        let keep = |scale_m: f64| {
            if feature <= 0.0 {
                1.0
            } else {
                smoothstep(2.0 * feature, 4.0 * feature, scale_m)
            }
        };
        let t = &self.data.terrain;
        let a = [p.x, p.y, p.z];
        let c = self.layer(&self.continents, 0, a, feature);
        let mut base = t.continents.offset_m + c * t.continents.amplitude_m;
        if let Some(dir) = up {
            // Continents and oceans the size of the planet: deep basins, gentle land.
            let pl = &t.planet;
            let g = self.planet.get([dir.x, dir.y, dir.z]) + pl.land_bias;
            base += if g < 0.0 {
                g * pl.ocean_depth_m
            } else {
                g * pl.ocean_depth_m * pl.land_factor
            };
        }
        // Lowlands stay gentle, inland areas get hillier.
        let hilliness = (c + 0.7).clamp(0.2, 1.7);
        let mut h = base
            + self.layer(&self.hills, 1, a, feature) * t.hills.amplitude_m * hilliness
            + self.layer(&self.detail, 2, a, feature) * t.detail.amplitude_m;
        // Ranges rise from the land only, not from the sea floor.
        h += self.mountains(a, feature) * smoothstep(-20.0, 80.0, h);
        // Rivers follow the zero line of their noise and are cut down below sea level, so
        // the sea fills them. They fade out in high terrain.
        let r = &t.rivers;
        let bed = t.sea_level_m - r.depth_m;
        // Rivers are a few dozen metres wide: gone in coarse views.
        if r.enabled && h > bed && keep(r.width * r.scale_m * 20.0) > 0.0 {
            let across = self.rivers.get(a).abs();
            let in_river = 1.0 - smoothstep(r.width, r.width + r.bank, across);
            let fade = 1.0 - smoothstep(r.max_height_m * 0.6, r.max_height_m, h);
            h += (bed - h) * in_river * fade;
        }
        // Brooks: narrow channels near the rivers, which they run into; water stands in
        // them a little below their banks. The channel is cut through all land down to the
        // shore, so a brook crosses the beach into its river instead of ending at a dam;
        // where the banks are lower than the brook's water, the sea level fills it.
        let b = &t.brooks;
        let mut water = None;
        if b.enabled
            && h > t.sea_level_m
            && h < b.max_height_m
            && keep(b.width * b.scale_m * 40.0) > 0.0
        {
            let near_river =
                1.0 - smoothstep(b.river_band * 0.7, b.river_band, self.rivers.get(a).abs());
            if near_river > 0.0 {
                let across = self.brooks.get(a).abs();
                let cut = (1.0 - smoothstep(b.width * 0.5, b.width, across)) * near_river;
                if cut > 0.01 {
                    let bank = h;
                    h -= b.depth_m * cut;
                    if cut > 0.5 {
                        water = Some(bank - b.water_below_bank_m);
                    }
                }
            }
        }
        let (cone, lava) = self.volcano(p, up);
        (h + cone, lava.map(|l| h + l), water.filter(|_| cone == 0.0))
    }

    /// Height added by mountain ranges: sharp ridges along the zero lines of a noise, only
    /// inside wide belts, with craggy detail on their flanks.
    fn mountains(&self, a: [f64; 3], feature: f64) -> f64 {
        let m = &self.data.terrain.mountains;
        let belt = smoothstep(
            m.belt_threshold,
            m.belt_threshold + 0.15,
            self.layer_shape(&self.belts, 3, a, feature).0,
        );
        if belt <= 0.0 {
            return 0.0;
        }
        let ridge = 1.0 - self.layer_shape(&self.ridges, 4, a, feature).0.abs();
        let rise = smoothstep(m.ridge_threshold, 1.0, ridge).powf(1.4) * belt;
        let (crags, kept) = self.layer_shape(&self.crags, 5, a, feature);
        rise * (m.amplitude_m + (1.0 - crags.abs()) * m.detail_amplitude_m * kept)
    }

    /// Layer `f` (octaves `layer_octaves[i]`) at `a` without the octaves smaller than the
    /// cells of a view of `feature` metres; it fades out as a whole once its largest
    /// octave is too small. Exactly `f.get(a)` at full detail.
    fn layer(&self, f: &Fbm<Perlin>, i: usize, a: [f64; 3], feature: f64) -> f64 {
        if feature <= 0.0 {
            return f.get(a);
        }
        low_pass(f, &self.layer_octaves[i], a, feature).0
    }

    /// Like [`Self::layer`], but scaled back to the layer's full range, for noises whose
    /// shape matters more than their size (ridges along zero lines, belts above a
    /// threshold); with the share of the layer kept. Once only the largest octave is left,
    /// that octave alone.
    fn layer_shape(&self, f: &Fbm<Perlin>, i: usize, a: [f64; 3], feature: f64) -> (f64, f64) {
        if feature <= 0.0 {
            return (f.get(a), 1.0);
        }
        let (v, kept) = low_pass(f, &self.layer_octaves[i], a, feature);
        if kept > 1e-9 {
            (v / kept, kept)
        } else {
            let first = self.layer_octaves[i][0].get(a.map(|x| x * f.frequency));
            (first, 0.0)
        }
    }

    /// The volcano whose cone covers `p`, if any: centre, radius and height. Volcanoes sit on
    /// a coarse grid of cells in space; on a planet their centres are moved onto the sphere.
    pub fn volcano_near(&self, p: DVec3, up: Option<DVec3>) -> Option<(DVec3, f64, f64)> {
        if self.earth.is_some() && up.is_some() {
            return None;
        }
        let v = &self.data.terrain.volcanoes;
        let cell = (p / v.spacing_m).floor();
        let key = (
            self.id,
            [cell.x as i64, cell.y as i64, cell.z as i64],
            up.is_some(),
        );
        let candidates = VOLCANO_CELL.with(|last| {
            let mut last = last.borrow_mut();
            if let Some((k, c)) = last.as_ref()
                && *k == key
            {
                return c.clone();
            }
            let c = std::rc::Rc::new(self.volcanoes_around(cell, up.is_some()));
            *last = Some((key, c.clone()));
            c
        });
        for &(raw, radius, height) in candidates.iter() {
            let mut center = raw;
            match up {
                Some(_) => center = center.normalize_or(DVec3::Z) * p.length(),
                None => center.z = 0.0,
            }
            if center.distance(p) < radius {
                return Some((center, radius, height));
            }
        }
        None
    }

    /// Every volcano whose centre lies within `range` of `p`: centre (on the surface), radius
    /// and height.
    pub fn volcanoes_within(
        &self,
        p: DVec3,
        up: Option<DVec3>,
        range: f64,
    ) -> Vec<(DVec3, f64, f64)> {
        if self.earth.is_some() && up.is_some() {
            return Vec::new();
        }
        let v = &self.data.terrain.volcanoes;
        let cell = (p / v.spacing_m).floor();
        let k = (range / v.spacing_m).ceil() as i64 + 1;
        let layers = if up.is_some() { -k..=k } else { 0..=0 };
        let mut out = Vec::new();
        for dz in layers {
            for dy in -k..=k {
                for dx in -k..=k {
                    let c = cell + DVec3::new(dx as f64, dy as f64, dz as f64);
                    let mut rng = Rng::new(hash_parts(
                        self.seed ^ VOLCANO_SALT,
                        &[c.x as i64, c.y as i64, c.z as i64],
                    ));
                    if !rng.chance(v.chance) {
                        continue;
                    }
                    let jitter = DVec3::new(
                        rng.range(0.2, 0.8),
                        rng.range(0.2, 0.8),
                        rng.range(0.2, 0.8),
                    );
                    let mut center = (c + jitter) * v.spacing_m;
                    let radius = rng.range(v.radius_m[0], v.radius_m[1]);
                    let height = rng.range(v.height_m[0], v.height_m[1]);
                    match up {
                        Some(_) => center = center.normalize_or(DVec3::Z) * p.length(),
                        None => center.z = 0.0,
                    }
                    if center.distance(p) <= range {
                        // Only cones the terrain draws: their cell lies next to the centre's.
                        let own = (center / v.spacing_m).floor();
                        if (own - c).abs().max_element() > 1.0 {
                            continue;
                        }
                        out.push((center, radius, height));
                    }
                }
            }
        }
        out
    }

    /// The volcanoes of the cells around `cell` (and above and below it when `layered`).
    fn volcanoes_around(&self, cell: DVec3, layered: bool) -> VolcanoCandidates {
        let v = &self.data.terrain.volcanoes;
        let layers = if layered { -1..=1 } else { 0..=0 };
        let mut out = Vec::new();
        for dz in layers {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let c = cell + DVec3::new(dx as f64, dy as f64, dz as f64);
                    let mut rng = Rng::new(hash_parts(
                        self.seed ^ VOLCANO_SALT,
                        &[c.x as i64, c.y as i64, c.z as i64],
                    ));
                    if !rng.chance(v.chance) {
                        continue;
                    }
                    let jitter = DVec3::new(
                        rng.range(0.2, 0.8),
                        rng.range(0.2, 0.8),
                        rng.range(0.2, 0.8),
                    );
                    let raw = (c + jitter) * v.spacing_m;
                    let radius = rng.range(v.radius_m[0], v.radius_m[1]);
                    let height = rng.range(v.height_m[0], v.height_m[1]);
                    out.push((raw, radius, height));
                }
            }
        }
        out
    }

    /// Height a volcano adds at `p`, and its lava lake's height above the ground it stands
    /// on (inside the crater).
    fn volcano(&self, p: DVec3, up: Option<DVec3>) -> (f64, Option<f64>) {
        let v = &self.data.terrain.volcanoes;
        let Some((center, radius, height)) = self.volcano_near(p, up) else {
            return (0.0, None);
        };
        let d = center.distance(p);
        let crater = radius * v.crater_fraction;
        let rim = height * (1.0 - crater / radius).powf(1.5);
        if d >= crater {
            return (height * (1.0 - d / radius).powf(1.5), None);
        }
        let floor = rim - v.crater_depth_m;
        let lava = floor + v.crater_depth_m * v.lava_fill;
        (floor + v.crater_depth_m * (d / crater).powi(2), Some(lava))
    }

    /// Pool noise at a point, mapped to 0..1 (pools where it is below a biome's share).
    pub fn pool_noise(&self, p: DVec3) -> f64 {
        (self.pools.get([p.x, p.y, p.z]) * 0.9 + 0.5).clamp(0.0, 1.0)
    }
    /// The column at a point in world metres on the reference surface. `up` is the unit
    /// direction from the planet's centre, `None` on a flat world.
    pub fn column(&self, p: DVec3, up: Option<DVec3>) -> Column {
        self.column_detail(p, up, 0.0)
    }

    /// The share of the moisture variation that [`Self::column_detail`] keeps at `feature`
    /// metres (1 for full detail); coarse views blend biomes over the rest.
    pub fn moisture_kept(&self, feature: f64) -> f64 {
        low_pass(&self.moisture, &self.moisture_octaves, [0.0; 3], feature).1
    }

    /// [`Self::column`] without features smaller than `feature` metres (coarse views).
    pub fn column_detail(&self, p: DVec3, up: Option<DVec3>, feature: f64) -> Column {
        let t = &self.data.terrain;
        let cl = &t.climate;
        let a = [p.x, p.y, p.z];
        let (height, lava, brook) = self.shape(p, up, feature);
        let base_temperature = match up {
            None => cl.flat_temperature_c,
            Some(dir) => {
                // Squared like the zonal mean on Earth: mild mid-latitudes, cold poles.
                let latitude = dir.z.clamp(-1.0, 1.0).asin().abs() / FRAC_PI_2;
                cl.equator_temperature_c
                    + (cl.pole_temperature_c - cl.equator_temperature_c) * latitude * latitude
            }
        };
        let earth = self.earth.as_ref().zip(up);
        // The made-up large warm and cold regions have no place on the real Earth.
        let large = if earth.is_some() {
            0.0
        } else {
            self.layer(&self.climate_large, 7, a, feature) * cl.large_variation_c
        };
        let temperature_c = base_temperature
            + self.layer(&self.temperature, 6, a, feature) * cl.variation_c
            + large
            - cl.lapse_c_per_km * height.max(0.0) / 1000.0;
        // Coarse views leave out moisture patches smaller than their cells, which would
        // only speckle them.
        let moisture = if feature <= 0.0 {
            self.moisture.get(a)
        } else {
            low_pass(&self.moisture, &self.moisture_octaves, a, feature).0
        };
        let moisture = match earth {
            Some((e, dir)) => e.moisture(crate::atlas::LatLon::of_dir(dir), moisture * 0.5),
            None => (moisture * 0.5 + 0.5).clamp(0.0, 1.0),
        };
        Column {
            height,
            water_level: brook.map_or(t.sea_level_m, |w| w.max(t.sea_level_m)),
            temperature_c,
            moisture,
            woods: self.woods.get(a),
            biome: self.data.biomes.select(temperature_c, moisture, height),
            lava_level: lava.filter(|l| *l > height),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terrain(seed: u64) -> Terrain {
        let data = WorldgenData::embedded("temperate").unwrap();
        Terrain::new(seed, data)
    }

    /// How far coarse heights stray from the mean of the full-detail heights they stand
    /// for, and where. `tools/test.sh --release -p voxel-worldgen coarse_height_error
    /// --run-ignored only --no-capture`
    #[test]
    #[ignore]
    fn coarse_height_error() {
        let t = terrain(42);
        for feature in [10.0, 40.0, 160.0, 640.0] {
            let (mut sum, mut worst, mut at, mut n) = (0.0, 0.0f64, DVec3::ZERO, 0);
            let mut errors = Vec::new();
            for j in 0..60 {
                for i in 0..60 {
                    let p = DVec3::new(i as f64 * 331.0 - 9000.0, j as f64 * 277.0 - 8000.0, 0.0);
                    // The mean of the full detail over the cell the coarse height stands for.
                    let k = 6;
                    let mut mean = 0.0;
                    for b in 0..k {
                        for a in 0..k {
                            let o = DVec3::new(
                                (a as f64 + 0.5) / k as f64 - 0.5,
                                (b as f64 + 0.5) / k as f64 - 0.5,
                                0.0,
                            ) * feature;
                            mean += t.height(p + o, None);
                        }
                    }
                    mean /= (k * k) as f64;
                    let e = t.height_detail(p, None, feature) - mean;
                    errors.push(e);
                    sum += e;
                    n += 1;
                    if e.abs() > worst.abs() {
                        worst = e;
                        at = p;
                    }
                }
            }
            errors.sort_by(|a, b| a.total_cmp(b));
            println!(
                "feature {feature:5}: mean error {:+.2} m, 1% {:+.2}, 99% {:+.2}, worst {worst:+.1} m at {:.0},{:.0} (full {:.1})",
                sum / n as f64,
                errors[n / 100],
                errors[n * 99 / 100],
                at.x,
                at.y,
                t.height(at, None)
            );
        }
    }

    #[test]
    fn same_seed_same_terrain_and_seeds_differ() {
        let (a, b, c) = (terrain(5), terrain(5), terrain(6));
        let mut differs = false;
        for i in 0..200 {
            let p = DVec3::new(i as f64 * 37.0, i as f64 * -91.0, 0.0);
            assert_eq!(a.column(p, None), b.column(p, None));
            differs |= a.height(p, None) != c.height(p, None);
        }
        assert!(differs);
    }

    #[test]
    fn heights_are_varied_with_land_and_sea() {
        let t = terrain(1);
        let (mut land, mut sea, mut max) = (0, 0, f64::MIN);
        for y in 0..60 {
            for x in 0..60 {
                let p = DVec3::new(x as f64 * 500.0, y as f64 * 500.0, 0.0);
                let c = t.column(p, None);
                if c.is_underwater() {
                    sea += 1;
                } else {
                    land += 1;
                }
                max = max.max(c.height);
            }
        }
        assert!(land > 600 && sea > 100, "land {land} sea {sea}");
        assert!(max > 60.0, "max {max}");
    }

    #[test]
    fn terrain_is_continuous() {
        let t = terrain(3);
        let mut last = t.height(DVec3::ZERO, None);
        for i in 1..2000 {
            let h = t.height(DVec3::new(i as f64 * 0.5, 0.0, 0.0), None);
            assert!(
                (h - last).abs() < 2.0,
                "jump of {} m at {} m",
                h - last,
                i as f64 * 0.5
            );
            last = h;
        }
    }

    #[test]
    fn brooks_hold_water_above_sea_level_near_rivers() {
        let t = terrain(4);
        let mut brooks = 0;
        for j in 0..400 {
            for i in 0..400 {
                let p = DVec3::new(i as f64 * 3.0, j as f64 * 3.0 + 2000.0, 0.0);
                let c = t.column(p, None);
                if c.water_level > 0.0 {
                    brooks += 1;
                    // Shallow water in a channel cut below its banks.
                    assert!(
                        c.height < c.water_level && c.water_level - c.height < 1.5,
                        "{c:?}"
                    );
                }
            }
        }
        assert!(brooks > 50, "only {brooks} brook cells");
    }

    #[test]
    fn brooks_stay_wet_across_the_beach_into_their_river() {
        // Every column in the middle of a brook's channel holds water, also where the
        // channel crosses low beach land on its way into the river.
        let b = &terrain(1).data.terrain.brooks.clone();
        let mut low = 0;
        for seed in [1, 4] {
            let t = terrain(seed);
            for j in 0..600 {
                for i in 0..600 {
                    let p = DVec3::new(i as f64 - 300.0, j as f64 - 300.0, 0.0);
                    let (river, brook) = t.channel_noise(p);
                    if brook.abs() > b.width * 0.4
                        || river.abs() > b.river_band * 0.6
                        || t.volcano_near(p, None).is_some()
                    {
                        continue;
                    }
                    let c = t.column(p, None);
                    if c.height > b.max_height_m - 2.0 * b.depth_m {
                        continue;
                    }
                    assert!(c.water_level > c.height, "dry brook at {p}: {c:?}");
                    low += (c.height + b.depth_m < 1.5) as usize;
                }
            }
        }
        assert!(low > 20, "only {low} brook cells on low banks");
    }
    #[test]
    fn coarse_ground_and_climate_leave_out_speckle_smaller_than_a_cell() {
        // Seen with cells of `f` metres, heights and temperatures hardly change within a
        // cell: moving a quarter cell changes them far less, against moving a whole cell,
        // than at full detail. Speckle (octaves smaller than a cell) changes as much over a
        // quarter cell as over a whole one, and merely damping every octave alike would
        // leave the ratio as it is.
        let t = terrain(7);
        let r = 6_371_000.0;
        for f in [800.0, 3000.0, 12_000.0] {
            let ratio = |feature: f64, value: &dyn Fn(&Column) -> f64| {
                let at = |m: f64| {
                    let dir = DVec3::new(r, m, 0.3 * r).normalize();
                    value(&t.column_detail(dir * r, Some(dir), feature))
                };
                let (mut quarter, mut cell) = (0.0, 0.0);
                for i in 0..400 {
                    let x = i as f64 * f * 1.37;
                    let v = at(x);
                    quarter += (at(x + f / 4.0) - v).abs();
                    cell += (at(x + f) - v).abs();
                }
                quarter / cell.max(1e-9)
            };
            let height = |c: &Column| c.height;
            let warmth = |c: &Column| c.temperature_c;
            for (name, value) in [
                ("height", &height as &dyn Fn(&Column) -> f64),
                ("warmth", &warmth),
            ] {
                let (full, coarse) = (ratio(0.0, value), ratio(f, value));
                assert!(
                    coarse < full * 0.7 || coarse < 0.3,
                    "{name} at {f} m: {coarse:.3} vs {full:.3} at full detail"
                );
            }
        }
    }

    #[test]
    fn poles_are_colder_than_the_equator() {
        let t = terrain(1);
        let r = 6_371_000.0;
        let equator = t.column(DVec3::X * r, Some(DVec3::X));
        let pole = t.column(DVec3::Z * r, Some(DVec3::Z));
        assert!(equator.temperature_c > pole.temperature_c + 30.0);
    }

    #[test]
    fn coarse_moisture_leaves_out_small_patches() {
        let t = terrain(3);
        let mut steps = (0.0, 0.0);
        for i in 0..400 {
            let a = [i as f64 * 1234.5, i as f64 * -987.6, 17.0];
            // Without a cut-off the octaves add up to the full noise exactly.
            let (full, kept) = low_pass(&t.moisture, &t.moisture_octaves, a, 0.0);
            assert!((full - t.moisture.get(a)).abs() < 1e-12);
            assert_eq!(kept, 1.0);
            // Coarse values change less from one point 300 m on to the next.
            let b = [a[0] + 300.0, a[1], a[2]];
            let fine = |p| low_pass(&t.moisture, &t.moisture_octaves, p, 0.0).0;
            let coarse = |p| low_pass(&t.moisture, &t.moisture_octaves, p, 1500.0).0;
            steps.0 += (fine(a) - fine(b)).abs();
            steps.1 += (coarse(a) - coarse(b)).abs();
        }
        assert!(steps.1 < steps.0 * 0.7, "{steps:?}");
        assert!(t.moisture_kept(1500.0) > 0.0 && t.moisture_kept(1500.0) < 1.0);
        assert_eq!(t.moisture_kept(1.0e9), 0.0);
    }
}
