# Verified Scientific Proof Appendix: Weakly Reversible Mass-Action Global Attractor Conjecture - Local Inner Regime (3-Species Cycle)

- **Source Module**: `examples/v31_crnt_global_attractor.vxl` (`module_sha256`: `6f798d020d3d17467d44a01e814e4fd84076debe8910295c5a5f9c4a6f7a3e5e`)
- **Proof Witness**: `examples/witnesses/v31_crnt_global_attractor.witness.v1.json` (`witness_sha256`: `291b463fca79bba443cc291d6b09bf4a98d0b7faea9a2a249a10fbd354d494c6`)
- **Independent Checker**: `vexil-kernel-1.0` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `Hz`
- **Conservation Laws**: `law crnt_mass_balance`
- **Runtime-Guarded C-ABI Kernels**: `arrhenius_rate` (1 `pre` guards), `crnt_dx1`, `crnt_dx2`, `crnt_dx3`, `classify_crnt_attractor` (5 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `stoichiometric_mass_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `crnt_total_mass_balance_umol` verified: sum(c_i * q_i) = 0 (4 terms) |
| `lyapunov_crnt_2d_simplex` | Certified-Inner-Regime (Outward IEEE-754) | `LyapunovContractionWitness` | n=2: ||LL^T-P||_F<=7.85e-17, ||A^TP+PA+Q||_F<=6.71e-16, lmin(P)>=0.2109, lmax(P)<=0.2109, r_e=9.9900e-1, r_box=7.0569e-1 |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v31_crnt_global_attractor.witness.v1.json --source examples/v31_crnt_global_attractor.vxl
```
