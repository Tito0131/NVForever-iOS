# Stage 7: source reliability review

Reviewed the accumulated renderer, transform, skinning, shadow candidate,
visibility, indexed game sync, menu pacing and SGSR2 interfaces. Checked
reexports, optional resources, existing buffer and component types, and
fallback paths against the current branch.

Repairs:
- Quiet-menu scheduling now requires the thermal runtime resource, so minimal
  menu-only test apps do not attempt to initialize the input/time-dependent
  idle system. Normal game startup retains its existing plugin requirements.
- Focus and application lifecycle events reset menu dwell, preventing immediate
  re-entry into reduced cadence after resume.
- Sparse dirty transform admission now counts unread orphan/removal events as
  well as changed transforms, avoiding unbounded serial work on streaming
  transitions while retaining the original parallel fallback.
- Shadow candidate rollback no longer populates the persistent active set.

Apple guidance:
https://developer.apple.com/documentation/xcode/scheduling-cpu-work-efficiently
https://developer.apple.com/videos/play/tech-talks/110147/
https://developer.apple.com/documentation/apple-silicon/tuning-your-code-s-performance-for-apple-silicon/

This is a source review, not a successful compilation. No native CI was
started, per the requested deferral. Full cross-stage compilation, shader
validation, device lifecycle testing and thermal measurement remain open.
