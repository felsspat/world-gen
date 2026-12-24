//! The real Earth on a planet: coarse heights, coastlines, lakes and large rivers from the
//! [`Atlas`], refined with seeded detail by [`crate::Terrain`]. Deterministic: the same seed
//! and atlas give the same world, whatever order chunks are generated in.
//!
//! Distances and heights scale with the planet: on a planet of half the Earth's radius,
//! mountains are half as high and rivers half as wide, so slopes look the same.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use glam::DVec3;

use crate::atlas::{Atlas, EARTH_RADIUS, LatLon};

/// Depth of open sea (real metres) where the atlas has no data.
const OPEN_SEA: f64 = -100.0;
/// Rivers are sampled at this spacing (real metres) when their water levels are computed.
const LEVEL_STEP: f64 = 250.0;
/// A tributary ending this close (real metres) to a river takes over its level there.
const JUNCTION_RADIUS: f64 = 2000.0;
/// Banks stay at least this far above the river surface.
const BANK_FREEBOARD: f64 = 0.3;
/// The floodplain lies this far above the river, reached within `BANK_WIDTH` of the water.
const FLOODPLAIN: f64 = 2.5;
const BANK_WIDTH: f64 = 10.0;
/// The seeded detail reaches about this many amplitudes up or down.
pub const DETAIL_REACH: f64 = 1.8;
/// River pieces are at most this long (planet metres), so the straight piece between two
/// points stays on the ground (it sags 8 cm below the sphere).
const SEGMENT_MAX: f64 = 2000.0;
/// Cells of the river index, planet metres (cubes in planet space).
const RIVER_CELL: f64 = 4096.0;
/// Lakes are indexed in cells of this many degrees.
const LAKE_CELL_DEG: f64 = 1.0;

/// The point `east`/`north` metres (on a sphere of `radius`) from `p`.
fn offset(p: LatLon, east: f64, north: f64, radius: f64) -> LatLon {
    let cos = basics_math::cos(p.lat.to_radians()).max(1e-6);
    LatLon::new(
        p.lat + (north / radius).to_degrees(),
        p.lon + (east / (radius * cos)).to_degrees(),
    )
}

/// East and north metres from `a` to `b` (short distances).
fn local(a: LatLon, b: LatLon, radius: f64) -> (f64, f64) {
    let mut dlon = b.lon - a.lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let cos = basics_math::cos(((a.lat + b.lat) / 2.0).to_radians());
    (
        dlon.to_radians() * radius * cos,
        (b.lat - a.lat).to_radians() * radius,
    )
}

/// Points between two points of a line, none further than `step` metres apart.
fn lerp_ll(a: LatLon, b: LatLon, t: f64) -> LatLon {
    let mut dlon = b.lon - a.lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    LatLon::new(a.lat + (b.lat - a.lat) * t, a.lon + dlon * t)
}

/// Inserts points so no piece of the line is longer than `step` real metres. Also returns,
/// for each original point, its index in the dense line.
fn densify(points: &[LatLon], step: f64) -> (Vec<LatLon>, Vec<usize>) {
    let mut out = vec![points[0]];
    let mut at = vec![0];
    for w in points.windows(2) {
        let n = (w[0].distance(w[1]) / step).ceil().max(1.0) as usize;
        for k in 1..=n {
            out.push(lerp_ll(w[0], w[1], k as f64 / n as f64));
        }
        at.push(out.len() - 1);
    }
    (out, at)
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Coarse relief from the atlas on a planet of `radius`, shared by the terrain and the
/// river level computation.
struct Relief<'a> {
    atlas: &'a Atlas,
    radius: f64,
}

