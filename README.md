# world-gen

Deterministic world generation in Rust, without voxels and without an engine: height, water, climate and biomes, flat or on a planet, at
any level of detail. The same seed gives the same world on every platform.

- `Terrain`: endless land or a whole planet, from a seed and the settings in `data/`.
- `Region`: a bounded area with real drainage: rivers that flow downhill, lakes, a sea at the edge.
- `Earth`: the real Earth from an atlas file. The atlas is not part of this repository.

Building it needs [rust-basics](https://github.com/felsspat/rust-basics) in a folder beside this one.

## Licence

MIT or Apache 2.0, as you like (`LICENSE-MIT`, `LICENSE-APACHE`).
