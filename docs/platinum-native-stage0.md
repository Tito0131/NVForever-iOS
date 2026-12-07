# Platinum native reconstruction — Stage 0 work record
Status: OPEN. Research and tooling, not a native engine build. Start clean from compiled Build 52; the earlier experimental 0.1.0 staging branch is archived in place (f19c1d6686bedb29d7a06b93e399b19c22954e58). Do not merge uncompiled particle/terrain experiments into this baseline.

## Verified reference
- Source: 2d3232436b301037a9dc022124746f54c568ca86, tree 7d10b604ce24e7e3ed3183459795e72c5f52d98c. Both mojave-0.0.29-dev and platinum-0.0.38-build52-compiled-checkpoint point here at audit time.
- Actions run 47884532599 (52), success. IPA archive artifact 16093643940 (86,751,616 bytes), archive digest sha256:e43feb1eefc4a857735de9b5170832f882ecaf2bf370db430ceff6207a0b54c5. Diagnostics artifact 16095585821 (225,916 bytes), sha256:e47432a8dd5765763e599f416c335becb19053ce7c91849254b4dd64cb05f421. Both listed unexpired through 2027-03-07T17:55:26Z. Metadata verified, binary archive not downloaded or independently hashed; download to Files for permanent offline recovery before expiry. Cache retention not independently verified.
- Separate texture-quality staging 93c756b90a82903fc1f36a52c23615188e812dd8 remains unchanged.
- Workspace pins Bevy 0.20.1, wgpu 30. iOS startup sets WGPU_BACKEND=metal, so prior backend is already native Metal through wgpu; overhead and architecture must be measured, not attributed to emulation.

## Source boundary census (reference commit)
| Domain | Preserve semantics and data | Coupling to replace / bridge |
|---|---|---|
| Format and content | crates/fnv-esm, fnv-world, fnv-vfs, fnv-bsa, fnv-nif, fnv-dds, fnv-font, fnv-voice, fnv-install | nvf-assets converts into Bevy meshes/materials/images and KF playback; isolate render-ready representation from format readers |
| Core gameplay | fnv-game, fnv-sim, fnv-script, fnv-combat, fnv-actor, fnv-ai, fnv-nav | nvf-play and nvforever actor/script orchestration; preserve ordering, clocks, RNG, events and reference identity |
| Physics | fnv-phys, fnv-collide and Rapier integration | nvf-play/phys.rs streams collision, poses doors and groups in PlaySet::Physics; decouple physics residency from visual residency |
| Player and interaction | nvf-play/player.rs, activate.rs, combat.rs, doors.rs, hitvol.rs, dropped.rs, moved.rs | PlayerCamera, RefVisual, PickVisuals use Bevy transforms, AABB, inherited visibility; picking must use gameplay proxies independently of GPU visibility |
| Game state / scripts | nvf-play/lib.rs PlayWorld, PlayState, PlaySet; sim.rs advance_clock before Scripts; script.rs | Input -> Physics -> Activation -> Scripts -> Ui -> Sync is ordered in Update. Menus/dialogue/loading pause semantics; preserve gameplay clock and event order, no arbitrary fixed-step conversion |
| Saves | fnv-save, nvf-play/save.rs, main.rs save hooks | coordinate capture of world/player/script state; UI thumbnail and visual restoration are adapters, not canonical state |
| World streaming | world.rs WorldData, Streamer, stream, spawn_ref, spawn_model; cell_buffer.rs | WorldData shares static load order/schema/index with gameplay. Split simulation residency, resource preparation, visual residency, cancellation, transitions; do not tie quest/physics state to camera culling |
| Actors / animation | actors.rs ActorWorld, spawn_body, spawn_creature_body; anim_state, attack_anims, idles, nav, npc_combat | split pose and event semantics from skinning/materials/mesh transforms; no loss of hitboxes, animation notifies or pathing |
| Rendering | preserve decoded content and visual intent | main.rs plugin registration; terrain, lod, terrain_surface, gpu_occlusion, lights, sky, water, particles, effect_particles, pbr and render vendor layers; replace native world rendering behind staged contract |
| UI / audio | fnv-ui, nvf-play menu logic, dialogue, inventory, HUD, audio_out, music and voice | separate user intent and UI presentation; retain audio and gameplay event semantics; replace rendering and settings interface |
| Host / frame scheduling | nvforever/src/bin/mojave_ios.rs -> ios_platform::run -> run_with_args | current main.rs single-thread Update default (desktop Ryzen-derived choice), optional parallel test; runtime lifecycle, input snapshots, native drawable presentation and scheduling owned by Platinum |
| Graphics/performance settings | preserve user-facing choices where equivalent | graphics.rs, settings.rs, quality.rs, mobile_performance.rs, frame_pace.rs, upscaler.rs, nvf-play/settings*; design independent versioned schema and explicit effective settings |

