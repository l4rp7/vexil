# Verified Scientific Proof Appendix: Baggett-Trefethen / Waleffe 3-Mode Subcritical Shear-Flow Transition (Re=20)

- **Source Module**: `examples/v31_shear_flow_basin.vxl` (`module_sha256`: `1394aaa71100a062d2d5ff960b690ff1ab3462267e7679d5de75aea18b0b6633`)
- **Proof Witness**: `examples/witnesses/v31_shear_flow_basin.witness.v1.json` (`witness_sha256`: `08a148630d21f236d385a9f782c5df5ae73493181c44ff948cdee888c4fe328b`)
- **Independent Checker**: `vexil-kernel-1.0` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `N`, `Pa`, `mps`
- **Conservation Laws**: `law shear_nonlinear_energy_conservation`
- **Runtime-Guarded C-ABI Kernels**: `reynolds_number` (4 `pre` guards), `rhs_u`, `rhs_v`, `rhs_w`, `perturbation_energy`, `classify_shear_flow_basin` (3 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `advection_energy_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `nonlinear_advection_energy_point_3_5_7` verified: sum(c_i * q_i) = 0 (3 terms) |
| `lyapunov_shear_re20` | Certified-Inner-Regime (Outward IEEE-754) | `LyapunovContractionWitness` | n=3: ||LL^T-P||_F<=6.85e-13, ||A^TP+PA+Q||_F<=1.00e-13, lmin(P)>=3.3333, lmax(P)<=2110.0000, r_e=1.9329e-4, r_box=4.4311e-6 |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v31_shear_flow_basin.witness.v1.json --source examples/v31_shear_flow_basin.vxl
```
