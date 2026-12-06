# Project Mojave 0.0.28 — development checkpoint

Base: successful 0.0.27 integration commit 4326e37cd4ff9b546730221c354aa397d7250fb9.
Branch: mojave-0.0.28-dev. Owner approved the entire 0.0.28 checklist and vector previews. Do not merge or trigger the final IPA build until outstanding work is completed and reviewed.

## Source staged, not compiled or device validated

- Approved custom geometry for ADS+Fire, Fire, Sneak, Jump, Light and all 12 contextual actions.
- Action button beside Fire, flashlight beside Pip-Boy; default layout migration.
- Original bottom hover text restored to display-only; contextual action classification uses engine target, type, crime color, saved lock/terminal state. Button caches artwork, checks target on release, and preserves original activation restrictions.
- Back text centered, no font symbol, more safe-area padding.
- Earlier staged compass, XP relocation, VATS green confirm pulse, hold-and-drag aim, flat mobile Pip-Boy restoration, and HUD-colored hold feedback retained.
- Native iOS naming keyboard through existing vendored Winit UIKeyInput; name field hit target, reflow, Return handling.
- Shared real-time momentum physics and adapters for Pip-Boy projected lists, dialogue viewports, terminal row scrolling, settings/dropdowns and ordinary container/barter lists (production normal_touch path).
- Momentum unit tests added, not run.
- Active-game solo in-process load route staged: handoff waits for writes and cover, preflights the save, reuses the transactional script/simulation restore, reapplies engine snapshot and rebuilds through the existing Travel gate. Suppresses travel autosave on restore. Existing death-recovery requests use this path. **Not validated.**
- Reuses temporary visual synchronization hash tables to reduce streaming allocation churn; no measured performance gain yet.

## Outstanding / release gates

1. Complete scroll adapters for remaining scrollable surfaces (crafting, descriptions, message boxes, quest/other menus, save/load lists). Audit the partial adapters, cancellation, row quantization, and existing input ownership. Do not claim all menu scrolling is implemented.
2. In-process save restoration: active solo route is staged, but title-screen/cold-start loads still use the relaunch fallback and cross-world interior restore is refused before mutation. Complete and validate these paths, full physics/render/actor/navigation and transient combat/death-camera cleanup, save hooks/load events and death recovery. Verify the old game survives refusal and autosave does not overwrite a known good save. No device-tested restore yet.
3. Major performance work: profile 0.0.27 actual allocations and frame stalls; use measured bottlenecks to optimize engine/rendering/streaming/animation/memory/CPU-GPU. No cosmetic performance claims, no guarantees of 60 FPS. Preserve original gameplay, physics, NPCs, quality and thermal behavior.
4. Check earlier and new source changes for build/API regressions; static source review is not a compiler or device test. Confirm button and original prompt tint/visibility, touch coordinates, menu back behavior, VATS ownership, XP/compass clipping and safe areas.
5. Version metadata in iOS runtime and workflow remain 0.0.27 until packaging step. Once scope complete, update to 0.0.28 and use existing macOS ARM64 IPA workflow and rolling cache. No final compilation was initiated by this checkpoint.

Latest substantive commit before checkpoint: c0f11bc9b3e3debda455a8b5a44eabe4d04c4ab5.
