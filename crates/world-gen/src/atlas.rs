//! The world atlas: coarse real-world data (heights, land and sea, lakes, large rivers,
//! cities) that [`crate::earth`] refines with seeded detail into the real Earth. Built once
//! from free source data by the `voxel-atlas` tool (voxel-engine `tools/build-atlas.sh`); nothing
//! never downloads anything. The file format is the one of the train game's atlas, so the
//! same files serve both.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use glam::DVec3;
use serde::{Deserialize, Serialize};

/// Mean Earth radius in metres; atlas distances and heights are real metres on it.
pub const EARTH_RADIUS: f64 = 6_371_000.0;

/// Grid value meaning "no data".
pub const NO_DATA: i16 = i16::MIN;

/// Latitude and longitude in degrees (north and east positive).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }

    /// The latitude and longitude of a direction in planet axes (z to the north pole,
    /// longitude counter-clockwise from +x, as everywhere in the engine).
    pub fn of_dir(dir: DVec3) -> Self {
        let d = dir.normalize_or_zero();
        Self {
            lat: basics_math::asin(d.z).to_degrees(),
            lon: basics_math::atan2(d.y, d.x).to_degrees(),
        }
    }

    /// The unit direction in planet axes (inverse of [`Self::of_dir`]).
    pub fn dir(self) -> DVec3 {
        let (lat, lon) = (self.lat.to_radians(), self.lon.to_radians());
        let (cos_lat, sin_lat) = (basics_math::cos(lat), basics_math::sin(lat));
        DVec3::new(
            cos_lat * basics_math::cos(lon),
            cos_lat * basics_math::sin(lon),
            sin_lat,
        )
    }

    /// Great-circle distance in real metres.
    pub fn distance(self, other: LatLon) -> f64 {
        let (p1, p2) = (self.lat.to_radians(), other.lat.to_radians());
        let dp = p2 - p1;
        let dl = (other.lon - self.lon).to_radians();
        let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
        2.0 * EARTH_RADIUS * a.sqrt().asin()
    }
}

/// Values on a regular latitude/longitude grid. Node (row, col) lies at
/// `lat_north - row * step`, `lon_west + col * step`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeoGrid<T> {
    pub lat_north: f64,
    pub lon_west: f64,
    /// Node spacing in degrees.
    pub step: f64,
    pub width: usize,
    pub height: usize,
    /// Row-major, north row first.
    pub values: Vec<T>,
}

/// Something stored in a grid that can be interpolated as a number.
pub trait GridValue: Copy {
    fn to_f64(self) -> Option<f64>;
}

impl GridValue for i16 {
    fn to_f64(self) -> Option<f64> {
        (self != NO_DATA).then_some(self as f64)
    }
}

impl GridValue for u8 {
    fn to_f64(self) -> Option<f64> {
        Some(self as f64 / 255.0)
    }
}

impl<T: GridValue> GeoGrid<T> {
    /// Whether the grid spans all longitudes (then it wraps around east-west).
    fn wraps(&self) -> bool {
        self.width as f64 * self.step >= 360.0 - 1e-9
    }

    fn node(&self, row: i64, col: i64) -> Option<f64> {
        let row = row.clamp(0, self.height as i64 - 1) as usize;
        let col = if self.wraps() {
            col.rem_euclid(self.width as i64) as usize
        } else {
            col.clamp(0, self.width as i64 - 1) as usize
        };
        self.values[row * self.width + col].to_f64()
    }

    /// Whether `p` lies inside the grid.
    pub fn covers(&self, p: LatLon) -> bool {
        let row = (self.lat_north - p.lat) / self.step;
        let col = (wrap_lon(p.lon - self.lon_west)) / self.step;
        row >= 0.0
            && row <= (self.height - 1) as f64
            && (self.wraps() || col <= (self.width - 1) as f64)
    }

    /// Smooth (Catmull-Rom) interpolation; `None` outside the grid or next to missing data.
    pub fn sample(&self, p: LatLon) -> Option<f64> {
        if !self.covers(p) {
            return None;
        }
        let fr = (self.lat_north - p.lat) / self.step;
        let fc = wrap_lon(p.lon - self.lon_west) / self.step;
        let (r0, c0) = (fr.floor() as i64, fc.floor() as i64);
        let (tr, tc) = (fr - r0 as f64, fc - c0 as f64);
        let mut rows = [0.0; 4];
        for (i, row) in rows.iter_mut().enumerate() {
            let r = r0 - 1 + i as i64;
            let mut cols = [0.0; 4];
            for (j, v) in cols.iter_mut().enumerate() {
                *v = self.node(r, c0 - 1 + j as i64)?;
            }
            *row = catmull_rom(cols, tc);
        }
        Some(catmull_rom(rows, tr))
    }
}

