# world-gen – Notes for Claude

Voxel-free, deterministic world generation for all games: height, water, climate, biomes (flat or planet, any
level of detail) and the real Earth from an atlas. Taken over from voxel-engine `voxel-worldgen` (terrain, atlas, earth,
cache) – bit-for-bit identical on 3.12.2026 (96 000 columns compared). **Goal: all projects use world-gen**
(user, 3.12.2026); improvements may change the results, also for voxel-engine – bit equality is not a goal.
The golden test `heights_match_voxel_engine` only reports that worlds change: then adjust it deliberately.
Communicate with the user in German; code, comments, identifiers and commit messages in English.

## Way of working
- Before every commit run `tools/check.sh`; commit only on `ALL OK`. Commit and push only on request.
- Run tests via `tools/test.sh`, never `cargo test` directly.
- Determinism is mandatory; `noise` stays at 0.9 (other versions = other worlds). No special rules for seeds.
- Results change only deliberately: adjust the golden values and tell the user (all games get different worlds).

## Structure
- `Terrain::new(seed, WorldgenData)`, `column(p, up)`, `column_detail(p, up, feature)`, `height`, `volcano_near`.
  `up = None`: flat map (x, y in metres), otherwise direction from the planet's centre.
- `WorldgenData::embedded(set)` from `data/worldgen.json` + `data/biomes.json` (sets `temperate`, `earth`).
  The JSON files may contain more (voxel-engine: trees, seasons, weather, underworld).
- `Biome` names materials and trees only by name; the game maps them to blocks or textures.
- Earth: `Earth::shared(path, radius)` + `Terrain::with_earth`; atlas `../voxel-engine/data/atlas/earth.atlas`.

- `Region::generate(seed, data, origin, size, cell, &RegionParams)`: bounded area with real drainage
  (priority flood on a coarse grid twice as large, catchment area, rivers flowing downhill with meanders and growing width,
  lakes only in deep/large depressions with an incised outflow, sea only connected to the edge, climate coarse and
  wetter near water). Switches off the noise rivers (`rivers.enabled`, `brooks.enabled`).

## Still open
- voxel-engine needs a tiled/hierarchical variant of the region drainage for its endless world.
- Fetch `streams.rs`, `season.rs`, `weather.rs` (climate part) from voxel-worldgen when a game needs them.
- `world-atlas` tool (replaces `voxel-atlas` and `trainsim-atlas`).
- Switch voxel-engine and train-game to world-gen (only on request, each with its own `check.sh`).