impl Relief<'_> {
    /// Planet metres per real metre, across and up alike.
    fn scale(&self) -> f64 {
        self.radius / EARTH_RADIUS
    }

    /// Coarse height in planet metres, without detail.
    fn coarse(&self, p: LatLon) -> f64 {
        self.atlas.elevation_at(p).unwrap_or(OPEN_SEA) * self.scale()
    }

    /// Strength of the seeded detail at `p`: it follows the steepness of the coarse relief
    /// (metres per kilometre), so flat plains stay gentle even when they lie high and
    /// mountain flanks get rough. The detail reaches at most about `DETAIL_REACH` times this.
    fn amplitude(&self, p: LatLon, coarse: f64) -> f64 {
        let s = self.scale();
        let east = self.coarse(offset(p, 1000.0, 0.0, self.radius)) - coarse;
        let north = self.coarse(offset(p, 0.0, 1000.0, self.radius)) - coarse;
        let relief = (east * east + north * north).sqrt();
        // Real mountains (steeper than about 25 m per km even in the coarse heights) have peaks
        // and valleys between the atlas' points that it knows nothing of.
        let alpine = (relief - 25.0).max(0.0) * 4.0;
        (2.0 * s + 0.15 * relief + alpine).min(420.0 * s)
    }

    /// Half width of the water and width of the valley floor beside it, planet metres.
    fn river_shape(&self, width_m: f64) -> (f64, f64) {
        let width = width_m * self.scale();
        ((width / 2.0).max(3.0), 120.0 + 3.0 * width)
    }
}

/// Computes the water level of every river in the atlas (real metres) and orders its
/// points from source to mouth. The water lies below the lowest land across the valley
/// (including the deepest seeded detail), so rivers cut valleys and never leave ponds; it
/// never rises downstream, and a tributary meets the river it flows into at that river's
/// level. Wider rivers are done first, and of equally wide ones the lower first.
pub fn compute_river_levels(atlas: &mut Atlas) {
    let relief = Relief {
        atlas,
        radius: EARTH_RADIUS,
    };
    let lower_end = |i: usize| {
        let r = &relief.atlas.rivers[i];
        let ends = [r.points[0], r.points[r.points.len() - 1]];
        ends.iter()
            .map(|p| relief.coarse(*p))
            .fold(f64::MAX, f64::min)
    };
    let mut order: Vec<usize> = (0..relief.atlas.rivers.len())
        .filter(|i| relief.atlas.rivers[*i].points.len() >= 2)
        .collect();
    order.sort_by(|a, b| {
        let (ra, rb) = (&relief.atlas.rivers[*a], &relief.atlas.rivers[*b]);
        rb.width_m
            .total_cmp(&ra.width_m)
            .then(lower_end(*a).total_cmp(&lower_end(*b)))
    });
    let key = |p: LatLon| {
        let v = p.dir() * EARTH_RADIUS / JUNCTION_RADIUS;
        (v.x.floor() as i64, v.y.floor() as i64, v.z.floor() as i64)
    };
    // Water levels of the rivers done so far, in cells of JUNCTION_RADIUS.
    let mut done: HashMap<(i64, i64, i64), Vec<(LatLon, f64)>> = HashMap::new();
    let mut results = Vec::with_capacity(order.len());
    for i in order {
        let river = &relief.atlas.rivers[i];
        let mut points = river.points.clone();
        let (half_width, valley) = relief.river_shape(river.width_m);
        let lows_of = |points: &[LatLon]| {
            let (dense, vertex_at) = densify(points, LEVEL_STEP);
            let lows: Vec<f64> = (0..dense.len())
                .map(|k| {
                    let a = dense[k.saturating_sub(1)];
                    let b = dense[(k + 1).min(dense.len() - 1)];
                    let (e, n) = local(a, b, EARTH_RADIUS);
                    let len = (e * e + n * n).sqrt().max(1e-9);
                    let reach = half_width + valley;
                    let (se, sn) = (-n / len * reach, e / len * reach);
                    let p = dense[k];
                    let coarse = relief.coarse(p);
                    let low = coarse
                        .min(relief.coarse(offset(p, se, sn, EARTH_RADIUS)))
                        .min(relief.coarse(offset(p, -se, -sn, EARTH_RADIUS)));
                    low - DETAIL_REACH * relief.amplitude(p, coarse)
                })
                .collect();
            (dense, vertex_at, lows)
        };
        let (mut dense, mut vertex_at, mut lows) = lows_of(&points);
        // Flow from the higher end to the lower one.
        if lows[0] < lows[lows.len() - 1] {
            points.reverse();
            (dense, vertex_at, lows) = lows_of(&points);
        }
        let mouth = dense[dense.len() - 1];
        let (kx, ky, kz) = key(mouth);
        let mut floor: Option<(f64, f64)> = None;
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    for (p, level) in done.get(&(kx + dx, ky + dy, kz + dz)).into_iter().flatten() {
                        let d = p.distance(mouth);
                        if d <= JUNCTION_RADIUS && floor.is_none_or(|(bd, _)| d < bd) {
                            floor = Some((d, *level));
                        }
                    }
                }
            }
        }
        let floor = floor.map(|(_, l)| l);
        let mut level = f64::MAX;
        let mut dense_levels = Vec::with_capacity(dense.len());
        for low in &lows {
            level = level
                .min(low - FLOODPLAIN)
                .max(floor.unwrap_or(0.0))
                .max(0.0);
            dense_levels.push(level);
        }
        if let Some(f) = floor {
            *dense_levels.last_mut().unwrap() = f.max(0.0);
        }
        for (p, l) in dense.iter().zip(&dense_levels) {
            done.entry(key(*p)).or_default().push((*p, *l));
        }
        // Between two points the level is interpolated linearly; taking the dense level at
        // the next point keeps the line below the land in between (levels only fall).
        let n = points.len();
        let levels: Vec<f64> = (0..n)
            .map(|k| dense_levels[vertex_at[(k + 1).min(n - 1)]])
            .collect();
        results.push((i, points, levels));
    }
    for (i, points, levels) in results {
        atlas.rivers[i].points = points;
        atlas.rivers[i].levels_m = levels;
    }
}

