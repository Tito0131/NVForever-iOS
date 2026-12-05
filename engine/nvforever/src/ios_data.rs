//! Read-only iOS game data preflight. No game data is shipped or fetched.
use std::{collections::BTreeMap, fs, io::Read, path::{Path, PathBuf}, sync::mpsc::Sender};

const PACKS: &[(&str, &[&str])] = &[
    ("Dead Money", &["DeadMoney.esm", "DeadMoney - Main.bsa", "DeadMoney - Sounds.bsa"]),
    ("Honest Hearts", &["HonestHearts.esm", "HonestHearts - Main.bsa", "HonestHearts - Sounds.bsa"]),
    ("Old World Blues", &["OldWorldBlues.esm", "OldWorldBlues - Main.bsa", "OldWorldBlues - Sounds.bsa"]),
    ("Lonesome Road", &["LonesomeRoad.esm", "LonesomeRoad - Main.bsa", "LonesomeRoad - Sounds.bsa"]),
    ("Gun Runners' Arsenal", &["GunRunnersArsenal.esm", "GunRunnersArsenal - Main.bsa", "GunRunnersArsenal - Sounds.bsa"]),
    ("Courier's Stash", &["ClassicPack.esm", "ClassicPack - Main.bsa", "MercenaryPack.esm", "MercenaryPack - Main.bsa", "TribalPack.esm", "TribalPack - Main.bsa", "CaravanPack.esm", "CaravanPack - Main.bsa"]),
];

pub(super) struct Report {
    pub summary: String,
    pub detail: String,
    pub preview: Option<super::ios_assets::Preview>,
    pub passed: bool,
    pub world: Option<super::ios_world::Scene>,
    pub actor_data:Option<nvf_assets::GameData>,
}

fn header_ok(path: &Path, name: &str) -> Result<u64, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 8];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    let esm = name.to_ascii_lowercase().ends_with(".esm");
    if esm && &head[..4] != b"TES4" { return Err("not a TES4 plugin".into()); }
    if !esm && (&head[..4] != b"BSA\0" || u32::from_le_bytes(head[4..8].try_into().unwrap()) != 104) {
        return Err("not a Fallout New Vegas BSA v104 archive".into());
    }
    if len < if esm { 24 } else { 36 } { return Err("truncated header".into()); }
    Ok(len)
}

