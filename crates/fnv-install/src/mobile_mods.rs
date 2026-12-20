//! Mobile data-only mod packages. Separate from legacy loose mods and read-only Game/Data.
//! A package is imported disabled; all edits are atomic and affect the next launch only.
//! Import accepts one extracted folder, not installer executables or arbitrary archive paths.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_PACKS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    pub masters: Vec<String>,
    pub master: bool,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub id: u64,
    pub name: String,
    pub plugins: Vec<Plugin>,
    pub archives: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub packages: Vec<Package>,
    #[serde(default)]
    retired: Vec<u64>,
    // Empty for legacy profiles: fall back to package and plugin insertion order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plugin_order: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub plugins: Vec<String>,
    pub layers: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Manager {
    root: PathBuf,
    data: PathBuf,
    base: Vec<String>,
    pub profile: Profile,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn key(s: &str) -> String {
    s.to_ascii_lowercase()
}
fn plain(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '\0'])
        && !s.chars().any(char::is_control)
}
fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}
fn plugin_name(s: &str) -> bool {
    plain(s) && matches!(extension(s).as_str(), "esm" | "esp")
}
fn archive_name(s: &str) -> bool {
    plain(s) && extension(s) == "bsa"
}
fn owns(plugin: &str, archive: &str) -> bool {
    let p = key(plugin);
    let a = key(archive);
    let Some(p) = p.rsplit_once('.').map(|x| x.0) else {
        return false;
    };
    let Some(a) = a.strip_suffix(".bsa") else {
        return false;
    };
    a == p
        || a.strip_prefix(p)
            .is_some_and(|suffix| suffix.starts_with(' '))
}
fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>, String> {
    let mut out = fs::read_dir(dir)
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    out.sort_by_key(|e| e.file_name());
    Ok(out)
}
fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}
fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}
fn reserved(name: &str) -> bool {
    name.eq_ignore_ascii_case("FalloutNV.esm")
        || crate::ADDON_MASTERS
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
}