The source tree lists 32 format/support workspace crates and 10 engine workspace members. Census is subsystem-level, not exhaustive call graph; mixed files must be traced at each ownership boundary. Major blockers: gameplay code directly queries render transforms/bounds; visual spawn and physics residency share stream lifecycle; game clock currently Update-driven; render-dependent scripts, UI and save thumbnails must be adapted. Do not remove Bevy globally or change gameplay time until event/pause/replay parity is demonstrated. Preserve existing asset-reader APIs until a native representation has golden tests.

## Measurement contract
Primary device A19 Pro, iPhone 17 Pro Max. Stage 0 reference scenarios (same save/load order, exact camera/route, resolution and graphics, battery/charging, ambient conditions, brightness, requested and effective cap, thermal state; no screen recording):
1. Sky stationary (60 s) and same location long-distance view (60 s).
2. Fire/smoke near camera (60 s), and matched camera with effect off-screen (60 s).
3. Goodsprings traversal and interior/exterior transitions; mark route and loads separately.
4. Crowded combat, dialogue and Pip-Boy/terminal interactions; separate states.
5. Warm repeat after 30 minutes continuous play; preserve raw logs and note thermal transitions. Three repeats for comparable stationary workloads; let streaming settle before timing.
Start with installed Build 52, don't rebuild it just to collect logs. Files/Documents/Mojave-Benchmark.json: {"fixed_resolution":true,"frame_cap":60,"late_drawable":false,"drawable_latency":2}. Record actual applied settings and effective cap from log; don't claim direct path solely from config. Use a separate exported log per scenario, note exact elapsed start/end; logs overwrite at launch. Never share pairing files or private save contents in public repo.
Raw diagnostic schema 3 already reports five-second frame windows, interval quantiles, CPU main/process consumption, effective cap, camera pitch, visibility, streamed cells, thermal state, profiler spans, Metal commits/attachment actions and sampled command-buffer counters. No fresh per-frame GPU timeline is guaranteed. Window FPS is app frame rate not confirmed presented rate; quantiles cannot be pooled from window quantiles. Compute fresh cumulative counter deltas only across valid contiguous windows; unknown is not zero. Stage 0 tool .github/scripts/platinum-stage0-report.mjs reduces logs on a host using Node.js; no runtime dependency. Usage: node .github/scripts/platinum-stage0-report.mjs LOG 30 90 Playing. Verify settings, cap, thermal, interior/settled and operator scene notes before treating as matched. Tool self-test: node .github/scripts/platinum-stage0-report.mjs --self-test. Core functions passed 15 synthetic assertions in development; CLI and real-log ingest still need verification.
Historical evidence only (from prior report extracts, not a controlled baseline): Build 52 playing at elapsed 85.18s p50/p95/p99=21.72/28.90/29.50 ms nominal; at 295.59s 33.21/35.68/36.70 ms fair. Earlier Config C sample 25.74 FPS, 36.04 ms p95, nominal; distinct config, cannot establish causal comparison. User reports high sky FPS, low distance FPS, severe fire drop. These observations motivate benchmark scenes; they do not establish individual subsystem cost.

## Stage 0 exit gates
- [x] Verify successful source checkpoint and current artifact metadata.
- [x] Preserve experiments and create clean reconstruction branch.
- [x] Initial subsystem boundary census and known coupling risks.
- [x] Specify controlled benchmark scenarios and measurement semantics.
- [x] Implement and synthetically test offline window/counter reducer.
- [ ] Validate reducer against actual raw exported logs and complete matched baseline runs.
- [ ] Verify checkpoint IPA retained outside expiring Actions storage and record actual cache identity.
- [ ] Complete dependency-level ownership/interface map for runtime migration and gameplay replay/parity fixtures.
- [ ] Deep audit of measurement overhead and GPU/present timing coverage, identify remaining instrumentation needs (native timing implementation belongs to Stage 2, reference measurement limitations explicit).
- [ ] Review findings, resolve gaps and approve Stage 0 before Stage 1.
No runtime source modified; no new build triggered. No claim of performance gains.

## Stage 0 continuation — detailed boundaries and raw-log ingestion
See docs/platinum-native-gameplay-boundaries.md. The reducer was repaired to accept actual Rust Option state formatting (Some(Playing)) and guard cumulative deltas against settings/thermal changes. New synthetic checks: 20. Validated reducer core against the first 1000 lines of the actual Build 52 export via text retrieval: 5 window headers, 3 selected Playing windows, 1 eligible adjacent pairs. Raw log has 16508 lines; raw-byte materialization was unavailable, so this is a partial actual-log ingest, not a complete controlled baseline or CLI test. No raw user log committed. Existing device artifact still needs permanent retention. Stage 0 remains OPEN.