/// Longitude difference folded into 0..360.
fn wrap_lon(d: f64) -> f64 {
    d.rem_euclid(360.0)
}

fn catmull_rom(v: [f64; 4], t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * (2.0 * v[1]
        + (v[2] - v[0]) * t
        + (2.0 * v[0] - 5.0 * v[1] + 4.0 * v[2] - v[3]) * t2
        + (3.0 * v[1] - v[0] - 3.0 * v[2] + v[3]) * t3)
}

/// A large river as a line, listed from the source to the mouth.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AtlasRiver {
    pub name: Option<String>,
    pub points: Vec<LatLon>,
    /// Typical width of the water in real metres.
    pub width_m: f64,
    /// Water surface in real metres at each point, never rising downstream. Computed once
    /// from the heights with [`crate::earth::compute_river_levels`]; empty until then.
    pub levels_m: Vec<f64>,
}

/// A lake: its share of each node of a small grid around it, and its water surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AtlasLake {
    pub name: Option<String>,
    pub share: GeoGrid<u8>,
    /// Water surface in real metres.
    pub level_m: f64,
}

/// A city with its population over time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AtlasCity {
    pub name: String,
    pub location: LatLon,
    /// (year, inhabitants), sorted by year.
    pub population: Vec<(i32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Atlas {
    /// Version of the atlas data: worlds depend on it.
    pub version: String,
    /// Heights in real metres (negative = sea floor). Several grids may be given; the
    /// finest one covering a point is used.
    pub elevation: Vec<GeoGrid<i16>>,
    /// Land share 0..1 per node (from coastline data). Without it, land is where the
    /// height is above sea level.
    pub land: Option<GeoGrid<u8>>,
    pub lakes: Vec<AtlasLake>,
    pub rivers: Vec<AtlasRiver>,
    pub cities: Vec<AtlasCity>,
    /// Where the data comes from, with licences; games show it.
    pub sources: Vec<String>,
}

impl Atlas {
    /// Lowland beside the river of the [`Self::test_island`].
    pub const TEST_ISLAND_HOME: LatLon = LatLon::new(49.95, 8.05);

    /// Coarse height in real metres at `p` from the finest grid covering it.
    pub fn elevation_at(&self, p: LatLon) -> Option<f64> {
        let mut best: Option<(f64, f64)> = None;
        for g in &self.elevation {
            if best.is_some_and(|(step, _)| step <= g.step) {
                continue;
            }
            if let Some(h) = g.sample(p) {
                best = Some((g.step, h));
            }
        }
        best.map(|(_, h)| h)
    }

    /// Land share 0..1 at `p`, if the atlas has a land mask covering it.
    pub fn land_at(&self, p: LatLon) -> Option<f64> {
        self.land.as_ref().and_then(|g| g.sample(p))
    }

    /// The finest node spacing of the heights, degrees.
    pub fn finest_step(&self) -> f64 {
        self.elevation
            .iter()
            .map(|g| g.step)
            .fold(f64::INFINITY, f64::min)
    }

    /// A small made-up island (about 60 x 45 km around 50° N, 8° E) with a mountain, a
    /// river from the mountain to the sea, a lake and a town at the mouth. The rest of the
    /// planet is open sea. For tests and previews without the real atlas.
    pub fn test_island() -> Self {
        let (lat_north, lon_west, step) = (50.4, 7.4, 0.02);
        let (width, height) = (61, 41);
        let shape = |lat: f64, lon: f64| {
            // Ellipse around the centre, a little lopsided, with a mountain in the north-west.
            let dx = (lon - 8.0) / 0.42;
            let dy = (lat - 50.0) / 0.2;
            let r = (dx * dx + dy * dy).sqrt() + 0.12 * (3.0 * dx).sin() * dy;
            let island = 260.0 * (1.0 - r * r) - 60.0;
            let mx = (lon - 7.82) / 0.1;
            let my = (lat - 50.08) / 0.06;
            let mountain = 650.0 * (-(mx * mx + my * my)).exp();
            island.max(-120.0) + mountain * (r < 1.0) as u8 as f64
        };
        let mut elevation = Vec::with_capacity(width * height);
        let mut land = Vec::with_capacity(width * height);
        for row in 0..height {
            for col in 0..width {
                let lat = lat_north - row as f64 * step;
                let lon = lon_west + col as f64 * step;
                let h = shape(lat, lon);
                elevation.push(h.round() as i16);
                land.push(((h / 40.0 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        fn grid<T>(values: Vec<T>, width: usize, height: usize) -> GeoGrid<T> {
            GeoGrid {
                lat_north: 50.4,
                lon_west: 7.4,
                step: 0.02,
                width,
                height,
                values,
            }
        }
        // A lake on the plateau east of the river.
        let (lake_north, lake_west, lake_step) = (50.08, 8.10, 0.005);
        let (lake_w, lake_h) = (21, 13);
        let mut lake_share = Vec::with_capacity(lake_w * lake_h);
        for row in 0..lake_h {
            for col in 0..lake_w {
                let dy = (lake_north - row as f64 * lake_step - 50.05) / 0.02;
                let dx = (lake_west + col as f64 * lake_step - 8.15) / 0.035;
                let r = (dx * dx + dy * dy).sqrt();
                lake_share.push((((1.0 - r) * 3.0).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        let mut atlas = Self {
            version: "test-island-2".into(),
            elevation: vec![grid(elevation, width, height)],
            land: Some(grid(land, width, height)),
            lakes: vec![AtlasLake {
                name: Some("Test lake".into()),
                share: GeoGrid {
                    lat_north: lake_north,
                    lon_west: lake_west,
                    step: lake_step,
                    width: lake_w,
                    height: lake_h,
                    values: lake_share,
                },
                level_m: (shape(50.05, 8.15) - 3.0).round(),
            }],
            sources: vec!["Made-up test island".into()],
            rivers: vec![AtlasRiver {
                name: Some("Test river".into()),
                points: vec![
                    LatLon::new(50.06, 7.86),
                    LatLon::new(50.02, 7.93),
                    LatLon::new(49.99, 8.02),
                    LatLon::new(49.95, 8.12),
                    LatLon::new(49.90, 8.20),
                    LatLon::new(49.84, 8.25),
                ],
                width_m: 40.0,
                levels_m: Vec::new(),
            }],
            cities: vec![AtlasCity {
                name: "Test harbour".into(),
                location: LatLon::new(49.87, 8.22),
                population: vec![(1800, 4000), (1900, 25000)],
            }],
        };
        crate::earth::compute_river_levels(&mut atlas);
        atlas
    }
}

// --- File format -------------------------------------------------------------------------
// A short header, then the atlas (postcard) compressed with deflate. Grids are stored as
// differences along each row, which compresses far better than the heights themselves.

const MAGIC: &[u8; 8] = b"TSATLAS\0";
const FORMAT: u32 = 1;

/// The name under which [`load_shared`] finds the built-in [`Atlas::test_island`].
pub const TEST_ISLAND: &str = "test-island";

/// The real atlas from the engine root, for ignored tests run from a crate folder.
#[cfg(test)]
pub const DEFAULT_ATLAS_FOR_TESTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../voxel-engine/data/atlas/earth.atlas"
);

fn delta<T: Copy>(
    values: &mut [T],
    width: usize,
    encode: bool,
    sub: fn(T, T) -> T,
    add: fn(T, T) -> T,
) {
    for row in values.chunks_mut(width.max(1)) {
        if encode {
            for i in (1..row.len()).rev() {
                row[i] = sub(row[i], row[i - 1]);
            }
        } else {
            for i in 1..row.len() {
                row[i] = add(row[i], row[i - 1]);
            }
        }
    }
}

fn transform(atlas: &mut Atlas, encode: bool) {
    for g in &mut atlas.elevation {
        delta(
            &mut g.values,
            g.width,
            encode,
            i16::wrapping_sub,
            i16::wrapping_add,
        );
    }
    let grids = atlas
        .land
        .iter_mut()
        .chain(atlas.lakes.iter_mut().map(|l| &mut l.share));
    for g in grids {
        delta(
            &mut g.values,
            g.width,
            encode,
            u8::wrapping_sub,
            u8::wrapping_add,
        );
    }
}

/// Writes the atlas in the file format.
pub fn write_atlas(atlas: &Atlas, out: &mut impl Write) -> Result<(), String> {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    let mut a = atlas.clone();
    transform(&mut a, true);
    let bytes = postcard::to_allocvec(&a).map_err(|e| e.to_string())?;
    out.write_all(MAGIC).map_err(|e| e.to_string())?;
    out.write_all(&FORMAT.to_le_bytes())
        .map_err(|e| e.to_string())?;
    let mut z = DeflateEncoder::new(out, Compression::best());
    z.write_all(&bytes).map_err(|e| e.to_string())?;
    z.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// Reads an atlas file.
pub fn read_atlas(input: &mut impl Read) -> Result<Atlas, String> {
    let mut head = [0u8; 12];
    input
        .read_exact(&mut head)
        .map_err(|e| format!("header: {e}"))?;
    if &head[..8] != MAGIC {
        return Err("not an atlas file".into());
    }
    let format = u32::from_le_bytes(head[8..12].try_into().unwrap());
    if format != FORMAT {
        return Err(format!("atlas format {format}, expected {FORMAT}"));
    }
    let mut bytes = Vec::new();
    flate2::read::DeflateDecoder::new(input)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let mut atlas: Atlas = postcard::from_bytes(&bytes).map_err(|e| e.to_string())?;
    transform(&mut atlas, false);
    Ok(atlas)
}

/// Reads an atlas file from disk.
pub fn load_atlas(path: &Path) -> Result<Atlas, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    read_atlas(&mut std::io::BufReader::new(file)).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where a configured atlas path points: as given if absolute, else the first match in the
/// working directory and the folders above it, then in the folders above the executable
/// (the engine's root when Godot runs in `godot/` or a tool from `target/…`).
pub fn resolve_path(path: &str) -> PathBuf {
    let given = PathBuf::from(path);
    if given.is_absolute() {
        return given;
    }
    let cwd = std::env::current_dir().ok();
    let exe = std::env::current_exe().ok();
    let dirs = cwd
        .iter()
        .flat_map(|d| d.ancestors())
        .chain(exe.iter().flat_map(|e| e.ancestors().skip(1)));
    for dir in dirs {
        let candidate = dir.join(&given);
        if candidate.exists() {
            return candidate;
        }
    }
    given
}

/// The atlas at `path` (or [`TEST_ISLAND`]), read once per process and shared: the
/// server, the client's far views and tools all build generators from the same config.
pub fn load_shared(path: &str) -> Result<Arc<Atlas>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Atlas>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    // Held while reading, so threads asking at once read the file only once.
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = cache.get(path) {
        return Ok(a.clone());
    }
    let atlas = if path == TEST_ISLAND {
        Atlas::test_island()
    } else {
        let resolved = resolve_path(path);
        load_atlas(&resolved).map_err(|e| {
            format!("{e} (the atlas of the Earth is built with tools/build-atlas.sh)")
        })?
    };
    let atlas = Arc::new(atlas);
    cache.insert(path.to_string(), atlas.clone());
    Ok(atlas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_hits_nodes_and_interpolates_smoothly() {
        let g = GeoGrid {
            lat_north: 10.0,
            lon_west: 0.0,
            step: 1.0,
            width: 4,
            height: 4,
            values: (0..16).map(|i| (i % 4) as i16 * 10).collect::<Vec<i16>>(),
        };
        assert_eq!(g.sample(LatLon::new(9.0, 1.0)), Some(10.0));
        // Linear data stays linear with Catmull-Rom.
        let v = g.sample(LatLon::new(8.5, 1.5)).unwrap();
        assert!((v - 15.0).abs() < 1e-9);
        assert_eq!(g.sample(LatLon::new(11.0, 1.0)), None);
        assert_eq!(g.sample(LatLon::new(9.0, 5.0)), None);
    }

    #[test]
    fn global_grid_wraps_east_west() {
        let g = GeoGrid {
            lat_north: 90.0,
            lon_west: -180.0,
            step: 90.0,
            width: 4,
            height: 3,
            values: vec![1i16; 12],
        };
        assert_eq!(g.sample(LatLon::new(0.0, 179.0)), Some(1.0));
        assert_eq!(g.sample(LatLon::new(0.0, -200.0)), Some(1.0));
    }

    #[test]
    fn directions_and_coordinates_match_the_engine_axes() {
        // z is the north pole, longitude 90° E lies on +y.
        let n = LatLon::of_dir(DVec3::Z);
        assert!((n.lat - 90.0).abs() < 1e-9);
        let e = LatLon::of_dir(DVec3::Y);
        assert!(e.lat.abs() < 1e-9 && (e.lon - 90.0).abs() < 1e-9);
        let p = LatLon::new(52.5, 13.4);
        let back = LatLon::of_dir(p.dir() * 7.0);
        assert!((back.lat - p.lat).abs() < 1e-9 && (back.lon - p.lon).abs() < 1e-9);
    }

    #[test]
    fn test_island_has_land_and_sea() {
        let a = Atlas::test_island();
        assert!(a.elevation_at(LatLon::new(50.0, 8.0)).unwrap() > 100.0);
        assert!(a.elevation_at(LatLon::new(50.35, 7.45)).unwrap() < 0.0);
        assert!(a.land_at(LatLon::new(50.0, 8.0)).unwrap() > 0.99);
    }

    #[test]
    fn file_round_trip_and_foreign_files() {
        let atlas = Atlas::test_island();
        let mut bytes = Vec::new();
        write_atlas(&atlas, &mut bytes).unwrap();
        assert_eq!(read_atlas(&mut bytes.as_slice()).unwrap(), atlas);
        assert!(read_atlas(&mut b"not an atlas file".as_slice()).is_err());
    }

    #[test]
    fn shared_atlas_is_read_once() {
        let a = load_shared(TEST_ISLAND).unwrap();
        let b = load_shared(TEST_ISLAND).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert!(load_shared("no/such/file.atlas").is_err());
    }
}
