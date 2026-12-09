//! The program icon in the Windows executable (Explorer, shortcuts, the taskbar before the
//! window opens). The running window sets the same picture itself (window_icon.rs).
//! Nothing here depends on the checkout's commit, so a commit does not rerun it
//! (frame telemetry reads the commit at run time: frame_telemetry/git_paths.rs, #1312).
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=assets/nvforever.ico");
    println!("cargo:rerun-if-changed=src/platinum_game_metal.m");
    println!("cargo:rerun-if-changed=../platinum-runtime/ios/graphics_reference.metal");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("ios"){
        let target=std::env::var("TARGET").unwrap();
        let (sdk,triple)=match target.as_str(){
            "aarch64-apple-ios"=>("iphoneos","arm64-apple-ios16.0"),
            "aarch64-apple-ios-sim"=>("iphonesimulator","arm64-apple-ios16.0-simulator"),
            "x86_64-apple-ios"=>("iphonesimulator","x86_64-apple-ios16.0-simulator"),
            _=>panic!("unsupported Platinum iOS target {target}"),
        };
        let out=std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        // Embed the exact device-tested shader library into the game binary.
        // No shader source compilation during gameplay. An SDK without the
        // optional Metal compiler keeps the old renderer and disables this gate.
        let library=out.join("platinum_phase4.metallib");
        let source="../platinum-runtime/ios/graphics_reference.metal";
        let has_metal=std::process::Command::new("xcrun").args(["--sdk",sdk,"metal","--version"]).output().is_ok_and(|v|v.status.success());
        if has_metal {
            let air=out.join("platinum_phase4.air");
            let minimum=if sdk=="iphoneos"{"-mios-version-min=16.0"}else{"-mios-simulator-version-min=16.0"};
            assert!(std::process::Command::new("xcrun").args(["--sdk",sdk,"metal","-c","-fno-fast-math",minimum,source,"-o"]).arg(&air).status().unwrap().success(),"Phase4 Metal compile failed");
            assert!(std::process::Command::new("xcrun").args(["--sdk",sdk,"metallib"]).arg(&air).arg("-o").arg(&library).status().unwrap().success(),"Phase4 Metal link failed");
        } else {
            std::fs::write(&library,[]).expect("empty unavailable Phase4 library marker");
            println!("cargo:warning=Optional offline Metal compiler unavailable; Phase4 live shader diagnostic disabled");
        }
        let obj=out.join("platinum_game_metal.o");
        let archive=out.join("libplatinum_game_metal.a");
        let path=std::process::Command::new("xcrun").args(["--sdk",sdk,"--show-sdk-path"]).output().unwrap();
        assert!(path.status.success());let sdk_path=String::from_utf8(path.stdout).unwrap();
        assert!(std::process::Command::new("xcrun").args(["--sdk",sdk,"clang","-target",triple,"-isysroot",sdk_path.trim(),"-fobjc-arc","-fblocks","-O2","-Wall","-Wextra","-c","src/platinum_game_metal.m","-o"]).arg(&obj).status().unwrap().success());
        assert!(std::process::Command::new("xcrun").args(["--sdk",sdk,"ar","rcs"]).arg(&archive).arg(&obj).status().unwrap().success());
        println!("cargo:rustc-link-search=native={}",out.display());
        println!("cargo:rustc-link-lib=static=platinum_game_metal");
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=UIKit");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
    }
    // Official release builds may send player reports to the project's server (reports/mod.rs).
    println!("cargo:rerun-if-env-changed=NVF_OFFICIAL_BUILD");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/nvforever.ico");
        // Common Controls 6, so the system's dialogs before the window (rfd's Task Dialog: the
        // reports popup's own button words) are the current ones. `heapType` SegmentHeap: the
        // default heap gave memory back to the system in one go under its lock, a 17-21 ms
        // stall of every allocating thread at some cell crossings
        // (docs/design/streaming-hitches.md section 3.6). Nothing else changes.
        res.set_manifest(MANIFEST);
        res.compile().expect("embedding the program icon (needs the Windows SDK's rc.exe)");
    }
}
