use fnv_install::mobile_mods::Manager;
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "nvf-mobile-mods-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("Data")).unwrap();
        Self(root)
    }
    fn manager(&self, base: Vec<String>) -> Manager {
        Manager::open(&self.0, &self.0.join("Data"), base).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plugin(name: &str, masters: &[&str]) -> Vec<u8> {
    fn sub(out: &mut Vec<u8>, sig: &[u8; 4], data: &[u8]) {
        out.extend(sig);
        out.extend((data.len() as u16).to_le_bytes());
        out.extend(data);
    }
    let mut body = Vec::new();
    let mut hedr = Vec::new();
    hedr.extend(1.34f32.to_le_bytes());
    hedr.extend(0i32.to_le_bytes());
    hedr.extend(0x800u32.to_le_bytes());
    sub(&mut body, b"HEDR", &hedr);
    for m in masters {
        let mut b = m.as_bytes().to_vec();
        b.push(0);
        sub(&mut body, b"MAST", &b);
        sub(&mut body, b"DATA", &[0; 8]);
    }
    let mut out = b"TES4".to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend((if name.ends_with(".esm") { 1u32 } else { 0 }).to_le_bytes());
    out.extend([0; 12]);
    out.extend(body);
    out
}
fn add(m: &mut Manager, folder: &str, name: &str, masters: &[&str]) {
    let p = m.inbox().join(folder);
    fs::create_dir(&p).unwrap();
    fs::write(p.join(name), plugin(name, masters)).unwrap();
    m.import(folder).unwrap();
}
#[test]
fn dependencies_order_disable_and_reopen() {
    let f = Fixture::new();
    let base = vec!["FalloutNV.esm".to_owned()];
    let mut m = f.manager(base.clone());
    add(
        &mut m,
        "patch",
        "Patch.esp",
        &["FalloutNV.esm", "Parent.esm"],
    );
    add(&mut m, "base", "Parent.esm", &["FalloutNV.esm"]);
    assert!(m.plan().unwrap().plugins.is_empty());
    assert!(m.set_enabled(1, "Patch.esp", true).is_err());
    m.set_enabled(2, "Parent.esm", true).unwrap();
    m.set_enabled(1, "Patch.esp", true).unwrap();
    assert_eq!(m.plan().unwrap().plugins, ["Parent.esm", "Patch.esp"]);
    assert!(m.set_enabled(2, "Parent.esm", false).is_err());
    assert!(m.remove_disabled(2).is_err());
    m.move_package(2, -1).unwrap();
    assert_eq!(m.plan().unwrap().plugins, ["Parent.esm", "Patch.esp"]);
    let mut m = f.manager(base);
    assert_eq!(m.plan().unwrap().plugins, ["Parent.esm", "Patch.esp"]);
    m.set_enabled(1, "Patch.esp", false).unwrap();
    m.remove_disabled(1).unwrap();
    assert_eq!(m.plan().unwrap().plugins, ["Parent.esm"]);
    assert!(f.0.join("MobileMods/Packages/1/Patch.esp").is_file());
    drop(m);
    let mut restarted = f.manager(vec!["FalloutNV.esm".into()]);
    restarted.cleanup_retired().unwrap();
    assert!(!f.0.join("MobileMods/Packages/1").exists());
    assert_eq!(restarted.plan().unwrap().plugins, ["Parent.esm"]);
}
#[test]
fn rejects_duplicate_and_base_and_bad_files() {
    let f = Fixture::new();
    let mut m = f.manager(vec!["FalloutNV.esm".into()]);
    add(&mut m, "good", "Test.esm", &["FalloutNV.esm"]);
    let p = m.inbox().join("duplicate");
    fs::create_dir(&p).unwrap();
    fs::write(p.join("test.ESM"), plugin("test.ESM", &[])).unwrap();
    assert!(m.import("duplicate").is_err());
    let p = m.inbox().join("official");
    fs::create_dir(&p).unwrap();
    fs::write(p.join("FalloutNV.esm"), plugin("FalloutNV.esm", &[])).unwrap();
    assert!(m.import("official").is_err());
    assert!(m.import("../Data").is_err());
    let p = m.inbox().join("invalid");
    fs::create_dir(&p).unwrap();
    fs::write(p.join("Broken.esp"), b"bad").unwrap();
    assert!(m.import("invalid").is_err());
    assert_eq!(m.profile.packages.len(), 1);
}
#[test]
fn wrapper_and_data_collision_and_recovery() {
    let f = Fixture::new();
    let mut m = f.manager(vec!["FalloutNV.esm".into()]);
    let dir = m.inbox().join("archive-name").join("wrapper").join("Data");
    fs::create_dir_all(dir.join("fomod")).unwrap();
    fs::write(dir.join("fomod/info.xml"), "<metadata/>").unwrap();
    fs::write(dir.join("Readme.txt"), "not game data").unwrap();
    fs::write(
        dir.join("Wrapped.esp"),
        plugin("Wrapped.esp", &["FalloutNV.esm"]),
    )
    .unwrap();
    m.import("archive-name").unwrap();
    m.set_enabled(1, "Wrapped.esp", true).unwrap();
    fs::write(f.0.join("Data/wrapped.ESP"), b"duplicate").unwrap();
    assert!(m.plan().is_err());
    m.disable_all().unwrap();
    assert!(m.plan().unwrap().layers.is_empty());
    let dir = m.inbox().join("unsupported");
    fs::create_dir_all(dir.join("Meshes")).unwrap();
    fs::write(dir.join("Loose.esp"), plugin("Loose.esp", &[])).unwrap();
    assert!(m.import("unsupported").is_err());
}
#[test]
fn uploaded_mods_if_provided() {
    let Some(source) = std::env::var_os("NVF_TEST_MOBILE_MODS") else {
        return;
    };
    let f = Fixture::new();
    let mut base = vec!["FalloutNV.esm".to_owned()];
    base.extend(fnv_install::ADDON_MASTERS.iter().map(|n| n.to_string()));
    let mut m = f.manager(base);
    let source = PathBuf::from(source);
    // Local copies only; the repository intentionally carries none of the user's mod bytes.
    for name in ["AWOP", "Dead Money", "Sink"] {
        let to = m.inbox().join(name);
        fs::create_dir(&to).unwrap();
        for e in fs::read_dir(source.join(name)).unwrap() {
            let e = e.unwrap();
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
        m.import(name).unwrap();
    }
    assert_eq!(
        m.profile
            .packages
            .iter()
            .map(|p| p.plugins.len())
            .collect::<Vec<_>>(),
        [1, 2, 1]
    );
    assert!(m
        .set_enabled(2, "AWOPDeadMoneyVendorPatch.esp", true)
        .is_err());
    m.set_enabled(1, "AWorldOfPain(Preview).esm", true).unwrap();
    m.set_enabled(2, "AWOPDeadMoney.esm", true).unwrap();
    m.set_enabled(2, "AWOPDeadMoneyVendorPatch.esp", true)
        .unwrap();
    m.set_enabled(3, "TheSinkRemodel.esp", true).unwrap();
    let plan = m.plan().unwrap();
    assert_eq!(plan.plugins.len(), 4);
    assert_eq!(plan.layers.len(), 3);
    println!("Test load order: {:?}", plan.plugins);
}

fn add_folder(m: &mut Manager, folder: &str, plugins: &[(&str, &[&str])]) {
    let p = m.inbox().join(folder);
    fs::create_dir(&p).unwrap();
    for (name, masters) in plugins {
        fs::write(p.join(name), plugin(name, masters)).unwrap();
    }
    m.import(folder).unwrap();
}

#[test]
fn folder_toggle_is_atomic_and_dependency_safe() {
    let f = Fixture::new();
    let base = vec!["FalloutNV.esm".to_owned()];
    let mut m = f.manager(base.clone());
    // Alphabetical file order puts the patch ahead of its own master.
    add_folder(
        &mut m,
        "Bundle",
        &[
            ("A-Patch.esp", &["Z-Master.esm"]),
            ("Z-Master.esm", &["FalloutNV.esm"]),
        ],
    );
    add(&mut m, "Other", "Other.esp", &["Z-Master.esm"]);
    m.set_package_enabled(1, true).unwrap();
    assert_eq!(m.plan().unwrap().plugins, ["Z-Master.esm", "A-Patch.esp"]);
    m.set_enabled(2, "Other.esp", true).unwrap();
    let before = m.profile.clone();
    assert!(m.set_package_enabled(1, false).is_err());
    assert_eq!(m.profile, before);
    assert_eq!(f.manager(base.clone()).profile, before);
    m.set_enabled(2, "Other.esp", false).unwrap();
    m.set_package_enabled(1, false).unwrap();
    assert!(m.plan().unwrap().plugins.is_empty());
    assert!(m.plan().unwrap().layers.is_empty());
    add_folder(
        &mut m,
        "Missing",
        &[
            ("Valid.esp", &["FalloutNV.esm"]),
            ("Broken.esp", &["NotInstalled.esm"]),
        ],
    );
    let before = m.profile.clone();
    assert!(m.set_package_enabled(3, true).is_err());
    assert_eq!(m.profile, before);
    assert_eq!(f.manager(base).profile, before);
}

#[test]
fn plugin_order_crosses_folders_and_persists_without_breaking_dependencies() {
    let f = Fixture::new();
    let base = vec!["FalloutNV.esm".to_owned()];
    let mut m = f.manager(base.clone());
    add_folder(
        &mut m,
        "Pack one",
        &[
            ("A.esp", &["FalloutNV.esm"]),
            ("C.esp", &["A.esp"]),
            ("Master.esm", &["FalloutNV.esm"]),
        ],
    );
    add(&mut m, "Pack two", "B.esp", &["FalloutNV.esm"]);
    m.set_package_enabled(1, true).unwrap();
    m.set_package_enabled(2, true).unwrap();
    assert_eq!(
        m.plan().unwrap().plugins,
        ["Master.esm", "A.esp", "C.esp", "B.esp"]
    );
    m.move_plugin("B.esp", -1).unwrap();
    m.move_plugin("B.esp", -1).unwrap();
    let desired = ["Master.esm", "B.esp", "A.esp", "C.esp"];
    assert_eq!(m.plan().unwrap().plugins, desired);
    // Startup opens files in Plan order and drops masters that are absent or later.
    let plan = m.plan().unwrap();
    let base_path = f.0.join("Data/FalloutNV.esm");
    fs::write(&base_path, plugin("FalloutNV.esm", &[])).unwrap();
    let mut opened = vec![fnv_esm::Plugin::open(&base_path).unwrap()];
    opened.extend(plan.plugins.iter().map(|name| {
        let path = plan
            .layers
            .iter()
            .map(|p| p.join(name))
            .find(|p| p.is_file())
            .unwrap();
        fnv_esm::Plugin::open(path).unwrap()
    }));
    let (opened, dropped) = fnv_esm::loadorder::drop_unloadable(opened);
    assert!(dropped.is_empty());
    assert_eq!(
        opened
            .iter()
            .skip(1)
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        desired
    );
    let before = m.profile.clone();
    assert!(m.move_plugin("B.esp", -1).is_err());
    assert!(m.move_plugin("C.esp", -1).is_err());
    assert_eq!(m.profile, before);
    let mut m = f.manager(base.clone());
    assert_eq!(m.plan().unwrap().plugins, desired);
    m.set_enabled(2, "B.esp", false).unwrap();
    m.set_enabled(2, "B.esp", true).unwrap();
    assert_eq!(m.plan().unwrap().plugins, desired);
    m.set_enabled(2, "B.esp", false).unwrap();
    m.remove_disabled(2).unwrap();
    assert_eq!(
        f.manager(base).plan().unwrap().plugins,
        ["Master.esm", "A.esp", "C.esp"]
    );
}
