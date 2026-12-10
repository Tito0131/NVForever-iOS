# Stage 7: post-processing audit

Apple references:
- https://developer.apple.com/documentation/xcode/measuring-the-gpus-use-of-memory-bandwidth
- https://developer.apple.com/documentation/metal/setting-load-and-store-actions/
- https://developer.apple.com/videos/play/tech-talks/111373/
- https://developer.apple.com/documentation/xcode/optimizing-gpu-performance

Use separate SGSR2 conversion entry points with literal raw-depth selection,
so the compiler can remove the experimental branch from the normal path.
Both use the same math, resource layout and workgroup size. The raw pipeline
is compiled only on opt-in; the normal pipeline is always available. The
existing environment switch is unchanged. No claim about actual compiler
output or GPU timing until native profiling.

Full-output coverage now requires exact viewport and texture dimensions.
Restrict spatial identity bypass, late spatial admission, marked alpha fusion,
depth expansion elision and full-output grade fusion to that contract as
applicable. Marked screens retain the established fallback where appropriate.
No changes to output resolution, reconstruction taps, temporal history math,
anti-aliasing, or FSR/DLSS paths.

The depth and grading savings remain conditional on the existing conservative
effect whitelist. Native shader compilation, visual comparison and GPU
counter measurements remain outstanding.