/// Node spacing of the [`Dryness`] grid, degrees.
const DRYNESS_STEP: f64 = 0.25;

/// How far inland each place lies, from which the Earth's moisture follows: in kilometres
/// to the nearest sea, and to the sea against the prevailing wind (from the east in the
/// trade winds, from the west in the westerlies). A coarse grid, computed once.
struct Dryness {
    width: usize,
    height: usize,
    /// Kilometres to the nearest sea, per node (north row first, from 180° W).
    any: Vec<f32>,
    /// Kilometres to the sea upwind to the east and to the west.
    east: Vec<f32>,
    west: Vec<f32>,
}

impl Dryness {
    fn new(atlas: &Atlas) -> Self {
        let width = (360.0 / DRYNESS_STEP) as usize;
        let height = (180.0 / DRYNESS_STEP) as usize + 1;
        let node = |r: usize, c: usize| {
            LatLon::new(
                90.0 - r as f64 * DRYNESS_STEP,
                -180.0 + c as f64 * DRYNESS_STEP,
            )
        };
        let sea: Vec<bool> = (0..height * width)
            .map(|i| {
                let p = node(i / width, i % width);
                match atlas.land_at(p) {
                    Some(share) => share < 0.5,
                    None => atlas.elevation_at(p).unwrap_or(OPEN_SEA) < 0.0,
                }
            })
            .collect();
        let km_per_deg = EARTH_RADIUS * std::f64::consts::PI / 180.0 / 1000.0;
        let ns = (DRYNESS_STEP * km_per_deg) as f32;
        let ew: Vec<f32> = (0..height)
            .map(|r| {
                let lat = node(r, 0).lat.to_radians();
                (ns as f64 * basics_math::cos(lat)).max(0.5) as f32
            })
            .collect();
        let far = 1.0e5f32;
        // Nearest sea: chamfer distance, two sweeps each way, twice around the date line.
        let mut any: Vec<f32> = sea.iter().map(|s| if *s { 0.0 } else { far }).collect();
        for _ in 0..2 {
            for r in 0..height {
                for c in 0..width * 2 {
                    let c = c % width;
                    let i = r * width + c;
                    let w = (c + width - 1) % width;
                    let mut d = any[i].min(any[r * width + w] + ew[r]);
                    if r > 0 {
                        let diag = (ew[r] * ew[r] + ns * ns).sqrt();
                        d = d
                            .min(any[(r - 1) * width + c] + ns)
                            .min(any[(r - 1) * width + w] + diag)
                            .min(any[(r - 1) * width + (c + 1) % width] + diag);
                    }
                    any[i] = d;
                }
            }
            for r in (0..height).rev() {
                for c in (0..width * 2).rev() {
                    let c = c % width;
                    let i = r * width + c;
                    let e = (c + 1) % width;
                    let mut d = any[i].min(any[r * width + e] + ew[r]);
                    if r + 1 < height {
                        let diag = (ew[r] * ew[r] + ns * ns).sqrt();
                        d = d
                            .min(any[(r + 1) * width + c] + ns)
                            .min(any[(r + 1) * width + e] + diag)
                            .min(any[(r + 1) * width + (c + width - 1) % width] + diag);
                    }
                    any[i] = d;
                }
            }
        }
        // Upwind: along each row, the distance since the last sea, twice around.
        let mut east = vec![far; width * height];
        let mut west = vec![far; width * height];
        for (r, step) in ew.iter().enumerate() {
            let mut d = far;
            for c in (0..width * 2).rev() {
                let i = r * width + c % width;
                d = if sea[i] { 0.0 } else { (d + step).min(far) };
                east[i] = d;
            }
            let mut d = far;
            for c in 0..width * 2 {
                let i = r * width + c % width;
                d = if sea[i] { 0.0 } else { (d + step).min(far) };
                west[i] = d;
            }
        }
        Self {
            width,
            height,
            any,
            east,
            west,
        }
    }

