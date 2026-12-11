# portable-rust-e2aef55bf17e5ade

- Data version: `45.0.2`
- Engine fingerprint: `e2aef55bf17e5ade`
- Schema version: `3`
- Build CI run: `48695071564` (all 4 platforms passed)
- Clean payload scan: `0` host-path or attribution hits across all 4 ZIP archives and binaries

## SHA-256

```text
fef7199d031cae2a1e2be3324187170426b9690f625f2dfa898cb91b711f78c2  portable-rust-darwin-arm64.zip
fe75a173fe8fb19ce898d995ec917bbdc76377982a9aae2a676168e7707fcae6  portable-rust-linux-arm64.zip
92a8600cfca99e3e78c17ab548dbd5b1ef382a2e9dd10a41bc1666a666c40264  portable-rust-linux-x86_64.zip
83cd00908ecfa357ee9be5e27d64232fe923539200b2f6104517894340706d53  portable-rust-windows-x86_64.zip
```

## Known Live-Game Bugs & Modeling Notes

- **Shotgun Chipflip (`ShotgunCrossBuff`)**: Modeled with a single-stack `+200%` cap (refreshing the 4s duration on direct weapon hits only) and the observed two-stage `N = 8 - rank` threshold (`R0 = 8` down to `R5 = 3`). The live-game unbounded stacking bug and derived-AoE `0%` status-bypass exploit (such as Blast or Acid Shells chain procs) are intentionally excluded so build recommendations and rankings stay accurate pending DE hotfix.
- **Primary Darkshot (`DamageOGWhileInvisIncreaseCrit`)**: Duration is modeled as 4s at all ranks to match live-game behavior.
