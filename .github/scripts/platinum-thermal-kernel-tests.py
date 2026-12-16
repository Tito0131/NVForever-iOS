#!/usr/bin/env python3
"""Compile actual dependency-free production kernels for the thermal audit.

No Bevy/Metal stub is represented as an integration test. The apart kernel
uses a minimal Space enum only; its real Game/nav integration is type-checked
by the separate native Cargo check.
"""
from pathlib import Path
import sys

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)

def section(s, start, end):
    a = s.index(start)
    return s[a:s.index(end, a)]

apart = Path("crates/fnv-ai/src/apart.rs").read_text()
(out / "apart.rs").write_text(
    "use std::collections::HashMap;\n"
    "#[derive(Debug,Clone,Copy,PartialEq,Eq,Hash)]\n"
    "pub enum Space { Interior(u32) }\n"
    + section(apart, "pub const RADIUS:", "/// Separation passes")
    + apart[apart.index("#[cfg(test)]\nmod tests {"):])

reverb = Path("engine/nvf-play/src/reverb.rs").read_text()
(out / "reverb.rs").write_text(
    section(reverb, "#[derive(Debug, Clone, Copy, PartialEq)]\npub struct Preset", "/// The reverb a sound effect is played through now")
    + section(reverb, "pub fn for_voice(", "/// The environment of the cell")
    + reverb[reverb.index("#[cfg(test)]\nmod tests {"):])

display = Path("engine/vendor/winit/src/platform_impl/ios/platinum_display_link.rs").read_text()
(out / "display.rs").write_text(
    "use std::time::{Duration, Instant};\n"
    "use std::sync::atomic::AtomicU64;\n"
    + section(display, "const RETRY_DELAYS_SECS:", "type Obj =")
    + display[display.index("#[cfg(test)]\nmod tests {"):])


geometry = Path("engine/vendor/bevy_render/src/batching/gpu_preprocessing.rs").read_text()
(out / "geometry.rs").write_text(
    section(geometry, "fn upload_task_plan(", "#[cfg(target_os = \"ios\")]\nimpl<IP:")
    + section(geometry, "#[cfg(test)]\n#[test]\nfn platinum_upload_group_plans", "\n}") + "\n}\n"
    + section(geometry, "fn platinum_upload_chunk_size(", "#[cfg(target_os = \"ios\")]")
    + section(geometry, "#[cfg(test)]\n#[test]\nfn platinum_upload_chunks_are_bounded", "pub fn write_indirect_parameters_buffers(")
)

# Run the actual cell membership/carry methods and their tests. Exclude
# engine-dependent door discovery and ECS publication from this kernel.
cells = Path("engine/nvforever/src/cell_buffer.rs").read_text()
world = Path("crates/fnv-world/src/lib.rs").read_text()
(out / "cells.rs").write_text(
    "use std::collections::{HashMap, HashSet};\n"
    "#[derive(Debug, Clone, Copy)] enum Space { Interior(u32), World(u32) }\n"
    "mod fnv_world {\n"
    + section(world, "pub const CELL_SIZE:", "#[cfg(test)]") + "}\n"
    + section(cells, "pub const EXTERIOR_CELLS:", "    /// Note the interiors")
    + section(cells, "    /// Whether the cell at", "/// Note the cells drawn this frame")
    + cells[cells.index("#[cfg(test)]\nmod tests {"):]
)