    /// Bilinear value of a grid at `p`.
    fn sample(&self, grid: &[f32], p: LatLon) -> f64 {
        let fr = ((90.0 - p.lat) / DRYNESS_STEP).clamp(0.0, (self.height - 1) as f64);
        let fc = (p.lon + 180.0).rem_euclid(360.0) / DRYNESS_STEP;
        let (r0, c0) = (fr.floor() as usize, fc.floor() as usize);
        let (tr, tc) = (fr - r0 as f64, fc - c0 as f64);
        let r1 = (r0 + 1).min(self.height - 1);
        let (c0, c1) = (c0 % self.width, (c0 + 1) % self.width);
        let v = |r: usize, c: usize| grid[r * self.width + c] as f64;
        let top = v(r0, c0) + (v(r0, c1) - v(r0, c0)) * tc;
        let bottom = v(r1, c0) + (v(r1, c1) - v(r1, c0)) * tc;
        top + (bottom - top) * tr
    }
}

/// Moisture by latitude alone (0..1): wet at the equator, dry in the subtropics, moderate
/// in the mid-latitudes, drier towards the poles.
fn zonal_moisture(lat: f64) -> f64 {
    const POINTS: [(f64, f64); 9] = [
        (0.0, 0.80),
        (8.0, 0.76),
        (14.0, 0.66),
        (20.0, 0.50),
        (28.0, 0.48),
        (36.0, 0.53),
        (45.0, 0.57),
        (65.0, 0.55),
        (90.0, 0.40),
    ];
    let lat = lat.abs();
    for w in POINTS.windows(2) {
        if lat <= w[1].0 {
            let t = (lat - w[0].0) / (w[1].0 - w[0].0);
            return w[0].1 + (w[1].1 - w[0].1) * t;
        }
    }
    POINTS[POINTS.len() - 1].1
}

fn smooth(edge0: f64, edge1: f64, x: f64) -> f64 {
    smoothstep((x - edge0) / (edge1 - edge0))
}

/// One straight piece of a river in planet space.
#[derive(Clone, Debug)]
struct RiverSegment {
    a: DVec3,
    b: DVec3,
    /// Water surface at `a` and `b`, planet metres.
    level_a: f64,
    level_b: f64,
    /// Half width of the water.
    half_width: f64,
    /// Width of the valley floor next to the water on each side.
    valley: f64,
}

impl RiverSegment {
    fn reach(&self) -> f64 {
        self.half_width + self.valley
    }

    /// Distance from `p` and the water level at the closest point.
    fn closest(&self, p: DVec3) -> (f64, f64) {
        let ab = self.b - self.a;
        let t = ((p - self.a).dot(ab) / ab.length_squared().max(1e-9)).clamp(0.0, 1.0);
        let d = (self.a + ab * t - p).length();
        (d, self.level_a + (self.level_b - self.level_a) * t)
    }
}

/// Seeded noise values at a point that shape the Earth's detail, each about -1..1, already
/// without the octaves too small for the view.
#[derive(Clone, Copy, Debug, Default)]
pub struct EarthNoise {
    /// Hills a kilometre across.
    pub hills: f64,
    /// Gentle rolling land a few kilometres across.
    pub rolling: f64,
    /// Roughens coastlines and lake shores.
    pub coast: f64,
}

