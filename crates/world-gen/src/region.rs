//! A bounded piece of land with real water: rivers that run downhill from where enough rain
//! gathers to the sea or off the region, growing wider on their way; lakes only in real
//! hollows, with a level surface; a climate that changes over whole regions and is wetter
//! near water, so river banks are green instead of desert.
//!
//! The endless [`Terrain`] has no notion of downhill (its noise rivers are cut to sea level);
//! here the ground is sampled without them, and the water is worked out over the region:
//!
//! 1. A coarse grid twice as wide as the region (rivers come in from outside) is filled with
//!    priority-flood: every cell gets the neighbour it drains to, hollows fill up to their
//!    spill height.
//! 2. Rain is summed downstream; cells with enough of it are river, hollows deep and large
//!    enough are lakes.
//! 3. River courses are traced, smoothed (no grid steps), given a surface that never rises
//!    downstream and a width growing with the water they carry, and cut into the fine grid
//!    with sloping banks.
//! 4. Temperature and moisture come from a coarse view of the terrain (no small patches);
//!    moisture rises near rivers and lakes; the biome follows.
//!
//! Deterministic: the result depends only on the seed, the data and the arguments, never on
//! the number of threads.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use glam::{DVec2, DVec3};
use serde::Deserialize;

use crate::{Terrain, WorldgenData};

/// How a region is made.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RegionParams {
    /// Cells per side of the drainage grid (which is twice as wide as the region).
    pub drainage_cells: usize,
    /// Catchment above which a cell carries a river (square kilometres).
    pub river_area_km2: f64,
    /// River width at the smallest catchment and how it grows: `width = min + k·√(km²)`.
    pub river_width_min_m: f64,
    pub river_width_per_sqrt_km2: f64,
    pub river_width_max_m: f64,
    /// Depth of the water in the middle of a river, per metre of width (at least 1 m).
    pub river_depth_per_width: f64,
    /// Banks slope down to the water over this many river widths (at least 12 m).
    pub bank_widths: f64,
    /// Hollows at least this deep and this large hold a lake.
    pub lake_min_depth_m: f64,
    pub lake_min_area_km2: f64,
    /// Climate is sampled without features smaller than this.
    pub climate_feature_m: f64,
    /// Moisture added at the water's edge, fading over `water_moisture_reach_m`.
    pub water_moisture: f64,
    pub water_moisture_reach_m: f64,
    /// How deep a lake's outflow has cut into the rim: its level lies this far below the
    /// spill height.
    pub outlet_cut_m: f64,
    /// Moisture near water rises at most to this (dry land gets green banks; wet biomes
    /// stay as they are).
    pub water_moisture_cap: f64,
    /// Smoothing passes over river courses.
    pub smoothing: u32,
}

impl Default for RegionParams {
    fn default() -> Self {
        Self {
            drainage_cells: 512,
            river_area_km2: 10.0,
            river_width_min_m: 10.0,
            river_width_per_sqrt_km2: 4.0,
            river_width_max_m: 90.0,
            river_depth_per_width: 0.06,
            bank_widths: 1.2,
            lake_min_depth_m: 10.0,
            lake_min_area_km2: 2.0,
            climate_feature_m: 3000.0,
            water_moisture: 0.25,
            water_moisture_reach_m: 1200.0,
            smoothing: 3,
            outlet_cut_m: 12.0,
            water_moisture_cap: 0.55,
        }
    }
}

/// A point on a river's course (region metres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiverPoint {
    pub at: DVec2,
    /// Height of the water surface.
    pub level: f64,
    pub width: f64,
    /// Catchment above this point (square kilometres).
    pub area_km2: f64,
}

/// One river from its source (or where it enters) to its mouth (or where it leaves), or to
/// where it joins a larger one.
#[derive(Clone, Debug, PartialEq)]
pub struct River {
    pub points: Vec<RiverPoint>,
}

pub struct Region {
    /// Nodes per side.
    pub nodes: usize,
    pub cell_m: f64,
    /// Where region (0, 0) lies in the terrain's world.
    pub origin: DVec2,
    pub height: Vec<f32>,
    /// Water surface per node; water where it is above the ground.
    pub water: Vec<f32>,
    pub temperature_c: Vec<f32>,
    pub moisture: Vec<f32>,
    pub biome: Vec<u8>,
    /// Raw woods noise (see [`crate::Biome::woods_density`]).
    pub woods: Vec<f32>,
    pub rivers: Vec<River>,
    pub terrain: Terrain,
}

