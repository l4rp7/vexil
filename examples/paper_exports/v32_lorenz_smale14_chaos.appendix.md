# Verified Scientific Proof Appendix: Lorenz-63 Strange Attractor: Smale 14th Problem Krawczyk Equilibrium & Exact Sylvester Stability

- **Source Module**: `examples/v32_lorenz_smale14_chaos.vxl` (`module_sha256`: `bf554de573fd3767d3b56b17774883475eacc7c5648c65aca5453029bb0628f2`)
- **Proof Witness**: `examples/witnesses/v32_lorenz_smale14_chaos.witness.v1.json` (`witness_sha256`: `5324357f290f913e5a6ba86836fdc5cceac2505ee56998e2103cfccc7295a83d`)
- **Independent Checker**: `vexil-kernel-1.1` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `Hz`
- **Conservation Laws**: `law lorenz_divergence_contraction`
- **Runtime-Guarded C-ABI Kernels**: `lor_dx`, `lor_dy`, `lor_dz`, `tan_du`, `tan_dv`, `tan_dw`, `lorenz_max_lyapunov` (7 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `lorenz_divergence_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `lorenz_phase_volume_contraction_3x` verified: sum(c_i * q_i) = 0 (4 terms) |
| `lorenz_laminar_sylvester_psd` | Kernel-Proved (Exact `i128`, 0 float axioms) | `ExactIntegerSylvesterPSD` | Exact i128 Sylvester PSD `lorenz_rho_half_lyapunov_decay` (3x3, 0 float axioms): d1=60, d2=1575, d3=252000 > 0 |
| `lorenz_wing_cplus_krawczyk` | Certified-Nonlinear-Root (Outward Krawczyk) | `KrawczykRootWitness` | n=3: K(X) strictly subset int(X) (max contraction ratio 1.4211e-6 < 1); unique nonlinear root x* in X certified |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v32_lorenz_smale14_chaos.witness.v1.json --source examples/v32_lorenz_smale14_chaos.vxl
```