## Full historical reference-log census
The entire indexed text export of Build 52 (2026-12-07) was subsequently retrieved in contiguous line ranges: 16,508 of 16,508 lines, 85 monotonic report windows ending at 426.15 s, last reported writer drops/errors 0/0. Independent extraction selected 66 Playing windows with zero state changes, positive frames/FPS and complete frame interval samples. 13,330 frames / approximately 330.74 sampled seconds = 40.30 app FPS. Not hardware-presented FPS. This independent extraction cross-checks the prior real-log parser test; it is not a CLI execution or raw-file checksum verification.

| Selection | Windows | Approx. sampled seconds | Weighted app FPS | Range of window p95 (ms) |
|---|---:|---:|---:|---:|
| All eligible Playing | 66 | 330.74 | 40.30 | 17.09–76.20 |
| Nominal thermal, settled exterior, cap 60 | 26 | 130.25 | 43.20 | 17.09–38.46 |
| Fair thermal, settled exterior, cap 60 | 38 | 190.46 | 38.62 | 27.79–76.20 |
| Fair thermal, settled interior, cap 60 | 2 | 10.03 | 34.70 | 33.45–33.70 |
| >=90% camera samples skyward | 1 | 5.01 | 59.94 | 17.09 |
| No sampled skyward frames | 51 | 255.62 | 37.77 | 22.07–76.20 |

FPS = sum(frames)/sum(frames/reported_window_FPS), approximate because window FPS is rounded. Quantiles are ranges across individual windows, not pooled quantiles. The skyward sample is only one window; the non-skyward set includes diverse views and potentially interiors. Thermal labels are end-of-window observations, not proof of causal thermal degradation or constant conditions. No exact scene labels, settings-lock, controlled repeats or physical GPU timing were established. Do not turn these into performance gains, GPU bottleneck attribution or a release gate pass. No raw private log or save committed.

Next gate: run the existing Build 52 under a fixed selected resolution/AA/graphics profile, cap 60 and conventional presentation (late_drawable=false), with matched save/position, 60 s sky and horizon scenes, repeat same location and fire visible/offscreen, preserve separate exported logs and operator notes. A warm repeat, traversal, gameplay/save parity fixtures, archive retention and final audit are still required; no Stage 1 transition yet.

## Validation tooling continuation
Added stage0-validation document, parity matrix, strict legacy digest comparator (22 synthetic assertions), baseline and attachment-counter A/B launch configurations. Full reference diagnostic overhead census: 84 collection spans, approx 140.52 us mean, 351 us max, 21 missed profiler records, 85 windows without fresh GPU pass timestamps. Reference overhead limitations and blocked live cache inventory recorded. Stage 0 remains OPEN pending user-held reference artifact and controlled device testing; source-only validation tools are not native parity proof.

## First configured device benchmark
Build 52 benchmark configuration verified in the new user export; 23 eligible windows, 48.337 FPS, serious thermal state throughout, 956x440 internal scene. Derived evidence and limitations in docs/platinum-stage0-device-benchmark-20261207.md. This capture is supplemental stressed-device evidence, not a matched nominal or complete four-scene baseline. Stage 0 remains OPEN. No source runtime change or build.

## Cooler-device reference capture
76 windows, nominal-to-fair, 74 eligible gameplay windows and 19,552 frames. Fair sky 59.95 FPS vs no-skyward 43.89 FPS, same reported settings and cap; camera position and scene not independently matched. Full derived analysis in docs/platinum-stage0-cool-benchmark-20261207.md. Cool-start reference captured. Stage 0 remains OPEN for final audit and disposition of remaining exact scene, artifact and parity gates. No runtime source change.

## Final Stage 0 source audit
See docs/platinum-native-stage0-final-audit.md. Source/checkpoints and both full raw benchmark metrics independently verified. Host diagnostic reducer hardened; 36 synthetic checks, parity comparator 22; complete cooler indexed capture rechecked before precision follow-up, first 1,000 actual lines rechecked after. No runtime changes or build. Source audit complete; Stage 0 exit remains OPEN for recovery and explicit user disposition of outstanding validation scope. No Stage 1 advancement.

## User approval
Revised validation scope approved; see docs/platinum-stage0-approved-gates.md. Permanent local Build 52 IPA/diagnostics recovery still requires confirmation. Stage 1 source implementation not started.

## Closure and Stage 1 transition
User confirmed possession of fallback IPA. Accept as user-attested recovery copy for development; exact build/checksum and local diagnostics archive unverified. Stage 0 closed under approved revised scope, with deferred mandatory gates unchanged. Stage 1.1 initial isolated runtime foundation opened; see docs/platinum-native-stage1-1.md.
