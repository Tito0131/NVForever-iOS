//! iOS entry to the shared NVForever game, not the legacy viewer.
#[cfg(target_os = "ios")]
fn main() -> bevy::app::AppExit { nvforever::ios_platform::run() }
#[cfg(not(target_os = "ios"))]
fn main() { eprintln!("Mojave is an iOS application"); }