/// The ground at a point of the Earth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EarthGround {
    /// Ground height in planet metres (under water: the bed).
    pub height: f64,
    /// Surface of a lake or river above sea level covering the ground here, if any.
    pub water: Option<f64>,
}

/// The atlas prepared for one planet: rivers and lakes indexed for quick lookups.
pub struct Earth {
    atlas: Arc<Atlas>,
    radius: f64,
    segments: Vec<RiverSegment>,
    river_cells: HashMap<(i32, i32, i32), Vec<u32>>,
    lake_cells: HashMap<(i32, i32), Vec<u32>>,
    dryness: Dryness,
}

impl Earth {
    /// Moisture (0..1) at `p`: by latitude, drier far inland and, in the trade winds and
    /// the westerlies, far from the sea the wind comes from; wetter on coasts the trade
    /// winds blow onto. `local` (about -0.1..0.1) adds the seeded local variety.
    pub fn moisture(&self, p: LatLon, local: f64) -> f64 {
        let d = &self.dryness;
        let lat = p.lat.abs();
        let any = d.sample(&d.any, p);
        let trades = smooth(6.0, 14.0, lat) * (1.0 - smooth(30.0, 36.0, lat));
        let westerlies = smooth(32.0, 40.0, lat) * (1.0 - smooth(62.0, 70.0, lat));
        let east = d.sample(&d.east, p);
        let west = d.sample(&d.west, p);
        let upwind_trades = east.min(2.0 * any);
        let upwind_westerlies = west.min(2.0 * any);
        let dry = 0.30 * smooth(500.0, 3000.0, upwind_trades) * trades
            + 0.40 * smooth(400.0, 2500.0, upwind_westerlies) * westerlies;
        // The trade winds rain out on the coasts they blow onto.
        let wet = 0.20 * (1.0 - smooth(0.0, 600.0, east)) * trades;
        (zonal_moisture(lat) - dry + wet + local).clamp(0.0, 1.0)
    }

    /// The Earth from `atlas` on a planet of `radius` metres.
    pub fn new(atlas: Arc<Atlas>, radius: f64) -> Self {
        let atlas = if atlas
            .rivers
            .iter()
            .any(|r| r.levels_m.len() != r.points.len())
        {
            let mut a = (*atlas).clone();
            compute_river_levels(&mut a);
            Arc::new(a)
        } else {
            atlas
        };
        let mut earth = Self {
            dryness: Dryness::new(&atlas),
            atlas,
            radius,
            segments: Vec::new(),
            river_cells: HashMap::new(),
            lake_cells: HashMap::new(),
        };
        earth.index_rivers();
        earth.index_lakes();
        earth
    }