/// Height key for the flood queue: lowest first, ties by index (deterministic).
#[derive(PartialEq)]
struct Lowest(f32, u32);

impl Eq for Lowest {}

impl Ord for Lowest {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

impl PartialOrd for Lowest {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

const NEIGHBOURS: [(i64, i64); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (-1, 1),
    (1, -1),
    (-1, -1),
];

/// The coarse grid water is worked out on.
struct Drainage {
    n: usize,
    cell: f64,
    /// Region coordinates of cell (0, 0)'s centre.
    start: DVec2,
    /// Ground with hollows filled to their spill height.
    /// The ground as sampled.
    ground: Vec<f32>,
    /// The cell each one drains to (itself for outlets).
    to: Vec<u32>,
    /// Catchment in square kilometres.
    area: Vec<f32>,
    /// Lake surface for lake cells.
    lake: Vec<Option<f32>>,
    sea: Vec<bool>,
}

impl Drainage {
    fn centre(&self, k: usize) -> DVec2 {
        self.start + DVec2::new((k % self.n) as f64, (k / self.n) as f64) * self.cell
    }

    /// The cell holding a region point, if inside the grid.
    fn cell_at(&self, p: DVec2) -> Option<usize> {
        let q = ((p - self.start) / self.cell).round();
        let n = self.n as f64;
        (q.x >= 0.0 && q.y >= 0.0 && q.x < n && q.y < n)
            .then(|| q.y as usize * self.n + q.x as usize)
    }

    fn new(terrain: &Terrain, origin: DVec2, size: f64, params: &RegionParams) -> Self {
        let n = params.drainage_cells.max(16);
        let cell = 2.0 * size / n as f64;
        let start = DVec2::splat(-size / 2.0 + cell / 2.0);
        let sea_level = terrain.data().terrain.sea_level_m as f32;
        let mut ground = vec![0.0f32; n * n];
        par_rows(&mut ground, n, |k| {
            let p = origin + start + DVec2::new((k % n) as f64, (k / n) as f64) * cell;
            terrain.height_detail(DVec3::new(p.x, p.y, 0.0), None, cell * 0.5) as f32
        });
        // Sea: below sea level and joined to the edge (inland basins below it are hollows).
        let mut sea = vec![false; n * n];
        let mut stack: Vec<usize> = (0..n * n)
            .filter(|k| {
                let (i, j) = (k % n, k / n);
                (i == 0 || j == 0 || i == n - 1 || j == n - 1) && ground[*k] < sea_level
            })
            .collect();
        for k in &stack {
            sea[*k] = true;
        }
        while let Some(k) = stack.pop() {
            let (i, j) = ((k % n) as i64, (k / n) as i64);
            for (di, dj) in NEIGHBOURS {
                let (a, b) = (i + di, j + dj);
                if a < 0 || b < 0 || a >= n as i64 || b >= n as i64 {
                    continue;
                }
                let m = b as usize * n + a as usize;
                if !sea[m] && ground[m] < sea_level {
                    sea[m] = true;
                    stack.push(m);
                }
            }
        }

        // Priority-flood from the edges and the sea.
        let mut filled = ground.clone();
        let mut to: Vec<u32> = (0..(n * n) as u32).collect();
        let mut closed = vec![false; n * n];
        let mut queue = BinaryHeap::new();
        let mut order = Vec::with_capacity(n * n);
        for k in 0..n * n {
            let (i, j) = (k % n, k / n);
            if sea[k] || i == 0 || j == 0 || i == n - 1 || j == n - 1 {
                closed[k] = true;
                queue.push(Lowest(filled[k], k as u32));
            }
        }
        while let Some(Lowest(h, k)) = queue.pop() {
            let k = k as usize;
            order.push(k);
            let (i, j) = ((k % n) as i64, (k / n) as i64);
            for (di, dj) in NEIGHBOURS {
                let (a, b) = (i + di, j + dj);
                if a < 0 || b < 0 || a >= n as i64 || b >= n as i64 {
                    continue;
                }
                let m = b as usize * n + a as usize;
                if closed[m] {
                    continue;
                }
                closed[m] = true;
                // A tiny rise keeps water flowing across filled hollows.
                filled[m] = filled[m].max(h + 1e-4);
                to[m] = k as u32;
                queue.push(Lowest(filled[m], m as u32));
            }
        }

        // Rain summed downstream (every cell gets the same rain).
        let cell_km2 = (cell * cell / 1.0e6) as f32;
        let mut area = vec![cell_km2; n * n];
        for &k in order.iter().rev() {
            let t = to[k] as usize;
            if t != k {
                area[t] += area[k];
            }
        }

        // Lakes: connected hollow cells, deep and large enough.
        let mut lake = vec![None; n * n];
        let mut seen = vec![false; n * n];
        let min_cells = (params.lake_min_area_km2 / (cell * cell / 1.0e6)).ceil() as usize;
        for s in 0..n * n {
            if seen[s] || sea[s] || filled[s] - ground[s] < 0.05 {
                continue;
            }
            // One hollow: neighbouring cells filled above their ground.
            let mut members = vec![s];
            seen[s] = true;
            let mut at = 0;
            while at < members.len() {
                let k = members[at];
                at += 1;
                let (i, j) = ((k % n) as i64, (k / n) as i64);
                for (di, dj) in NEIGHBOURS {
                    let (a, b) = (i + di, j + dj);
                    if a < 0 || b < 0 || a >= n as i64 || b >= n as i64 {
                        continue;
                    }
                    let m = b as usize * n + a as usize;
                    if !seen[m] && !sea[m] && filled[m] - ground[m] >= 0.05 {
                        seen[m] = true;
                        members.push(m);
                    }
                }
            }
            let deepest = members
                .iter()
                .map(|k| filled[*k] - ground[*k])
                .fold(0.0f32, f32::max);
            if members.len() >= min_cells && deepest as f64 >= params.lake_min_depth_m {
                // Level: the spill height (the highest fill of the hollow).
                // Level: the spill height, less what the outflow has cut into the rim.
                let spill = members.iter().map(|k| filled[*k]).fold(f32::MIN, f32::max);
                let level = spill - params.outlet_cut_m as f32;
                for k in members {
                    if ground[k] < level {
                        lake[k] = Some(level);
                    }
                }
            }
        }
        Self {
            n,
            cell,
            start,
            ground,
            to,
            area,
            lake,
            sea,
        }
    }

