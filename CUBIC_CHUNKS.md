# Horizon — Cubic Chunks Edition

Fork de **Horizon** (motor en Rust para Minecraft: Java Edition 26.3) con integración nativa de **Cubic Chunks 3D** inspirada en OpenCubicChunks.

## Novedades principales
- **Crate `crates/horizon-cubic`**: coordenadas 3D (`CubePos`), `XyzMap`, heightmap comprimido por segmentos (`ServerHeightMap` / `ClientHeightMap`), metadatos de iluminación 3D (`CubeLightData`) y guardado `region2d/` + `region3d/` con shadow-paging resistente a cortes.
- **Mundo Normal extendido (`-1024` a `+1024`)**: 2048 bloques de altura vertical con streaming 3D disperso y suelo de bedrock en `Y = -1024`, manteniendo el tamaño horizontal normal de Minecraft.
- **Preset `Cubic Chunks` infinito**: rango vertical de `-536,870,912` a `+536,870,912` (más de mil millones de bloques), montañas gigantes, cuevas profundas sin bedrock e islas flotantes.
- **Iluminación 3D con conos de oscuridad acotados**: las islas flotantes proyectan sombra realista (umbra de 24 bloques + penumbra cónica de 80 bloques) sin oscurecer el suelo lejano, manteniendo las cuevas cerradas totalmente oscuras.
- **Cono direccional de linterna en GPU (`terrain.wgsl` / `entity.wgsl`)**: llevar una linterna (`lantern`, `soul_lantern`, etc.) proyecta un haz direccional hacia donde miras.
- **Depuración `F3 + G` 3D**: muestra bordes de cubos `16×16×16` acotados alrededor del jugador a cualquier altura.

## Cómo compilar desde el código fuente (Windows)

Requisitos:
- Rust (toolchain estable) y Visual Studio Build Tools (MSVC C++ x64)
- Recursos legales de Minecraft 26.3 preparados por **Horizon Launcher**

```bat
set HORIZON_GAME_BUILD_ID=cubic-chunks-dev
cargo build --profile fast -p horizon-game
```

El ejecutable queda en `target\fast\horizon-client.exe`. Puedes usar el lanzador incluido en `scripts\Jugar-Horizon-CubicChunks.bat` copiándolo al lado del `.exe`.

## Pruebas unitarias de Cubic Chunks

```bat
cargo test -p horizon-cubic
cargo test -p horizon-client-render --lib cubic_world::tests
cargo test -p horizon-client-lib --lib gizmos::tests::chunk_borders
```

## Licencia y aviso legal
Este repositorio **no incluye archivos de Mojang ni credenciales de Microsoft** (`HORIZON_MSA_CLIENT_ID`). Consulta `LICENSE`, `THIRD_PARTY_NOTICES.md` y `docs/forking.md`.
