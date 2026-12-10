# Stage 7: resource lifetime audit (initial pass)

Apple guidance:
- https://developer.apple.com/documentation/metal/reducing-the-memory-footprint-of-metal-apps
- https://developer.apple.com/documentation/xcode/analyzing-the-memory-usage-of-your-metal-app
- https://developer.apple.com/videos/play/wwdc2022/10106/

Separate live resource ranges from high-water allocation capacity. Skin uploads
now end at the highest allocated live joint, with incremental maximum tracking
and a single recomputation on potential maximum removal. Existing joint
offsets and double-buffer ordering are preserved; uniform binding padding is
still included in allocation size. Retain capacity to avoid streaming churn.
No claim of reducing resident memory: this reduces logical upload traffic.
Interior gaps remain, and no compaction or GPU buffer shrinking is attempted.

The texture cache already evicts entries unused for three frames. Persistent
depth history has a separate owner and source-rectangle identity; SGSR2 compute
bind groups have bounded slots. No blanket cache eviction introduced.
Peak RSS growth alone does not establish a leak. Actual live footprint and
Metal Resource Events should be compared during repeated cell travel and menus.

Native compilation and runtime measurements remain deferred.