    fn is_river(&self, k: usize, params: &RegionParams) -> bool {
        !self.sea[k] && self.lake[k].is_none() && self.area[k] as f64 >= params.river_area_km2
    }

    #[allow(clippy::needless_range_loop)]
    /// River courses: from each river cell no river flows into, downstream until the sea, a
    /// lake, the edge or a river already traced.
    fn rivers(&self, params: &RegionParams) -> Vec<River> {
        let n = self.n;
        let mut has_upstream = vec![false; n * n];
        for k in 0..n * n {
            let t = self.to[k] as usize;
            if t != k && self.is_river(k, params) {
                has_upstream[t] = true;
            }
        }
        let mut traced = vec![false; n * n];
        let mut out = Vec::new();
        for s in 0..n * n {
            if !self.is_river(s, params) || has_upstream[s] {
                continue;
            }
            let mut cells = Vec::new();
            let mut k = s;
            loop {
                cells.push(k);
                let t = self.to[k] as usize;
                if traced[k] || t == k || !self.is_river(t, params) {
                    // Into the sea, a lake or a river traced before: end there (the
                    // receiving cell is the mouth).
                    if t != k && !traced[k] {
                        cells.push(t);
                    }
                    break;
                }
                traced[k] = true;
                k = t;
            }
            if cells.len() < 3 {
                continue;
            }
            out.push(self.course(&cells, params));
        }
        out
    }

