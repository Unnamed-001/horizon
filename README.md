<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/readme/title-dark.png">
    <img src="docs/media/readme/title-light.png" alt="Horizon - Cubic Chunks Edition" width="320">
  </picture>
  <br>
  <b>— Cubic Chunks Edition —</b>
</p>

<p align="center">
  <b>Minecraft 26.3, rewritten from scratch in Rust — now with 3D Cubic Chunks.</b><br>
  Extended Normal height (<code>-1024..+1024</code>) and virtually infinite Cubic Chunks depth &amp; height (<code>±536M</code>), powered by Horizon's Rust engine.
</p>

> [!NOTE]
> **Unofficial community fork** of [Horizon](https://github.com/horizon-rust/horizon), inspired by [OpenCubicChunks](https://github.com/OpenCubicChunks/CubicChunks).
> Not affiliated with or supported by the Horizon Team — please report Cubic Chunks bugs and issues in [this repository](https://github.com/Unnamed-001/horizon/issues), not in Horizon's upstream tracker or Discord.

<p align="center">
  <a href="https://github.com/Unnamed-001/horizon/releases"><img src="docs/media/readme/download-button.png" alt="Download Horizon - Cubic Chunks Edition releases" width="400"></a><br>
  <sub>Portable Windows x64 builds live on <a href="https://github.com/Unnamed-001/horizon/releases">GitHub Releases</a>. You still need your own copy of Minecraft: Java Edition and the official <a href="https://playhorizon.dev/download">Horizon Launcher</a> once to fetch legal base 26.3 assets.</sub>
</p>

<p align="center">
  <a href="CUBIC_CHUNKS.md"><b>Cubic Chunks Guide &amp; Build</b></a> ·
  <a href="https://github.com/Unnamed-001/horizon/releases"><b>Releases</b></a> ·
  <a href="https://playhorizon.dev/docs/"><b>Upstream Horizon Docs</b></a> ·
  <a href="https://github.com/horizon-rust/horizon"><b>Upstream Horizon</b></a>
</p>

<p align="center">
  <img src="docs/media/readme/hero-lookout.webp" alt="A player's view from a wooden lookout over a village: a friend in diamond armour sneaks at the edge while a creeper flashes white behind her, another friend rides a horse between the houses below, and forest, snowy peaks and the sea run to the horizon" width="100%">
</p>

<p align="center">
  <img src="docs/media/readme/signs.webp" alt="Three wooden signs: 3.5x faster start than modded Java, 38 percent more FPS than Java with Sodium, and a mod API to port your mods to Rust" width="100%">
</p>

<p align="center">
  <sub>*Base Horizon benchmarks against Java Edition with Sodium, Lithium, FerriteCore and ImmediatelyFast on a Ryzen 7 9800X3D with an RTX 5080. More computers on the <a href="https://playhorizon.dev/benchmarks">upstream benchmarks page</a>.</sub>
</p>

<h2 align="center">What is Horizon — Cubic Chunks Edition?</h2>

This fork integrates a native **3D Cubic Chunks** engine (`crates/horizon-cubic`) directly into **Horizon's** Rust client and integrated server. Instead of traditional full-height vertical columns, worlds are stored, generated, lit, and meshed as sparse `16×16×16` 3D cubes (`region2d/` + `region3d/` shadow-paging persistence), unlocking huge vertical worlds while keeping Horizon's multithreaded Vulkan performance and low memory usage.

<h2 align="center">What you get</h2>

- **Two 3D World Modes:**
  - **Normal Overworld (`Y = -1024` to `+1024`):** 2,048 blocks tall with sparse 3D streaming and a bedrock floor at `Y = -1024`, keeping Minecraft's normal horizontal world size.
  - **Cubic Chunks Preset (`Y = -536,870,912` to `+536,870,912`):** Virtually infinite vertical height and depth with towering alpine mountains, deep bedrock-free caverns, and floating sky islands.
- **3D Lighting with Bounded Cones of Darkness &amp; Real Lantern Spotlights:**
  - High floating islands cast finite conical shadows (24-block umbra + 80-block penumbra) instead of plunging ground hundreds of blocks below into pitch darkness, while enclosed caves remain dark.
  - Holding a **Lantern** (`lantern`, `soul_lantern`, etc.) in either hand projects a real-time **directional spotlight cone** along your view direction in the GPU shaders (`terrain.wgsl` / `entity.wgsl`).
- **Playable Singleplayer Gameplay:** Survival, creative, and hardcore modes with mobs, AI/pathfinding, redstone, functional blocks, `/tp` at arbitrary altitudes, and bounded 3D `F3 + G` cube borders. *(Worlds are stored separately in `cubic-game-data/saves/` so your standard Horizon worlds stay untouched. Dedicated servers and multiplayer are currently experimental / WIP, and Microsoft sign-in is disabled in community forks per `docs/forking.md`.)*
- **Mods &amp; Packs:** Supports Horizon **content mods** and **WebAssembly mods (`.hmod`)**, plus vanilla **datapacks**, **resource packs**, and **shader packs**. *(Precompiled official native Rust `.hmod` binaries target upstream Horizon builds and must be built from source against this fork.)*
- **All of Horizon's Graphics Features:** Vulkan renderer, HDR, controller support, graphics presets, and dynamic lights.

<h2 align="center">What you need</h2>

- **Your own copy of Minecraft: Java Edition &amp; Horizon Launcher:** Neither Horizon nor this fork ships Minecraft files. Install the official [Horizon Launcher](https://playhorizon.dev/download), launch Minecraft **26.3** once to prepare the legal base resources, and then run `Jugar-Horizon-CubicChunks.bat` (it auto-detects `%APPDATA%\horizon-launcher` and keeps all Cubic Chunks saves isolated in `cubic-game-data`).
- **Operating System:** Prebuilt portable packages target **Windows 64-bit** with a Vulkan-capable GPU; Linux and macOS users can build from source (see [CUBIC_CHUNKS.md](CUBIC_CHUNKS.md)).

<h2 align="center">Upstream Credits</h2>

<p align="center">
  <sub>This community fork is built on top of <a href="https://github.com/horizon-rust/horizon">Horizon</a> (created by the Horizon Team) and inspired by <a href="https://github.com/OpenCubicChunks/CubicChunks">OpenCubicChunks</a>:</sub>
</p>

<table align="center">
  <tr>
    <td align="center" width="140"><a href="https://github.com/kacpherek"><img src="https://github.com/kacpherek.png?size=160" width="80" alt="Kacper"><br><b>Kacper</b></a></td>
    <td align="center" width="140"><a href="https://github.com/Online5277"><img src="https://github.com/Online5277.png?size=160" width="80" alt="Cosmic"><br><b>Cosmic</b></a></td>
    <td align="center" width="140"><a href="https://github.com/levzzz5154"><img src="https://github.com/levzzz5154.png?size=160" width="80" alt="levzzz"><br><b>levzzz</b></a></td>
    <td align="center" width="140"><a href="https://github.com/rdbtCVS"><img src="https://github.com/rdbtCVS.png?size=160" width="80" alt="rdbt"><br><b>rdbt</b></a></td>
    <td align="center" width="140"><a href="https://github.com/dezer-x"><img src="https://github.com/dezer-x.png?size=160" width="80" alt="Anthony S"><br><b>Anthony S</b></a></td>
    <td align="center" width="140"><a href="https://github.com/NikitaMGrimm"><img src="https://github.com/NikitaMGrimm.png?size=160" width="80" alt="Nikita"><br><b>Nikita</b></a></td>
    <td align="center" width="140"><a href="https://github.com/ludovic111"><img src="https://github.com/ludovic111.png?size=160" width="80" alt="Ludovic Marie"><br><b>Ludovic Marie</b></a><br><sub>Founder</sub></td>
  </tr>
</table>

<p align="center">
  <sub>and everyone who has contributed to upstream Horizon</sub><br><br>
  <a href="https://github.com/horizon-rust/horizon/graphs/contributors"><img src="https://contrib.rocks/image?repo=horizon-rust/horizon&max=72&columns=12" alt="Everyone who has contributed to Horizon"></a>
</p>

<p align="center">
  <a href="CUBIC_CHUNKS.md"><b>Cubic Chunks Build Guide</b></a> ·
  <a href="docs/README.md"><b>Upstream Docs</b></a> ·
  <a href="docs/forking.md"><b>Forking Policy</b></a> ·
  <a href="https://opencollective.com/horizonrust"><b>Sponsor Upstream Horizon</b></a>
</p>

<sub>Upstream Horizon is released under the [GNU LGPL, version 3 or later](LICENSE), and this fork follows the same licence. Code merged before the move from MIT stays available under the [MIT licence](LICENSES/MIT.txt). Dependencies keep their own licences; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Cubic Chunks concepts and data structures (`ServerHeightMap`, `region2d`/`region3d`, `CuboidalCubeSelector`) are inspired by [OpenCubicChunks](https://github.com/OpenCubicChunks/CubicChunks). Upstream Horizon was founded by [Ludovic Marie](https://lu4ovic.com) and built by the Horizon Team and [its contributors](https://github.com/horizon-rust/horizon/graphs/contributors).</sub>

<sub>NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. Minecraft is a trademark of Mojang Synergies AB; its code and assets belong to Mojang and Microsoft under the [Minecraft EULA](https://www.minecraft.net/en-us/eula).</sub>