pub(super) fn scan(game: PathBuf, schemas: PathBuf, progress: &Sender<String>) -> Report {
    let mut detail = String::from("Project Mojave 0.0.15 — game data preflight\nRead-only input; no network\n");
    let mut summary = String::new();
    let _ = progress.send("Checking bundled engine schemas...".into());
    let esm_schema = fnv_esm::Schema::load_dir(schemas.join("fnv"));
    let nif_schema = fnv_nif::Schema::load_dir(&schemas.join("nif")).map(std::sync::Arc::new);
    let script = fs::File::open(schemas.join("script/functions.json"))
        .map_err(|e| e.to_string()).and_then(|f| serde_json::from_reader::<_, serde_json::Value>(f).map(|_| ()).map_err(|e| e.to_string()));
    let schemas_ok = esm_schema.is_ok() && nif_schema.is_ok() && script.is_ok();
    detail.push_str(&format!("ESM schema: {}\nNIF schema: {}\nScript schema JSON: {}\n",
        esm_schema.as_ref().map(|_| "PASS".to_string()).unwrap_or_else(|e| format!("FAIL: {e}")),
        nif_schema.as_ref().map(|_| "PASS".to_string()).unwrap_or_else(|e| format!("FAIL: {e}")),
        script.as_ref().map(|_| "PASS".to_string()).unwrap_or_else(|e| format!("FAIL: {e}"))));

    let install = fnv_install::GameInstall::open(&game);
    let data = install.as_ref().map(|g| g.data.clone()).unwrap_or_else(|_| game.join("Data"));
    let mut files = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(&data) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                files.entry(entry.file_name().to_string_lossy().to_ascii_lowercase()).or_insert(entry.path());
            }
        }
    }
    let _ = progress.send("Checking base game and DLC file headers...".into());
    let mut valid = BTreeMap::new();
    let expected = fnv_install::REQUIRED_DATA_FILES.iter().copied().chain(PACKS.iter().flat_map(|(_, names)| names.iter().copied()));
    for name in expected {
        let path = files.get(&name.to_ascii_lowercase());
        match path.map(|p| header_ok(p, name)) {
            Some(Ok(size)) => {
                detail.push_str(&format!("{name}: HEADER OK ({size} bytes)\n"));
                valid.insert(name, path.unwrap().clone());
            }
            Some(Err(e)) => detail.push_str(&format!("{name}: INVALID: {e}\n")),
            None => detail.push_str(&format!("{name}: MISSING\n")),
        }
    }
    let base_count = fnv_install::REQUIRED_DATA_FILES.iter().filter(|n| valid.contains_key(**n)).count();
    let pack_counts: Vec<_> = PACKS.iter().map(|(label, names)| {
        let count = names.iter().filter(|n| valid.contains_key(**n)).count();
        (*label, count, names.len())
    }).collect();
    let pack_complete = pack_counts.iter().filter(|(_, n, total)| n == total).count();
    summary.push_str(&format!("Base game: {base_count}/8 headers\n"));
    for (label, count, total) in &pack_counts {
        summary.push_str(&format!("{label}: {count}/{total}\n"));
    }
    summary.push_str(&format!("DLC sets: {pack_complete}/6 | Schemas: {}\n", if schemas_ok {"PASS"} else {"FAIL"}));
    if base_count != 8 || pack_complete != 6 {
        summary.push_str("Copy all files into Mojave/Game/Data.\nTap to scan again.");
        detail.push_str("Engine parsing deferred until all required base and DLC files are present. No files changed.\n");
        return Report { summary, detail, preview: None, passed: false, world: None,actor_data:None };
    }
    if let Err(e) = install.as_ref().map_err(|e| e.to_string()).and_then(|g| g.check_files().map_err(|e| e.to_string())) {
        detail.push_str(&format!("GameInstall check: FAIL {e}\n"));
        summary.push_str("Game install check failed. See log.");
        return Report { summary, detail, preview: None, passed: false, world: None,actor_data:None };
    }
    let mut parsed = 0;
    for name in fnv_vfs::DEFAULT_PLUGINS {
        let _ = progress.send(format!("Parsing {name}..."));
        let path = &valid[name];
        // Sequential mapping and dropping limits peak memory. Do not edit imports during scan.
        if fs::metadata(path).map(|m| m.len() > 512 * 1024 * 1024).unwrap_or(true) {
            detail.push_str(&format!("{name}: skipped (too large or unavailable)\n"));
            continue;
        }
        match fnv_esm::Plugin::open(path) {
            Ok(plugin) => {
                let mut counts = [0u64; 4];
                fnv_esm::raw::visit_records(&plugin.nodes, &mut |r, _| {
                    counts[0] += 1;
                    match &r.header.sig {
                        b"QUST" => counts[1] += 1,
                        b"NPC_" => counts[2] += 1,
                        b"WRLD" => counts[3] += 1,
                        _ => {}
                    }
                });
                let missing: Vec<_> = plugin.header.masters.iter().filter(|m| !files.contains_key(&m.name.to_ascii_lowercase())).map(|m| m.name.as_str()).collect();
                if plugin.header.is_master() && missing.is_empty() {
                    parsed += 1;
                    detail.push_str(&format!("{name}: PARSED; records {}, quests {}, NPCs {}, worlds {}\n", counts[0],counts[1],counts[2],counts[3]));
                } else {
                    detail.push_str(&format!("{name}: master/dependency check FAIL: {missing:?}\n"));
                }
            }
            Err(e) => detail.push_str(&format!("{name}: PARSE FAIL: {e}\n")),
        }
    }
    summary.push_str(&format!("ESM parsing: {parsed}/10\n"));
    let _ = progress.send("Mounting original BSA archives...".into());
    let order = fnv_vfs::Vfs::archive_order(&data, &fnv_vfs::DEFAULT_ARCHIVE_LIST, &fnv_vfs::DEFAULT_PLUGINS);
    let archives: Vec<_> = order.iter().filter_map(|n| files.get(&n.to_ascii_lowercase()).map(|p| (n.clone(), p.clone()))).collect();
    let expected_archives = valid.keys().filter(|n| n.ends_with(".bsa")).count();
    let mut mounted = 0;
    let mut dds_ok = false;
    let mut nif_ok = false;
    let mut preview = None;
    let mut world_scene = None;
    let mut actor_data=None;
    match fnv_vfs::Vfs::open_files(&data, &archives) {
        Ok(vfs) => {
            let vfs=std::sync::Arc::new(vfs);
            mounted = valid.keys().filter(|n| n.ends_with(".bsa") && vfs.archives().any(|a| a.eq_ignore_ascii_case(n))).count();
            for (name, why) in vfs.broken_archives() { detail.push_str(&format!("BSA FAIL {name}: {why}\n")); }
            detail.push_str(&format!("Required archives mounted: {mounted}/{expected_archives}\n"));
            let _ = progress.send("Reading original texture and model samples...".into());
            for path in vfs.paths(|p| p.ends_with(".dds")).into_iter().take(24) {
                if let Some(Ok(bytes)) = vfs.read_at_most(&path, 16*1024*1024, 16*1024*1024) {
                    if let Ok(dds) = fnv_dds::Dds::parse(&bytes) {
                        detail.push_str(&format!("DDS sample PASS: {path} {}x{} {}\n", dds.header.width, dds.header.height, dds.format.name()));
                        dds_ok = true; break;
                    }
                }
            }
            if let Ok(schema) = &nif_schema {
                for path in vfs.paths(|p| p.ends_with(".nif")).into_iter().take(24) {
                    if let Some(Ok(bytes)) = vfs.read_at_most(&path, 16*1024*1024, 16*1024*1024) {
                        if let Ok(nif) = fnv_nif::NifFile::parse(&bytes, Some(schema)) {
                            if (0..nif.blocks.len().min(64)).any(|i| nif.decode_block(schema, &bytes, i).is_ok()) {
                                detail.push_str(&format!("NIF sample PASS: {path} ({} blocks; at least one decoded)\n", nif.blocks.len()));
                                nif_ok = true; break;
                            }
                        }
                    }
                }
            }
            if schemas_ok && parsed == 10 && mounted == expected_archives && dds_ok && nif_ok {
                let _ = progress.send("Preparing original textured model...".into());
                if let Ok(schema) = &nif_schema {
                    if let Ok(esm) = &esm_schema {
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| super::ios_world::prepare(&vfs, schema, &valid, esm, progress))) {
                            Ok(Ok(scene)) => { detail.push_str("World CPU preparation: PASS\n"); detail.push_str(&scene.detail); world_scene = Some(scene);actor_data=Some(nvf_assets::GameData::new(vfs.clone(),schema.clone())); }
                            Ok(Err(e)) => detail.push_str(&format!("World preparation FAIL: {e}\n")),
                            Err(_) => detail.push_str("World preparation panicked; retaining original asset fallback\n"),
                        }
                    }
                    if world_scene.is_none() { match super::ios_assets::prepare(&vfs, schema) {
                        Ok(p) => {
                            detail.push_str(&format!("Preview CPU preparation: PASS {} | {} shapes | {} triangles | {} textured shapes | {} textures\n", p.path, p.shapes.len(), p.triangles, p.textured, p.textures.len()));
                            preview = Some(p);
                        }
                        Err(e) => detail.push_str(&format!("Preview preparation: FAIL {e}\n")),
                    }}
                }
            }
        }
        Err(e) => detail.push_str(&format!("VFS open FAIL: {e}\n")),
    }
    summary.push_str(&format!("BSA mounts: {mounted}/{expected_archives}\nDDS sample: {} | NIF: {}\n", if dds_ok {"PASS"} else {"NOT PASSED"}, if nif_ok {"PASS"} else {"NOT PASSED"}));
    let passed = schemas_ok && parsed == 10 && mounted == expected_archives && dds_ok && nif_ok;
    summary.push_str(if passed { "Preflight PASS. Tap to rescan." } else { "Preflight incomplete. See log.\nTap to rescan." });
    detail.push_str("Scope: structural parsing and sampled asset reads, not full-file hashes, GPU asset rendering, or gameplay.\n");
    Report { summary, detail, preview, passed, world: world_scene,actor_data }
}
