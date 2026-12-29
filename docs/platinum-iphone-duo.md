# Platinum Engine: iPhone Duo candidate

Base: platinum-aggressive-efficiency-457 at 983e282a31ce73a3b340738734717d0977d831b0. This branch isolates the potentially launch-critical lifecycle migration from the current shipping IPA.

- Scene manifest and a single UIKit scene delegate: keep the Winit/Bevy event loop and route lifecycle changes into the existing suspend/resume policy.
- Scene-owned window geometry: resize the active view, report actual local bounds and backing scale; do not force the window into main-screen dimensions.
- Low/Balanced output: retain existing 1.5x/2x requested scales on normal phone geometries; above 430,000 logical square points reduce backing scale uniformly in 1/64 steps. Native remains explicitly native. This is an initial phone-sized output budget, not a measured thermal guarantee; world render scale and FPS policy are unchanged.
- Publish safe-area snapshots from UIKit layout and inset callbacks. Touch input uses the same logical viewport, scale and insets as controls, clamps control centers without changing saved profiles, and retires prior contacts after a geometry change.
- Select the existing Xcode 27.2 build runner on this branch, requiring at least iOS 27.1 SDK, retaining iOS 16 deployment minimum.

Apple references:
- https://developer.apple.com/iphone-duo/prepare/
- https://developer.apple.com/documentation/uikit/transitioning-to-the-uikit-scene-based-life-cycle
- https://developer.apple.com/design/human-interface-guidelines/designing-for-iphone-duo

Qualification required before merging: iOS cross-target compilation, actual IPA launch on ordinary iPhone and Duo; folded/unfolded/partially folded and Split View resizing, foreground/background/reconnection, touch cancel and fresh gesture, HUD/compass and every menu (including controller and shop), save/load continuity, camera projection and framebuffer/temporal history resets, measured CPU/GPU/thermal behavior on both displays. Native output may cost substantially more GPU work. No claim of device qualification is made.
