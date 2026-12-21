# Zeta compatibility audit (Build 458 follow-up)

Scope: the supplied converted Zeta ESM and original user-provided Zeta archive; engine compatibility only, retaining the four post-458 development commits (weapon animations, merchant stock, mod manager, Metal/compass). No game data is checked into this repository.

## Static inventory

- 286 SCPT records, all with SCDA; 683 source blocks across scripts, quest results, dialogue results, and package fragments.
- 137 recognized runtime-function names in source, all registered as implementations; Return is an interpreter statement. This source-name scan is not an execution or opcode-semantic proof.
- 2,627 CTDA records, 45 distinct condition function indices; 44 map to registered implementations and index 451 has a dedicated IsLastIdlePlayed handler.
- 237 AI packages across 11 package types recognized by the existing package decoder.
- All 430 PlayGroup statement bytecode patterns matched the source group inventory: Forward 162, Backward 98, SpecialIdle 74, Left 39, Right 27, and six legacy ReloadA-F codes (142–147; counts 7/5/5/5/4/4). No additional PlayGroup code was found in these matching statements.

## Engine changes on this branch

- Zeta's activator-only legacy reload aliases map to native sequence names; IsAnimPlaying recognizes mixed legacy/native codes without changing actor semantics or saved raw codes.
- Explicit scripted object-group requests take precedence over incidental default Open/Close guesses; rejected requests leave the actual active clip visible to the runtime.
- NPCs traverse an already open unlocked physical door without re-triggering its toggle script, and stale refusal gates no longer exclude a subsequently open passage.
- Furniture clips with an explicitly bound Weapon track own the attachment pose; ordinary seats lacking that track retain the normal weapon overlay. The actual supplied claw KF keys Weapon; the claw is a large equipped WEAP model moved by that animation, not a static scene object. Keep the original skeleton parent (or the clip's PRN key) rather than forcing the regular holster attachment over the authored motion.
- Actual loaded Zeta ESM serialized SHA-256, size and index logged at startup to identify stale/duplicate mod revisions during future troubleshooting.

## Validation and release gates

- Core host cargo check passed on a matching local gameplay source snapshot with the first set of fixes and reload-query alias update. Final stale-door path change is small but requires exact-branch CI. Rust syntax and JSON parsing checked locally.
- Local regression tests could not run offline: the cached dependency set lacks proptest 1.11.0. Dedicated compatibility CI checks only the core regressions and engine compile/presentation regressions; it does not package an IPA.
- Do not describe this static audit as device validation. The exact branch needs passing compilation/regression checks and the real DLC needs clean-start and existing-save testing: hold-cell gate, release switch single activation and physical movement, log spin, claw animation orientation and audio, all generator stage progress (including death-ray core), linked activator state, streaming, and save/reload.
- One-time activation policy is content-specific: the supplied modified holding-cell script explicitly resets its State to 0. If a release button must be irrevocably one-shot, implement that policy in the companion plugin after confirming the loaded revision. Do not globally change how activation toggles work.
- A static audit cannot guarantee no later engine issue; neither non-Zeta assets, all possible player paths, nor every save-state transition were executed. No IPA has been launched from this audit.

## December 21 device follow-up

User reports: cell release works and switches animate, but explosion visuals/audio,
Sally vent progression, claw placement, compass pips, and mobile mod controls remain faulty.

Confirmed from the supplied assets: Sally's crawl is 10 s, with embedded loop
9.666666–9.966667 s; the quest only decrements a 10.5 s timer during GetSitting 2.
The claw pickup is 30.333334 s, with embedded loop 30.0–30.3 s and StopSounds cues
at 16 s and 29.933332 s. Furniture reused the entire entry clip as its stay loop;
actor animation audio ignored StopSounds and sent keyed looping sounds as one-shots.

Changes: constrain same-path furniture stay clips to valid authored loop keys;
route actor animation SOUN loops through individually owned SoundSource entries,
clear them on StopSounds or clip interruption, and discard absent actors' entries;
give mobile mod buttons stable minimum widths and nonwrapping captions; refresh
complete retained compass marker geometry. The compass change requires screenshot
comparison and is not a confirmed diagnosis of the reported HUD regression.

Companion 0.1.4 changes only the first Sally vent timer comparison from ==2 to >=2,
in SCDA and SCTX of SCPT 0100096D. Precisely two bytes differ from 0.1.3; plugin
inventory reports no errors/warnings. The reproducible patcher rejects other input
revisions. It does not reset saved quest state or claim to fix effects/claw alignment.

The generator EXPL still names the correct supplied 2.5 s effect NIF. Its inherited
light, two sounds, and image-space modifier have identical IDs and EDIDs in the
supplied Fallout3/FalloutNV masters; these four links are not evidence of a mapping
fault. Missing particles/effect rendering and exact claw alignment remain open.
No Rust toolchain is installed in this executor; compilation and Rust regressions
must pass CI. No full Fallout 3 behavior parity or device validation is claimed.


## Build 459 diagnostics follow-up

The supplied December 21 14:26 export identifies f3037284, run 459, before the
7886647e follow-up. It cannot validate the subsequent loop/audio/UI changes.
The claw controller DLC05ClawNPCRef is logged fleeing the guards' combat at
12:35:11 UTC. Its pickup plays as FurnitureFidget at 12:35:34 UTC, rather than
through the base furniture pose alone. Extend explicit Weapon-track attachment
ownership to the two idle layers, including removal of competing stance layers.
This addresses that uncovered animation path; controller AI anchoring still needs
investigation and is not claimed fixed by the attachment change.

Sally enters the crawl marker at 13:40:17 UTC and becomes seated at 13:40:27 UTC,
consistent with the independently established 10 s versus 10.5 s timer mismatch.
The generator reaches destruction index 4 (script stage 5), continues playing
ReloadE and its stage-06 sound, and no combat explosion/shot-fx explosion entry is
present. This export does not demonstrate a dispatched explosion failing to render;
the destruction progression before explosion dispatch needs investigation first.
A separate staging branch runs only compatibility checks for the additional
idle-attachment change, avoiding another automatic IPA while diagnosis continues.


## Integrated candidate after Build 460 (IPA held)

The idle-driven Weapon attachment correction is retained. Spectator fleeing now
rejects restrained/unconscious actors and relinquishes a flee already in progress
when restraint is applied. Companion 0.1.5 restores and restrains only the dedicated
claw controller, and saturates both generator core heat gates at three or more
coolants. This is a demonstrated source-level edge case, not a claim that the log
exposes the original coolant counter. All 0.1.4 scripts outside the three named
SCPT records are byte-preserved; group and record inventories are validated.

Object sequence sound keys now create retained loops when the SOUN is looping;
loop lifetime is bounded by the current sequence serial, explicit StopSounds, and
the object's presence. One-shots retain their prior dispatch. A system-level
regression checks repeated keys, sequence changes, stop cues and despawns.

A separate optional Unique-Weapon-Mods.esp gives the 14 eligible base-game uniques
regular-counterpart mod slots and effects. It preserves unique DATA/CRDT, model
paths, texture lists and WNAM. Scope overlays supplied by a counterpart's zoom mod
are inherited only if the unique has no authored scope. Counterpart attachment
geometry is deliberately not copied over unique models; this package does not
claim support for arbitrary DLC/mod weapons whose records were not supplied.

AER14's first-person STAT has four named texture overrides. The loader can recover
a uniform geometry-index shift only when ALL entries unambiguously identify
distinct named shapes and agree on the same nonzero offset. This recovery is
restricted to first-person weapon models; armor and ordinary index precedence
remain unchanged. It is a compatibility safeguard and requires device verification
for the reported AER14 visual defect; the actual NIF was not supplied in this task.

Release gates are root script/AI/destruction tests, full engine host check plus
presentation regressions, and the actual iOS entry point type-check. No IPA should
be launched until the user explicitly requests launch. Passing static tests cannot
prove every DLC scene or every existing save has Fallout 3 parity.


Final release-hold correction: pushes to zeta-runtime-compatibility-458 now require
[platinum-ipa] or manual workflow_dispatch before packaging. The candidate can be
fast-forwarded into the active branch without starting an IPA. The controller is
anchored to DLC05ClawAnimMarker (including its heading), not its standby NPC spawn.
Generated source uses round-trippable float literals and remains under the strict
byte-for-byte compiler regression. The typed-link audit found four dangling targets,
all absent from the original archive as well; their referring records are unchanged,
and built-in player/marker forms are excluded from missing-dependency claims.