impl Manager {
    pub fn open(home: &Path, data: &Path, base: Vec<String>) -> Result<Self, String> {
        let root = home.join("MobileMods");
        fs::create_dir_all(root.join("Imports")).map_err(err)?;
        fs::create_dir_all(root.join("Packages")).map_err(err)?;
        let profile = match fs::read(root.join("profile.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("Invalid mod profile: {e}"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Profile::default(),
            Err(e) => return Err(err(e)),
        };
        let out = Self {
            root,
            data: data.to_path_buf(),
            base,
            profile,
        };
        out.validate_profile(&out.profile)?;
        Ok(out)
    }
    pub fn inbox(&self) -> PathBuf {
        self.root.join("Imports")
    }
    fn pack_path(&self, id: u64) -> PathBuf {
        self.root.join("Packages").join(id.to_string())
    }
    pub fn imports(&self) -> Result<Vec<String>, String> {
        Ok(entries(&self.inbox())?
            .into_iter()
            .filter(|e| directory(&e.path()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| plain(n))
            .collect())
    }
    fn validate_profile(&self, profile: &Profile) -> Result<(), String> {
        if profile.packages.len() > MAX_PACKS {
            return Err("Too many mod packages".into());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut plugin_names = HashSet::new();
        for pack in &profile.packages {
            if pack.id == 0
                || !ids.insert(pack.id)
                || !plain(&pack.name)
                || pack.plugins.is_empty()
                || pack.plugins.len() + pack.archives.len() > MAX_FILES
            {
                return Err("Invalid mod package metadata".into());
            }
            for p in &pack.plugins {
                if !plugin_name(&p.name)
                    || reserved(&p.name)
                    || !names.insert(key(&p.name))
                    || !p.masters.iter().all(|m| plugin_name(m))
                {
                    return Err(format!("Invalid or duplicate plugin: {}", p.name));
                }
                plugin_names.insert(p.name.as_str());
            }
            for a in &pack.archives {
                if !archive_name(a)
                    || !names.insert(key(a))
                    || !pack.plugins.iter().any(|p| owns(&p.name, a))
                {
                    return Err(format!("Invalid, duplicate or unassociated archive: {a}"));
                }
            }
        }
        let mut ordered = HashSet::new();
        for name in &profile.plugin_order {
            if !ordered.insert(key(name)) || !plugin_names.contains(name.as_str()) {
                return Err(format!("Invalid plugin priority: {name}"));
            }
        }
        for &id in &profile.retired {
            if id == 0 || !ids.insert(id) {
                return Err("Invalid retired package ID".into());
            }
        }
        Ok(())
    }
    /// Stable topological load order: all base masters first, masters before ESPs where
    /// possible, dependency order always takes priority. Explicit plugin priority breaks
    /// ready ties, falling back to package order for existing profiles and new imports.
    pub fn plan(&self) -> Result<Plan, String> {
        self.plan_for(&self.profile)
    }
    fn plan_for(&self, profile: &Profile) -> Result<Plan, String> {
        self.validate_profile(profile)?;
        let mut loaded: HashSet<_> = self.base.iter().map(|n| key(n)).collect();
        let mut pending = Vec::new();
        let mut layers = Vec::new();
        let data_names: HashSet<_> = if profile
            .packages
            .iter()
            .any(|p| p.plugins.iter().any(|p| p.enabled))
        {
            entries(&self.data)?
                .iter()
                .filter_map(|e| e.file_name().to_str().map(key))
                .collect()
        } else {
            HashSet::new()
        };
        for pack in &profile.packages {
            if !pack.plugins.iter().any(|p| p.enabled) {
                continue;
            }
            let path = self.pack_path(pack.id);
            if !directory(&path) {
                return Err(format!("Missing package folder: {}", pack.name));
            }
            for p in &pack.plugins {
                if data_names.contains(&key(&p.name)) {
                    return Err(format!("Duplicate Game/Data plugin: {}", p.name));
                }
                if !regular(&path.join(&p.name)) {
                    return Err(format!("Missing plugin: {}", p.name));
                }
                if p.enabled {
                    if loaded.contains(&key(&p.name)) {
                        return Err(format!(
                            "Plugin already exists in base load order: {}",
                            p.name
                        ));
                    }
                    pending.push(p);
                }
            }
            for a in &pack.archives {
                if data_names.contains(&key(a)) {
                    return Err(format!("Duplicate Game/Data archive: {a}"));
                }
                if !regular(&path.join(a)) {
                    return Err(format!("Missing archive: {a}"));
                }
            }
            layers.push(path);
        }
        if self.base.len() + pending.len() > 255 {
            return Err("Plugin limit exceeded (255)".into());
        }
        // Stable sort preserves the original package order for unlisted plugins.
        if !profile.plugin_order.is_empty() {
            let priority: std::collections::HashMap<_, _> = profile
                .plugin_order
                .iter()
                .enumerate()
                .map(|(i, name)| (name.as_str(), i))
                .collect();
            pending.sort_by_key(|p| priority.get(p.name.as_str()).copied().unwrap_or(usize::MAX));
        }
        let available: HashSet<_> = loaded
            .iter()
            .cloned()
            .chain(pending.iter().map(|p| key(&p.name)))
            .collect();
        for p in &pending {
            for m in &p.masters {
                if !available.contains(&key(m)) {
                    return Err(format!(
                        "{} requires {m}. Enable or install that master first.",
                        p.name
                    ));
                }
            }
        }
        let mut plugins = Vec::with_capacity(pending.len());
        while !pending.is_empty() {
            let ready = |p: &&Plugin| p.masters.iter().all(|m| loaded.contains(&key(m)));
            let index = pending
                .iter()
                .position(|p| p.master && ready(p))
                .or_else(|| pending.iter().position(ready))
                .ok_or("Circular plugin dependencies")?;
            let p = pending.remove(index);
            loaded.insert(key(&p.name));
            plugins.push(p.name.clone());
        }
        Ok(Plan { plugins, layers })
    }
    fn commit(&mut self, profile: Profile) -> Result<(), String> {
        self.validate_profile(&profile)?;
        let bytes = serde_json::to_vec_pretty(&profile).map_err(err)?;
        let tmp = self.root.join("profile.next");
        fs::write(&tmp, bytes).map_err(err)?;
        fs::rename(&tmp, self.root.join("profile.json")).map_err(err)?;
        self.profile = profile;
        Ok(())
    }
    pub fn set_enabled(&mut self, id: u64, plugin: &str, enabled: bool) -> Result<(), String> {
        let mut next = self.profile.clone();
        let p = next
            .packages
            .iter_mut()
            .find(|p| p.id == id)
            .and_then(|p| p.plugins.iter_mut().find(|p| p.name == plugin))
            .ok_or("Plugin not found")?;
        p.enabled = enabled;
        self.plan_for(&next)?;
        self.commit(next)
    }
    /// Change every plugin in a folder in one transaction. Internal dependencies and
    /// dependents are evaluated against the final selection, never intermediate states.
    pub fn set_package_enabled(&mut self, id: u64, enabled: bool) -> Result<(), String> {
        let mut next = self.profile.clone();
        let pack = next
            .packages
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("Folder not found")?;
        for plugin in &mut pack.plugins {
            plugin.enabled = enabled;
        }
        self.plan_for(&next)?;
        self.commit(next)
    }
    /// Move one enabled plugin in the actual, dependency-resolved managed load order.
    /// Refuse moves that would violate master ordering instead of silently ignoring them.
    pub fn move_plugin(&mut self, name: &str, direction: i32) -> Result<(), String> {
        let before = self.plan()?.plugins;
        let i = before
            .iter()
            .position(|p| p == name)
            .ok_or("Enabled plugin not found")?;
        let Some(j) = i.checked_add_signed(direction.signum() as isize) else {
            return Ok(());
        };
        if j >= before.len() || j == i {
            return Ok(());
        }
        let mut expected = before;
        expected.swap(i, j);
        let mut next = self.profile.clone();
        let mut order = self.profile.plugin_order.clone();
        // Preserve disabled plugins' preference slots. Fill the enabled slots in
        // effective order, including plugins added since a custom order was saved.
        let mut seen: HashSet<String> = order.iter().cloned().collect();
        for name in self
            .profile
            .packages
            .iter()
            .flat_map(|p| p.plugins.iter().map(|p| &p.name))
        {
            if seen.insert(name.clone()) {
                order.push(name.clone());
            }
        }
        let enabled_names: HashSet<_> = expected.iter().map(String::as_str).collect();
        let mut enabled = expected.iter();
        for name in &mut order {
            if enabled_names.contains(name.as_str()) {
                *name = enabled
                    .next()
                    .ok_or("Invalid enabled plugin order")?
                    .clone();
            }
        }
        next.plugin_order = order;
        if self.plan_for(&next)?.plugins != expected {
            return Err(
                "Cannot move this plugin past a required master or master-file priority.".into(),
            );
        }
        self.commit(next)
    }
    pub fn move_package(&mut self, id: u64, direction: i32) -> Result<(), String> {
        let mut next = self.profile.clone();
        let i = next
            .packages
            .iter()
            .position(|p| p.id == id)
            .ok_or("Package not found")?;
        let j = i.saturating_add_signed(direction.signum() as isize);
        if j >= next.packages.len() || i == j {
            return Ok(());
        }
        next.packages.swap(i, j);
        self.plan_for(&next)?;
        self.commit(next)
    }
    /// Remove from the profile only when fully disabled; keep its data on disk because
    /// the current process may still memory-map it. Files can be deleted after relaunch.
    pub fn remove_disabled(&mut self, id: u64) -> Result<(), String> {
        let mut next = self.profile.clone();
        let i = next
            .packages
            .iter()
            .position(|p| p.id == id)
            .ok_or("Package not found")?;
        if next.packages[i].plugins.iter().any(|p| p.enabled) {
            return Err("Disable all plugins first".into());
        }
        let removed = next.packages.remove(i);
        next.plugin_order
            .retain(|name| !removed.plugins.iter().any(|p| &p.name == name));
        next.retired.push(id);
        self.plan_for(&next)?;
        self.commit(next)
    }
    /// Recovery action for a profile with missing dependencies.
    pub fn disable_all(&mut self) -> Result<(), String> {
        let mut next = self.profile.clone();
        for pack in &mut next.packages {
            for p in &mut pack.plugins {
                p.enabled = false;
            }
        }
        self.commit(next)
    }
    /// Only call before any game plugin or VFS has been opened in a fresh process.
    pub fn cleanup_retired(&mut self) -> Result<(), String> {
        let mut next = self.profile.clone();
        next.retired.retain(|&id| {
            let path = self.pack_path(id);
            if !path.exists() {
                false
            } else if directory(&path) {
                fs::remove_dir_all(path).is_err()
            } else {
                true
            }
        });
        if next != self.profile {
            self.commit(next)?;
        }
        Ok(())
    }
    /// Import a regular extracted folder from Imports. Accept a single wrapper or Data
    /// directory; ignore documentation and installer metadata only, not nested assets.
    pub fn import(&mut self, name: &str) -> Result<(), String> {
        if !plain(name) {
            return Err("Invalid import folder name".into());
        }
        let mut source = self.inbox().join(name);
        if !directory(&source) {
            return Err("Extract the archive in Files first".into());
        }
        for _ in 0..4 {
            let list = entries(&source)?;
            if list
                .iter()
                .any(|e| e.file_name().to_str().is_some_and(plugin_name))
            {
                break;
            }
            let dirs: Vec<_> = list
                .iter()
                .filter(|e| {
                    directory(&e.path())
                        && e.file_name().to_str().is_some_and(|n| {
                            !n.eq_ignore_ascii_case("fomod") && !n.starts_with('.')
                        })
                })
                .collect();
            if dirs.len() != 1 {
                return Err(
                    "Choose one extracted folder containing the ESM/ESP and its BSA files".into(),
                );
            }
            source = dirs[0].path();
        }
        let mut pack = Package {
            id: 1,
            name: name.to_owned(),
            plugins: Vec::new(),
            archives: Vec::new(),
        };
        while self.pack_path(pack.id).exists()
            || self.profile.packages.iter().any(|p| p.id == pack.id)
            || self.profile.retired.contains(&pack.id)
        {
            pack.id = pack.id.checked_add(1).ok_or("Package ID overflow")?;
        }
        let mut files = Vec::new();
        let mut bytes = 0u64;
        let data_names: HashSet<_> = entries(&self.data)?
            .iter()
            .filter_map(|e| e.file_name().to_str().map(key))
            .collect();
        for e in entries(&source)? {
            let n = e
                .file_name()
                .into_string()
                .map_err(|_| "Invalid file name")?;
            let p = e.path();
            if directory(&p) {
                if n.eq_ignore_ascii_case("fomod") || n == "__MACOSX" {
                    continue;
                }
                return Err(format!("Unsupported loose asset or installer folder: {n}. This release imports plugins and BSAs only."));
            }
            if !regular(&p) {
                return Err(format!("Unsupported file type: {n}"));
            }
            if !plugin_name(&n) && !archive_name(&n) {
                if matches!(
                    extension(&n).as_str(),
                    "txt" | "md" | "pdf" | "doc" | "docx" | "png" | "jpg" | "jpeg" | "rtf"
                ) || n == ".DS_Store"
                {
                    continue;
                }
                return Err(format!("Unsupported package file: {n}"));
            }
            if reserved(&n) || data_names.contains(&key(&n)) {
                return Err(format!("Refusing to replace a Game/Data file: {n}"));
            }
            bytes = bytes
                .checked_add(fs::metadata(&p).map_err(err)?.len())
                .ok_or("Package too large")?;
            if bytes > MAX_BYTES || files.len() >= MAX_FILES {
                return Err("Package exceeds import limits".into());
            }
            if plugin_name(&n) {
                let parsed = fnv_esm::Plugin::open(&p).map_err(|e| format!("{n}: {e}"))?;
                pack.plugins.push(Plugin {
                    name: n.clone(),
                    masters: parsed
                        .header
                        .masters
                        .iter()
                        .map(|m| m.name.clone())
                        .collect(),
                    master: parsed.header.is_master(),
                    enabled: false,
                });
            } else {
                fnv_bsa::check(&p).map_err(|e| format!("{n}: {e}"))?;
                pack.archives.push(n.clone());
            }
            files.push((p, n));
        }
        let mut next = self.profile.clone();
        next.packages.push(pack.clone());
        self.validate_profile(&next)?;
        let dst = self.pack_path(pack.id);
        // Never overwrite an existing or in-use package. Publish metadata only after
        // every copy succeeds; a failed copy is removed, leaving the profile unchanged.
        fs::create_dir(&dst).map_err(err)?;
        let result = (|| {
            for (from, name) in files {
                fs::copy(from, dst.join(name)).map_err(err)?;
            }
            self.commit(next)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&dst);
        }
        result
    }
}