    /// The smoothed course along cells, with levels that never rise downstream.
    fn course(&self, cells: &[usize], params: &RegionParams) -> River {
        let mut pts: Vec<(DVec2, f64)> = cells
            .iter()
            .map(|k| (self.centre(*k), self.area[*k] as f64))
            .collect();
        // Chaikin corner cutting: the grid's steps become curves; ends stay.
        for _ in 0..params.smoothing {
            let mut next = vec![pts[0]];
            for w in pts.windows(2) {
                let (a, b) = (w[0], w[1]);
                next.push((a.0 * 0.75 + b.0 * 0.25, a.1 * 0.75 + b.1 * 0.25));
                next.push((a.0 * 0.25 + b.0 * 0.75, a.1 * 0.25 + b.1 * 0.75));
            }
            next.push(*pts.last().expect("course has points"));
            pts = next;
        }
        let pts = meander(&pts, cells[0] as u64, params);
        let mut level = f64::MAX;
        let points = pts
            .into_iter()
            .map(|(at, area)| {
                // The surface follows the real ground (not the filled one): through a shallow
                // hollow it stays low and cuts through the rim downstream, as rivers do.
                let ground = self.sample(&self.ground, at);
                level = level.min(ground - 0.6);
                let width = river_width(area, params);
                RiverPoint {
                    at,
                    level,
                    width,
                    area_km2: area,
                }
            })
            .collect();
        River { points }
    }

    /// Filled ground between cell centres (bilinear).
    fn sample(&self, grid: &[f32], p: DVec2) -> f64 {
        let q = (p - self.start) / self.cell;
        let max = (self.n - 1) as f64;
        let (x, y) = (q.x.clamp(0.0, max), q.y.clamp(0.0, max));
        let (i, j) = (
            (x.floor() as usize).min(self.n - 2),
            (y.floor() as usize).min(self.n - 2),
        );
        let (tx, ty) = (x - i as f64, y - j as f64);
        let f = |a: usize, b: usize| grid[b * self.n + a] as f64;
        let s = f(i, j) * (1.0 - tx) + f(i + 1, j) * tx;
        let nn = f(i, j + 1) * (1.0 - tx) + f(i + 1, j + 1) * tx;
        s * (1.0 - ty) + nn * ty
    }

    #[allow(clippy::needless_range_loop)]
    /// Distance (metres) from each cell to the nearest river or lake cell (chamfer).
    fn water_distance(&self, params: &RegionParams) -> Vec<f32> {
        let n = self.n;
        let mut d = vec![f32::MAX; n * n];
        for k in 0..n * n {
            if self.lake[k].is_some() || self.is_river(k, params) {
                d[k] = 0.0;
            }
        }
        let (a, b) = (
            self.cell as f32,
            self.cell as f32 * std::f32::consts::SQRT_2,
        );
        for pass in 0..2 {
            let indices: Box<dyn Iterator<Item = usize>> = if pass == 0 {
                Box::new(0..n * n)
            } else {
                Box::new((0..n * n).rev())
            };
            for k in indices {
                let (i, j) = ((k % n) as i64, (k / n) as i64);
                let dir: i64 = if pass == 0 { -1 } else { 1 };
                for (di, dj, w) in [(dir, 0, a), (0, dir, a), (dir, dir, b), (-dir, dir, b)] {
                    let (x, y) = (i + di, j + dj);
                    if x < 0 || y < 0 || x >= n as i64 || y >= n as i64 {
                        continue;
                    }
                    let m = y as usize * n + x as usize;
                    if d[m] + w < d[k] {
                        d[k] = d[m] + w;
                    }
                }
            }
        }
        d
    }
}

/// Width of a river carrying the water of `area` square kilometres.
fn river_width(area: f64, params: &RegionParams) -> f64 {
    (params.river_width_min_m
        + params.river_width_per_sqrt_km2 * (area - params.river_area_km2).max(0.0).sqrt())
    .min(params.river_width_max_m)
}

/// A smoothed course resampled every few metres and swung from side to side: meanders
/// about twelve river widths long and two to three wide (as real ones), two waves mixed
/// with seeded phases, fading out at both ends so mouths and junctions stay in place.
fn meander(pts: &[(DVec2, f64)], seed: u64, params: &RegionParams) -> Vec<(DVec2, f64)> {
    const STEP: f64 = 12.0;
    // Resample by arc length.
    let mut even = vec![pts[0]];
    let mut carry = 0.0;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = a.0.distance(b.0);
        let mut s = STEP - carry;
        while s < len {
            let t = s / len;
            even.push((a.0.lerp(b.0, t), a.1 + (b.1 - a.1) * t));
            s += STEP;
        }
        carry = len - (s - STEP);
    }
    even.push(*pts.last().expect("course has points"));
    if even.len() < 4 {
        return even;
    }
    let mut rng = basics_rng::Rng::derive(seed, &[0x3EA1]);
    let (p1, p2) = (
        rng.range(0.0, std::f64::consts::TAU),
        rng.range(0.0, std::f64::consts::TAU),
    );
    let total = (even.len() - 1) as f64 * STEP;
    let fade = |s: f64| {
        let edge = (s.min(total - s) / 250.0).clamp(0.0, 1.0);
        edge * edge * (3.0 - 2.0 * edge)
    };
    let mut phase = 0.0;
    let mut out = Vec::with_capacity(even.len());
    for i in 0..even.len() {
        let (at, area) = even[i];
        let width = river_width(area, params);
        let wavelength = (width * 12.0).clamp(220.0, 1400.0);
        let amplitude = (width * 2.5).clamp(18.0, 220.0);
        phase += std::f64::consts::TAU * STEP / wavelength;
        let prev = even[i.saturating_sub(1)].0;
        let next = even[(i + 1).min(even.len() - 1)].0;
        let dir = (next - prev).normalize_or_zero();
        let normal = DVec2::new(-dir.y, dir.x);
        let swing = (phase + p1).sin() + 0.45 * (phase * 2.3 + p2).sin();
        out.push((
            at + normal * swing * amplitude / 1.45 * fade(i as f64 * STEP),
            area,
        ));
    }
    out
}

/// Fills `values` (rows of `n`) by `f(index)`, rows spread over threads.
fn par_rows<T: Send>(values: &mut [T], n: usize, f: impl Fn(usize) -> T + Sync) {
    let threads = std::thread::available_parallelism().map_or(4, |t| t.get());
    let rows = (values.len() / n).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (part, chunk) in values.chunks_mut(rows * n).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (k, v) in chunk.iter_mut().enumerate() {
                    *v = f(part * rows * n + k);
                }
            });
        }
    });
}

