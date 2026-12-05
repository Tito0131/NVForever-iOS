//! Mobile build uses the same tested iOS engine modules without desktop compilation.
#[cfg(target_os = "ios")]
#[path = "../../nvforever/src/ios_smoke.rs"]
mod ios_smoke;
#[cfg(target_os = "ios")]
fn main() -> bevy::app::AppExit { ios_smoke::run() }
#[cfg(not(target_os = "ios"))]
fn main(){eprintln!("Mojave is an iOS application");}
