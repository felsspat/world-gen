# world-gen – Hinweise für Claude

Voxelfreie, deterministische Weltgenerierung für alle Spiele: Höhe, Wasser, Klima, Biome (flach oder Planet, jede
Detailstufe) und die echte Erde aus einem Atlas. Aus voxel-engine `voxel-worldgen` übernommen (terrain, atlas, earth,
cache) – am 3.12.2026 Bit für Bit gleich (96 000 Säulen verglichen). **Ziel: alle Projekte nutzen world-gen**
(Nutzer, 3.12.2026); Verbesserungen dürfen die Ergebnisse ändern, auch für voxel-engine – Bit-Gleichheit ist kein Ziel.
Der Golden-Test `heights_match_voxel_engine` meldet nur, dass sich Welten ändern: dann bewusst anpassen.
Kommunikation mit dem Nutzer auf Deutsch; Code, Kommentare, Bezeichner und Commit-Nachrichten auf Englisch.

## Arbeitsweise
- Vor jedem Commit `tools/check.sh`; erst bei `ALL OK` committen. Commit und Push nur auf Wunsch.
- Tests über `tools/test.sh`, nie `cargo test` direkt.
- Determinismus ist Pflicht; `noise` bleibt auf 0.9 (andere Versionen = andere Welten). Keine Sonderregeln für Seeds.
- Ergebnisse ändern sich nur bewusst: Golden-Werte anpassen und es dem Nutzer sagen (alle Spiele bekommen andere Welten).

## Aufbau
- `Terrain::new(seed, WorldgenData)`, `column(p, up)`, `column_detail(p, up, feature)`, `height`, `volcano_near`.
  `up = None`: flache Karte (x, y in Metern), sonst Richtung vom Planetenmittelpunkt.
- `WorldgenData::embedded(set)` aus `data/worldgen.json` + `data/biomes.json` (Sets `temperate`, `earth`).
  Die JSON-Dateien dürfen mehr enthalten (voxel-engine: Bäume, Jahreszeiten, Wetter, Unterwelt).
- `Biome` nennt Materialien und Bäume nur beim Namen; das Spiel ordnet sie Blöcken oder Texturen zu.
- Erde: `Earth::shared(path, radius)` + `Terrain::with_earth`; Atlas `../voxel-engine/data/atlas/earth.atlas`.

- `Region::generate(seed, data, origin, size, cell, &RegionParams)`: begrenztes Gebiet mit echter Entwässerung
  (Priority-Flood auf doppelt so großem Grobraster, Einzugsgebiet, Flüsse bergab mit Mäandern und wachsender Breite,
  Seen nur in tiefen/großen Senken mit eingeschnittenem Abfluss, Meer nur mit dem Rand verbunden, Klima grob und
  am Wasser feuchter). Schaltet die Rausch-Flüsse (`rivers.enabled`, `brooks.enabled`) ab.

## Noch offen
- voxel-engine braucht für seine endlose Welt eine gekachelte/hierarchische Variante der Region-Entwässerung.
- `streams.rs`, `season.rs`, `weather.rs` (Klima-Teil) aus voxel-worldgen holen, wenn ein Spiel sie braucht.
- `world-atlas`-Werkzeug (ersetzt `voxel-atlas` und `trainsim-atlas`).
- voxel-engine und train-game auf world-gen umstellen (nur auf Wunsch, je mit eigenem `check.sh`).
