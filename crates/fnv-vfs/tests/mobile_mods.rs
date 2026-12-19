//! Optional integration check against the owner's separately extracted test archives.
use fnv_install::mobile_mods::Manager;
use fnv_vfs::Vfs;
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn mobile_package_mounts_follow_enabled_plugins() {
    let Some(source) = std::env::var_os("NVF_TEST_MOBILE_MODS") else {
        return;
    };
    let source = PathBuf::from(source);
    let f = Temp(
        std::env::temp_dir().join(format!(
            "nvf-vfs-mods-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )),
    );
    let data = f.0.join("Data");
    let legacy = f.0.join("mods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    let mut base = vec!["FalloutNV.esm".to_owned()];
    base.extend(fnv_install::ADDON_MASTERS.iter().map(|n| n.to_string()));
    let mut m = Manager::open(&f.0, &data, base.clone()).unwrap();
    for name in ["AWOP", "Dead Money", "Sink"] {
        let to = m.inbox().join(name);
        fs::create_dir(&to).unwrap();
        for e in fs::read_dir(source.join(name)).unwrap() {
            let e = e.unwrap();
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
        m.import(name).unwrap();
    }
    let plan = m.plan().unwrap();
    assert!(plan.layers.is_empty());
    m.set_enabled(1, "AWorldOfPain(Preview).esm", true).unwrap();
    m.set_enabled(3, "TheSinkRemodel.esp", true).unwrap();
    let plan = m.plan().unwrap();
    let mut names = base.clone();
    names.extend(plan.plugins);
    let vfs = Vfs::open_launcher_mods(&data, &legacy, &plan.layers, &names).unwrap();
    assert!(vfs.broken_archives().is_empty());
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let archives = Vfs::archive_files_layered(&data, &plan.layers, &[], &refs);
    assert_eq!(
        archives.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["AWorldOfPain(Preview) - Textures.bsa", "TheSinkRemodel.bsa"]
    );
    // Validate one real asset lookup from each archive (no asset names or bytes saved to Git).
    for (name, path) in archives {
        let a = fnv_bsa::Archive::open(path).unwrap();
        let entry = a.entries().into_iter().next().unwrap();
        let path = entry.path();
        assert_eq!(vfs.source_of(&path), Some(name.as_str()));
        assert!(vfs.read(&path).unwrap().is_ok());
    }
    drop(vfs);
    m.set_enabled(1, "AWorldOfPain(Preview).esm", false)
        .unwrap();
    let plan = m.plan().unwrap();
    let mut names = base;
    names.extend(plan.plugins);
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let archives = Vfs::archive_files_layered(&data, &plan.layers, &[], &refs);
    assert_eq!(
        archives.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["TheSinkRemodel.bsa"]
    );
}
