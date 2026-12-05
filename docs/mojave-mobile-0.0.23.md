# Mojave 0.0.23 mobile-first iteration

Baseline: b53cb2d41cbe601266ac4d0f6d741a03450f05fb, 0.0.22, user reported gameplay running. Preserve shared gameplay and data formats.

- iOS camera look uses the prior viewer's nominal 0.005 radians per logical point (2.5 times shared 0.002 default); preserves existing input ownership, gameplay gates and user sensitivity. Cursor lock is not required on iOS. Device verification pending.
- Enables the existing mobile touch paths for terminal, companion, dialogue, barter, maintenance, pause settings and lockpick. Preserves canonical game actions and rules. Touch layouts persist in NVFOREVER_HOME. Not all menus yet redesigned.
- Vigor opens in review mode on iOS and presents all seven SPECIAL attributes with minus/plus buttons, points remaining and Done. Existing engine allocation rules still enforce bounds and completeness. 3D machine remains; new UI overlay is not yet device tested.
- iOS defaults to 60 FPS limit, not a guaranteed frame rate. Existing saved settings can override defaults. No change to world rendering quality, physics timestep or upstream quest rules. Real frame duration and process memory headroom logged every ten seconds (up to 720 samples per launch) to Mojave-Engine-Diagnostics.txt. GPU-specific profiling, dynamic resolution, thermal policy and menu-by-menu qualification remain future work.
