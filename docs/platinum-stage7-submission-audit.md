# Stage 7: Metal command submission review

Apple references:
- https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html
- https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/Drawables.html
- https://developer.apple.com/documentation/metal/resource-synchronization

Findings and changes:
- Combine post-graph late-output materialization with screenshot/readback finalization, in order, in a single encoder/submit. No extra encoder if no deferred draw exists.
- Keep the normal empty-submit fallback: wgpu may need to flush pending queue writes and callbacks even with no explicit command buffers. A successful late present can discharge that flush, but a missed drawable cannot.
- Preserve graph submit before late drawable acquisition. Do not acquire the drawable earlier solely to consolidate submissions.
- Keep shared camera encoder and direct drawable rendering opt-in pending native compatibility and timing measurements. Fewer buffers alone are not proof of improvement.
- No explicit GPU completion wait added.

Validation status: source review only; native compilation, GPU timing, screenshot/readback, resize and lifecycle regression tests remain outstanding. On a frame which previously took the late-direct readback fallback, the change removes one explicit queue submission; it does not establish a measured reduction in native Metal commits or energy.