    /// The Earth from the atlas file at `path` (see [`crate::atlas::load_shared`]) on a
    /// planet of `radius`, prepared once per process and shared by every generator.
    pub fn shared(path: &str, radius: f64) -> Result<Arc<Self>, String> {
        type Cache = Mutex<HashMap<(String, u64), Arc<Earth>>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let key = (path.to_string(), radius.to_bits());
        let mut cache = CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(e) = cache.get(&key) {
            return Ok(e.clone());
        }
        let earth = Arc::new(Self::new(crate::atlas::load_shared(path)?, radius));
        cache.insert(key, earth.clone());
        Ok(earth)
    }

    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    fn relief(&self) -> Relief<'_> {
        Relief {
            atlas: &self.atlas,
            radius: self.radius,
        }
    }

    /// Planet metres per real metre.
    pub fn scale(&self) -> f64 {
        self.radius / EARTH_RADIUS
    }

    /// The point on the planet's reference surface at `p`.
    pub fn point(&self, p: LatLon) -> DVec3 {
        p.dir() * self.radius
    }

    /// Coarse height from the atlas (planet metres), without detail.
    pub fn coarse_height(&self, p: LatLon) -> f64 {
        self.relief().coarse(p)
    }

    fn index_rivers(&mut self) {
        let s = self.scale();
        let real_step = SEGMENT_MAX / s;
        for river in &self.atlas.rivers {
            if river.points.len() < 2 {
                continue;
            }
            let (half_width, valley) = self.relief().river_shape(river.width_m);
            let (dense, vertex_at) = densify(&river.points, real_step);
            // Levels along the dense line, linear between the original points.
            let mut levels = vec![0.0; dense.len()];
            for k in 0..river.points.len() - 1 {
                let (i0, i1) = (vertex_at[k], vertex_at[k + 1]);
                for (i, level) in levels.iter_mut().enumerate().take(i1 + 1).skip(i0) {
                    let t = (i - i0) as f64 / (i1 - i0).max(1) as f64;
                    *level =
                        (river.levels_m[k] + (river.levels_m[k + 1] - river.levels_m[k]) * t) * s;
                }
            }
            for k in 0..dense.len() - 1 {
                let seg = RiverSegment {
                    a: self.point(dense[k]),
                    b: self.point(dense[k + 1]),
                    level_a: levels[k],
                    level_b: levels[k + 1],
                    half_width,
                    valley,
                };
                let id = self.segments.len() as u32;
                let r = DVec3::splat(seg.reach());
                let (lo, hi) = (
                    river_cell(seg.a.min(seg.b) - r),
                    river_cell(seg.a.max(seg.b) + r),
                );
                for z in lo.2..=hi.2 {
                    for y in lo.1..=hi.1 {
                        for x in lo.0..=hi.0 {
                            self.river_cells.entry((x, y, z)).or_default().push(id);
                        }
                    }
                }
                self.segments.push(seg);
            }
        }
    }

    fn index_lakes(&mut self) {
        for (id, lake) in self.atlas.lakes.iter().enumerate() {
            let g = &lake.share;
            let south = g.lat_north - (g.height - 1) as f64 * g.step;
            let east = g.lon_west + (g.width - 1) as f64 * g.step;
            let (x0, y0) = lake_cell(LatLon::new(south, g.lon_west));
            let (x1, y1) = lake_cell(LatLon::new(g.lat_north, east));
            for y in y0..=y1 {
                // A lake across the date line wraps around.
                let mut x = x0;
                loop {
                    self.lake_cells.entry((x, y)).or_default().push(id as u32);
                    if x == x1 {
                        break;
                    }
                    x = (x + 1).rem_euclid((360.0 / LAKE_CELL_DEG) as i32);
                }
            }
        }
    }

    /// The river segment whose water is closest to `p`: (segment, distance, level).
    fn nearest_river(&self, p: DVec3) -> Option<(&RiverSegment, f64, f64)> {
        let ids = self.river_cells.get(&river_cell(p))?;
        let mut best: Option<(&RiverSegment, f64, f64)> = None;
        for id in ids {
            let seg = &self.segments[*id as usize];
            let (d, level) = seg.closest(p);
            if best.is_none_or(|(b, bd, _)| d - seg.half_width < bd - b.half_width) {
                best = Some((seg, d, level));
            }
        }
        best
    }

    /// The lake with the largest share at `ll`: (share 0..1 with shore noise, level).
    fn lake_at(&self, ll: LatLon, coast: f64) -> Option<(f64, f64)> {
        let ids = self.lake_cells.get(&lake_cell(ll))?;
        let mut best: Option<(f64, f64)> = None;
        for id in ids {
            let lake = &self.atlas.lakes[*id as usize];
            let Some(share) = lake.share.sample(ll) else {
                continue;
            };
            let share = share.clamp(0.0, 1.0);
            if share <= 0.02 {
                continue;
            }
            let share = share + coast * 0.25;
            if best.is_none_or(|(s, _)| share > s) {
                best = Some((share, lake.level_m * self.scale()));
            }
        }
        best
    }

    /// The ground at `p` on the reference surface (direction `dir`), seen with cells of
    /// `feature` metres (0 = full detail). `noise` brings the seeded detail.
    pub fn ground(&self, p: DVec3, dir: DVec3, feature: f64, noise: EarthNoise) -> EarthGround {
        let relief = self.relief();
        let s = self.scale();
        let ll = LatLon::of_dir(dir);
        let coarse = relief.coarse(ll);
        let amplitude = relief.amplitude(ll, coarse);
        let mut ground = coarse + noise.hills * amplitude + noise.rolling * amplitude * 1.5;

        // Coastline from the land mask, roughened so it is not a smooth spline.
        if let Some(share) = self.atlas.land_at(ll) {
            let land = share - 0.5 + noise.coast * 0.3;
            if land >= 0.0 {
                ground = ground.max((0.5 + land * 12.0) * s.min(1.0));
            } else {
                ground = ground.min((-1.0 + land * 30.0) * s.min(1.0));
            }
        }

        // Lakes: water at their own level; the shore rises a little above it.
        if let Some((share, level)) = self.lake_at(ll, noise.coast) {
            if share >= 0.5 {
                ground = ground.min(level - 1.0 - (share - 0.5) * 16.0);
                return EarthGround {
                    height: ground,
                    water: Some(level),
                };
            }
            ground = ground.max(level + 0.5 + (0.5 - share) * 8.0);
        }

        // Rivers end where they reach the sea; out there they change nothing. Seen from so
        // far that the whole valley is smaller than a cell, they are left out.
        let mut water = None;
        if ground >= 0.0
            && let Some((seg, d, level)) = self.nearest_river(p)
            && d < seg.reach()
            && feature < seg.reach()
        {
            if d <= seg.half_width {
                let t = d / seg.half_width;
                let depth = 1.5 + seg.half_width / 30.0;
                ground = level - depth * (1.0 - t * t);
                if level > 0.0 {
                    water = Some(level);
                }
            } else {
                // A short bank up to the floodplain, from which the valley side rises to the
                // land at the edge of the valley.
                let out = d - seg.half_width;
                let floor = level
                    + BANK_FREEBOARD
                    + (FLOODPLAIN - BANK_FREEBOARD) * smoothstep(out / BANK_WIDTH);
                let t = smoothstep(out / seg.valley);
                ground = if ground >= floor {
                    floor + (ground - floor) * t
                } else {
                    // Land lower than the bank is lifted near the river; towards the edge
                    // of the valley the lift fades out, so there is no step (a low spot
                    // further out may stay a pond).
                    ground + (floor - ground) * (1.0 - smoothstep((t - 0.5) * 2.0))
                };
            }
        }
        EarthGround {
            height: ground,
            water,
        }
    }
}