/// River pieces sorted into buckets for nearest-piece queries.
struct Pieces {
    bucket_m: f64,
    side: usize,
    /// (river, point index) of each piece's first point, per bucket.
    buckets: Vec<Vec<(u32, u32)>>,
    reach: f64,
}

impl Pieces {
    fn new(rivers: &[River], size: f64, params: &RegionParams) -> Self {
        let widest = rivers
            .iter()
            .flat_map(|r| r.points.iter().map(|p| p.width))
            .fold(0.0, f64::max);
        let reach = widest * (0.5 + params.bank_widths) + 12.0;
        let bucket_m = 128.0f64.max(reach);
        let side = (size / bucket_m).ceil() as usize + 1;
        let mut buckets = vec![Vec::new(); side * side];
        for (ri, r) in rivers.iter().enumerate() {
            for (pi, w) in r.points.windows(2).enumerate() {
                let lo = w[0].at.min(w[1].at) - DVec2::splat(reach);
                let hi = w[0].at.max(w[1].at) + DVec2::splat(reach);
                let (i0, j0) = ((lo.x / bucket_m).floor(), (lo.y / bucket_m).floor());
                let (i1, j1) = ((hi.x / bucket_m).floor(), (hi.y / bucket_m).floor());
                for j in (j0.max(0.0) as usize)..=(j1.max(-1.0) as usize).min(side - 1) {
                    for i in (i0.max(0.0) as usize)..=(i1.max(-1.0) as usize).min(side - 1) {
                        if j1 >= 0.0 && i1 >= 0.0 {
                            buckets[j * side + i].push((ri as u32, pi as u32));
                        }
                    }
                }
            }
        }
        Self {
            bucket_m,
            side,
            buckets,
            reach,
        }
    }

