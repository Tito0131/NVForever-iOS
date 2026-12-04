//! iOS-only Bevy smoke application; desktop binary remains unchanged.
#[cfg(target_os = "ios")]
fn main() -> bevy::app::AppExit {
    nvforever::ios_smoke::run()
}

#[cfg(not(target_os = "ios"))]
fn main() {
    eprintln!("mojave-ios is an iOS-only test application");
}