fn river_cell(p: DVec3) -> (i32, i32, i32) {
    let c = (p / RIVER_CELL).floor();
    (c.x as i32, c.y as i32, c.z as i32)
}

fn lake_cell(p: LatLon) -> (i32, i32) {
    (
        (p.lon.rem_euclid(360.0) / LAKE_CELL_DEG).floor() as i32,
        ((p.lat + 90.0) / LAKE_CELL_DEG).floor() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn island() -> Earth {
        Earth::new(Arc::new(Atlas::test_island()), EARTH_RADIUS)
    }

    fn at(e: &Earth, p: LatLon) -> EarthGround {
        e.ground(e.point(p), p.dir(), 0.0, EarthNoise::default())
    }

    #[test]
    fn island_has_land_and_sea() {
        let e = island();
        assert!(at(&e, LatLon::new(50.0, 8.05)).height > 1.0);
        assert!(at(&e, LatLon::new(50.35, 7.45)).height < 0.0);
        // The rest of the planet is open sea.
        assert!(at(&e, LatLon::new(-30.0, 120.0)).height < 0.0);
    }

    #[test]
    fn river_is_water_and_flows_downhill() {
        let e = island();
        let river = &e.atlas().rivers[0];
        assert!(river.levels_m[0] > river.levels_m[river.levels_m.len() - 1]);
        let mut last_level = f64::MAX;
        for w in river.points.windows(2) {
            for k in 0..10 {
                let p = lerp_ll(w[0], w[1], k as f64 / 10.0);
                let g = at(&e, p);
                if let Some(level) = g.water {
                    assert!(g.height < level, "river bed above its water: {g:?}");
                    assert!(level <= last_level + 1e-6, "river flows uphill");
                    last_level = level;
                } else {
                    // Only where it reaches the sea.
                    assert!(g.height < 0.0, "dry river at {p:?}: {g:?}");
                }
            }
        }
        assert!(last_level < f64::MAX);
    }

    #[test]
    fn banks_are_dry() {
        let e = island();
        let river = &e.atlas().rivers[0];
        let (a, b) = (river.points[2], river.points[3]);
        let mid = lerp_ll(a, b, 0.5);
        let (de, dn) = local(a, b, EARTH_RADIUS);
        let len = (de * de + dn * dn).sqrt();
        let bank = offset(mid, -dn / len * 60.0, de / len * 60.0, EARTH_RADIUS);
        let g = at(&e, bank);
        assert!(g.water.is_none(), "{g:?}");
        let (seg, _, level) = e.nearest_river(e.point(bank)).unwrap();
        assert!(seg.half_width < 60.0);
        assert!(
            g.height >= level + BANK_FREEBOARD - 1e-9,
            "{g:?} level {level}"
        );
    }

    #[test]
    fn lake_is_water_at_its_level() {
        let e = island();
        let level = e.atlas().lakes[0].level_m;
        let centre = at(&e, LatLon::new(50.05, 8.15));
        assert_eq!(centre.water, Some(level));
        assert!(centre.height < level);
        let outside = at(&e, LatLon::new(50.05, 8.25));
        assert!(
            outside.water.is_none() && outside.height > 0.0,
            "{outside:?}"
        );
    }

    #[test]
    fn valley_floors_lie_just_above_the_river() {
        // Walking away from the water, the first dry ground lies just above it: higher land
        // is cut down into a valley instead of standing as a wall by the river.
        let e = island();
        let river = &e.atlas().rivers[0];
        let mut checked = 0;
        for k in 0..river.points.len() - 1 {
            let (a, b) = (river.points[k], river.points[k + 1]);
            let mid = lerp_ll(a, b, 0.5);
            let (de, dn) = local(a, b, EARTH_RADIUS);
            let len = (de * de + dn * dn).sqrt();
            for side in [-1.0, 1.0] {
                let mut level = None;
                for i in 0..60 {
                    let m = side * i as f64 * 2.0;
                    let g = at(&e, offset(mid, -dn / len * m, de / len * m, EARTH_RADIUS));
                    match (g.water, level) {
                        (Some(w), _) => level = Some(w),
                        (None, Some(w)) => {
                            assert!(
                                g.height - w < FLOODPLAIN + 1.0,
                                "bank {:.1} m above the river at point {k}",
                                g.height - w
                            );
                            checked += 1;
                            break;
                        }
                        (None, None) => {}
                    }
                }
            }
        }
        assert!(checked >= 4, "only {checked} banks");
    }

    #[test]
    fn smaller_planets_have_lower_mountains() {
        let full = island();
        let half = Earth::new(Arc::new(Atlas::test_island()), EARTH_RADIUS / 2.0);
        let p = LatLon::new(50.08, 7.82);
        let (a, b) = (at(&full, p).height, at(&half, p).height);
        assert!(a > 300.0 && (b - a / 2.0).abs() < 1.0, "{a} {b}");
    }
}

/// Checks against the real atlas (`data/atlas/earth.atlas`, built with
/// `tools/build-atlas.sh`): `tools/test.sh -p world-gen real_earth --run-ignored only --no-capture`
#[cfg(test)]
mod real {
    use super::*;
    use crate::atlas::DEFAULT_ATLAS_FOR_TESTS as PATH;

    fn earth() -> Arc<Earth> {
        Earth::shared(PATH, EARTH_RADIUS).expect("real atlas")
    }

    #[test]
    #[ignore]
    fn real_earth_profile_across_the_rhine() {
        let e = earth();
        println!(
            "atlas {}: {} grids (finest {:.4}°), {} rivers, {} segments, {} lakes, {} cities",
            e.atlas().version,
            e.atlas().elevation.len(),
            e.atlas().finest_step(),
            e.atlas().rivers.len(),
            e.segments.len(),
            e.atlas().lakes.len(),
            e.atlas().cities.len()
        );
        for i in 0..=40 {
            let p = LatLon::new(50.36, 7.45 + i as f64 * 0.01);
            let g = e.ground(e.point(p), p.dir(), 0.0, EarthNoise::default());
            println!(
                "{:.2}°E  ground {:7.1} m  water {:?}",
                p.lon, g.height, g.water
            );
        }
    }
}