    /// The nearest river piece to `p`: (distance, water level, width there).
    fn nearest(&self, rivers: &[River], p: DVec2) -> Option<(f64, f64, f64)> {
        let (i, j) = ((p.x / self.bucket_m).floor(), (p.y / self.bucket_m).floor());
        if i < 0.0 || j < 0.0 || i as usize >= self.side || j as usize >= self.side {
            return None;
        }
        let mut best: Option<(f64, f64, f64)> = None;
        for &(ri, pi) in &self.buckets[j as usize * self.side + i as usize] {
            let pts = &rivers[ri as usize].points;
            let (a, b) = (pts[pi as usize], pts[pi as usize + 1]);
            let ab = b.at - a.at;
            let t = ((p - a.at).dot(ab) / ab.length_squared().max(1e-9)).clamp(0.0, 1.0);
            let d = (a.at + ab * t).distance(p);
            let width = a.width + (b.width - a.width) * t;
            // Compare by distance relative to the river's half width: a wide river wins
            // over a brook next to it.
            let score = d - width / 2.0;
            if d < self.reach && best.is_none_or(|(bd, _, bw)| score < bd - bw / 2.0) {
                best = Some((d, a.level + (b.level - a.level) * t, width));
            }
        }
        best
    }
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Region {
    /// A region of `size` metres square with nodes every `cell_m` metres, whose (0, 0) lies
    /// at `origin` of the terrain made from `seed` and `data` (its noise rivers are left out).
    pub fn generate(
        seed: u64,
        mut data: WorldgenData,
        origin: DVec2,
        size: f64,
        cell_m: f64,
        params: &RegionParams,
    ) -> Self {
        data.terrain.rivers.enabled = false;
        data.terrain.brooks.enabled = false;
        let terrain = Terrain::new(seed, data);
        let nodes = (size / cell_m).round().max(1.0) as usize + 1;
        let drainage = Drainage::new(&terrain, origin, size, params);
        let rivers = drainage.rivers(params);
        let pieces = Pieces::new(&rivers, size, params);
        let distance = drainage.water_distance(params);
        let sea_level = terrain.data().terrain.sea_level_m;

        // Climate per drainage cell, without small patches.
        let dn = drainage.n;
        let mut climate = vec![(0.0f32, 0.0f32, 0.0f32); dn * dn];
        par_rows(&mut climate, dn, |k| {
            let p = origin + drainage.centre(k);
            let c =
                terrain.column_detail(DVec3::new(p.x, p.y, 0.0), None, params.climate_feature_m);
            // Wetter near water, the reach wandering with the woods noise (no even rings).
            let reach =
                params.water_moisture_reach_m * (0.5 + (c.woods * 0.5 + 0.5).clamp(0.0, 1.0));
            let wet = params.water_moisture * (-(distance[k] as f64) / reach).exp();
            (
                c.temperature_c as f32,
                if c.moisture < params.water_moisture_cap {
                    (c.moisture + wet).min(params.water_moisture_cap) as f32
                } else {
                    c.moisture as f32
                },
                c.height as f32,
            )
        });

        let count = nodes * nodes;
        // (height, water, temperature, moisture, biome, woods) per node.
        let mut cells = vec![(0.0f32, 0.0f32, 0.0f32, 0.0f32, 0u8, 0.0f32); count];
        par_rows(&mut cells, nodes, |k| {
            let local = DVec2::new((k % nodes) as f64, (k / nodes) as f64) * cell_m;
            let p = origin + local;
            let c = terrain.column(DVec3::new(p.x, p.y, 0.0), None);
            let mut ground = c.height;
            let mut water = if ground < sea_level {
                sea_level
            } else {
                f64::MIN
            };
            // Lakes: the level of the hollow this node lies in or next to.
            if let Some(cell) = drainage.cell_at(local) {
                let (ci, cj) = ((cell % dn) as i64, (cell / dn) as i64);
                for (di, dj) in [(0, 0)].into_iter().chain(NEIGHBOURS) {
                    let (a, b) = (ci + di, cj + dj);
                    if a < 0 || b < 0 || a >= dn as i64 || b >= dn as i64 {
                        continue;
                    }
                    if let Some(level) = drainage.lake[b as usize * dn + a as usize]
                        && ground < level as f64
                    {
                        water = water.max(level as f64);
                    }
                }
            }
            // Rivers: a bed under the water, banks sloping down to it.
            if let Some((d, level, width)) = pieces.nearest(&rivers, local) {
                let half = width / 2.0;
                let bank = (width * params.bank_widths).max(12.0);
                if d < half {
                    let depth = (width * params.river_depth_per_width).max(1.0);
                    let across = d / half;
                    ground = ground.min(level - depth * (1.0 - across * across) - 0.2);
                    water = water.max(level);
                } else if d < half + bank && ground > level {
                    let t = smoothstep(0.0, 1.0, (d - half) / bank);
                    ground = level + 0.3 + (ground - level - 0.3) * t;
                }
            }
            // Climate from the drainage cells around (bilinear), corrected to this height.
            let q = ((local - drainage.start) / drainage.cell)
                .clamp(DVec2::ZERO, DVec2::splat((dn - 1) as f64));
            let (i, j) = ((q.x as usize).min(dn - 2), (q.y as usize).min(dn - 2));
            let (tx, ty) = ((q.x - i as f64) as f32, (q.y - j as f64) as f32);
            let at = |a: usize, b: usize| climate[b * dn + a];
            let mix = |f: &dyn Fn((f32, f32, f32)) -> f32| {
                let s = f(at(i, j)) * (1.0 - tx) + f(at(i + 1, j)) * tx;
                let nn = f(at(i, j + 1)) * (1.0 - tx) + f(at(i + 1, j + 1)) * tx;
                s * (1.0 - ty) + nn * ty
            };
            // (From the coarse view only: following every bump would speckle the biomes.)
            let temperature = mix(&|c| c.0) as f64;
            let moisture = mix(&|c| c.1) as f64;
            let biome = terrain.data().biomes.select(temperature, moisture, ground) as u8;
            let water = if water == f64::MIN {
                ground.min(sea_level)
            } else {
                water
            };
            (
                ground as f32,
                water as f32,
                temperature as f32,
                moisture as f32,
                biome,
                c.woods as f32,
            )
        });
        let mut region = Self {
            nodes,
            cell_m,
            origin,
            height: Vec::with_capacity(count),
            water: Vec::with_capacity(count),
            temperature_c: Vec::with_capacity(count),
            moisture: Vec::with_capacity(count),
            biome: Vec::with_capacity(count),
            woods: Vec::with_capacity(count),
            rivers,
            terrain,
        };
        for (h, w, t, m, b, wo) in cells {
            region.height.push(h);
            region.water.push(w);
            region.temperature_c.push(t);
            region.moisture.push(m);
            region.biome.push(b);
            region.woods.push(wo);
        }
        region
    }

    pub fn index(&self, i: usize, j: usize) -> usize {
        j * self.nodes + i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(seed: u64) -> Region {
        let data = WorldgenData::embedded("earth").unwrap();
        let params = RegionParams {
            drainage_cells: 256,
            ..RegionParams::default()
        };
        Region::generate(
            seed,
            data,
            DVec2::new(12_000.0, -40_000.0),
            8192.0,
            16.0,
            &params,
        )
    }

    #[test]
    fn same_seed_same_region() {
        let (a, b) = (region(3), region(3));
        assert_eq!(a.height, b.height);
        assert_eq!(a.water, b.water);
        assert_eq!(a.rivers, b.rivers);
    }

    #[test]
    fn rivers_run_downhill_and_widen() {
        let mut found = 0;
        for seed in [1, 2, 3] {
            let r = region(seed);
            for river in &r.rivers {
                found += 1;
                for w in river.points.windows(2) {
                    assert!(w[1].level <= w[0].level + 1e-9, "river rises");
                    assert!(w[1].width >= w[0].width - 1e-9, "river narrows");
                }
            }
        }
        assert!(found > 0, "no rivers in three regions");
    }

    #[test]
    fn river_middles_hold_water() {
        let r = region(2);
        let mut checked = 0;
        for river in &r.rivers {
            for p in river.points.iter().step_by(7) {
                let (i, j) = ((p.at.x / r.cell_m).round(), (p.at.y / r.cell_m).round());
                if i < 0.0 || j < 0.0 || i as usize >= r.nodes || j as usize >= r.nodes {
                    continue;
                }
                let k = r.index(i as usize, j as usize);
                let node = DVec2::new(i, j) * r.cell_m;
                if node.distance(p.at) < p.width / 2.0 - 1.0 {
                    assert!(r.water[k] > r.height[k], "dry river at {:?}: {p:?}", p.at);
                    checked += 1;
                }
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn land_near_water_is_wetter() {
        let r = region(1);
        let (mut near, mut far) = ((0.0, 0), (0.0, 0));
        for k in 0..r.height.len() {
            let wet = r.water[k] > r.height[k];
            let m = r.moisture[k] as f64;
            if wet {
                near = (near.0 + m, near.1 + 1);
            } else {
                far = (far.0 + m, far.1 + 1);
            }
        }
        if near.1 > 0 {
            assert!(near.0 / near.1 as f64 >= far.0 / far.1 as f64);
        }
    }
}
