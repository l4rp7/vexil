# Verified Scientific Proof Appendix: Schwarzschild Black Hole: Photon Sphere Krawczyk Root, Exact Shadow Identity & Redshift Enclosure

- **Source Module**: `examples/v32_schwarzschild_black_hole.vxl` (`module_sha256`: `4ec9a26f5440a2fb6a39c4748488c72ea62b842370a8b95be984f4cb03404c49`)
- **Proof Witness**: `examples/witnesses/v32_schwarzschild_black_hole.witness.v1.json` (`witness_sha256`: `4c3432d04eb659bf8d87219aecb6538f8b015769dd397ac7cf2fc38c074430d5`)
- **Independent Checker**: `vexil-kernel-1.1` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `km`
- **Conservation Laws**: `law schwarzschild_shadow_identity`
- **Runtime-Guarded C-ABI Kernels**: `gravitational_redshift` (2 `pre` guards), `trace_schwarzschild_photon` (4 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `shadow_bc_sq_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `schwarzschild_bc_squared_27m2` verified: sum(c_i * q_i) = 0 (2 terms) |
| `photon_sphere_krawczyk_root` | Certified-Nonlinear-Root (Outward Krawczyk) | `KrawczykRootWitness` | n=1: K(X) strictly subset int(X) (max contraction ratio 8.3267e-8 < 1); unique nonlinear root x* in X certified |
| `photon_ring_demag_exp_minus_pi` | Certified-Inner-Regime (Outward Interval) | `IntervalEnclosureWitness` | Outward-rounded interval enclosure certified: [4.321392e-2, 4.321392e-2] subset [4.321000e-2, 4.322000e-2] |
| `gravitational_redshift_3M_to_6M` | Certified-Inner-Regime (Outward Interval) | `IntervalEnclosureWitness` | Outward-rounded interval enclosure certified: [2.247449e-1, 7.320508e-1] subset [2.240000e-1, 7.330000e-1] |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v32_schwarzschild_black_hole.witness.v1.json --source examples/v32_schwarzschild_black_hole.vxl
```
