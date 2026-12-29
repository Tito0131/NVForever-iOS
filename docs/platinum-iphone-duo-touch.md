# Adaptive stock touch layout

The candidate enables landscape-left, landscape-right and upright portrait; the shipping branch remains unchanged. Standard wide landscape keeps the existing Classic geometry. Scene viewports with width/height <= 1.75 receive a bottom-anchored two-group deck that uses logical points and current safe area. The same code covers the outer and inner displays and mirrored stock layouts.

Left: Wait/Ammo, Pip-Boy/Light, Fire/Gyro, movement stick/Grab/POV. Right: Pause/VATS, Jump/Aim, Sneak, Reload/ADS+Fire. The stick reservation includes the full 0.65-diameter hit radius. Buttons have 8-point horizontal and 24-point vertical gaps, with a 26-point caption allowance. The ordinary action target is proportional to available short edge, capped at 64 points; the stick is 1.8x and ADS+Fire 1.5x the normal target. Small Split View windows may reduce targets further.

Custom moved centers, saved profiles, layout mirroring, button visibility, and scale overrides are preserved. Custom enlarged or moved controls are not forcibly redistributed and can overlap if intentionally placed that way. Caption widths and long combat/ammo labels adapt to compact geometry. Safe-area-only changes invalidate both touch capture and the retained presentation cache.

Source regression checks exercise folded/unfolded landscape and portrait, small scenes, safe-area changes, mirrored and stock/custom identification. Physical-device qualification remains required, including HUD/menu placement, the optional utility tray and auto-move target, actual system safe area, and fold/rotation continuity.
