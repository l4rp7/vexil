# Verified Scientific Proof Appendix: Planar CR3BP Earth-Moon L4 Trojan Stability & Jacobi Constant Enclosure

- **Source Module**: `examples/v31_cr3bp_l4_stability.vxl` (`module_sha256`: `ce7154d35a5b79b0356294496605286095deca5b8e40ac5a09a9382be25af2a7`)
- **Proof Witness**: `examples/witnesses/v31_cr3bp_l4_stability.witness.v1.json` (`witness_sha256`: `9ae4148190e5199a71e9c4b58f2936827800f71c02d1570463cb45e2b1fdee81`)
- **Independent Checker**: `vexil-kernel-1.0` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `km`
- **Conservation Laws**: `law cr3bp_mass_fraction`
- **Runtime-Guarded C-ABI Kernels**: `cr3bp_omega` (2 `pre` guards), `jacobi_constant` (2 `pre` guards), `cr3bp_ax`, `cr3bp_ay`, `classify_l4_trojan_stability` (4 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `mass_fraction_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `earth_moon_mass_fraction_1e10` verified: sum(c_i * q_i) = 0 (3 terms) |
| `jacobi_l4_box_enclosure` | Certified-Inner-Regime (Outward Interval) | `IntervalEnclosureWitness` | Outward-rounded interval enclosure certified: [2.934104e0, 3.043009e0] subset [2.900000e0, 3.080000e0] |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v31_cr3bp_l4_stability.witness.v1.json --source examples/v31_cr3bp_l4_stability.vxl
```
