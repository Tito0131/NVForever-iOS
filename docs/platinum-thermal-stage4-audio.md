# Stage 4 — audio DSP isolation
Build 446's UUID-matched profile contains 287 audio callback stacks and 74
inclusive Reverb::wet stacks (25.8% of sampled audio callback activity,
1.7% of all 4330 Mojave samples). These are not energy or wall-time shares.

Existing behavior: per-source stereo reverb, sixteen independent feedback combs
and eight serial allpasses. Pan, voice filtering, sample rate conversion,
category volume, limiter, stop/declick and device switching are not changed.
A shared room bus would alter per-source timing, pan, attenuation or voice
cut-at-end, so it was not substituted.

Implemented:
- Exact-zero late-network startup bypass. The early tap and input low-pass
  continue every frame. The zeroed late rings need not advance until their
  first nonzero delayed input: their relative delay is invariant to rotation.
  After activation the network always runs through the original tail duration.
- ARM64 NEON candidate processes four independent comb filter coefficient
  calculations in parallel while retaining separate delay lengths, damping,
  feedback state, scalar accumulation order and FTZ threshold. Allpass
  processing is unchanged. The scalar reference remains available. No new
  allocations, locks or threads are introduced in the per-sample code.
- iOS startup selects vector_reverb in Mojave-Benchmark.json and logs the
  actual selected DSP mode. Default scalar until equivalence and device
  power tests establish a gain; the zero-network startup optimization is
  always active. Vector loads/stores are fixed four-float arrays.
- Regression tests compare eager vs delayed-start across all 30 presets,
  and scalar vs SIMD using deterministic mixed input and complete tails at
  8, 22.05 and 48 kHz on ARM64. Tests are added but unexecuted.

Validation: compare identical audio-heavy save, settings, brightness, device
temperature, route and gameplay, vector_reverb=false vs true with other
benchmark settings held fixed. Check underruns, tail/cut timing, clipping,
CPU callback stacks and Apple power impact. SIMD packing/gather overhead
may offset arithmetic savings; do not enable by default until measured.
No IPA requested or launched.

References:
https://developer.apple.com/accelerate/
https://developer.apple.com/documentation/apple-silicon/porting-your-audio-code-to-apple-silicon
https://developer.apple.com/documentation/apple-silicon/tuning-your-code-s-performance-for-apple-silicon/
