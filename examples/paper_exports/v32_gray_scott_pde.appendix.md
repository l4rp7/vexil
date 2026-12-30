# Verified Scientific Proof Appendix: 1D Gray-Scott Reaction-Diffusion PDE: Exact Sylvester Trivial-State Stability & Pearson Bifurcation

- **Source Module**: `examples/v32_gray_scott_pde.vxl` (`module_sha256`: `c403d7419ff9ae368588b5f342611c24d60fd9c569ed786637ba7b513fcd1ae4`)
- **Proof Witness**: `examples/witnesses/v32_gray_scott_pde.witness.v1.json` (`witness_sha256`: `d583445d6102fd7aef13b1d67b09f524c802b83e12c267742c09b7ed41311e35`)
- **Independent Checker**: `vexil-kernel-1.1` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `Hz`
- **Conservation Laws**: `law laplacian_stencil_conservation`
- **Runtime-Guarded C-ABI Kernels**: `classify_gray_scott_pde` (6 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `laplacian_zero_sum_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `periodic_laplacian_stencil_balance` verified: sum(c_i * q_i) = 0 (3 terms) |
| `gray_scott_trivial_sylvester_psd` | Kernel-Proved (Exact `i128`, 0 float axioms) | `ExactIntegerSylvesterPSD` | Exact i128 Sylvester PSD `gray_scott_trivial_state_neg_jacobian_1000x` (2x2, 0 float axioms): d1=40, d2=4000 > 0 |
| `pearson_saddle_node_discriminant` | Certified-Inner-Regime (Outward Interval) | `IntervalEnclosureWitness` | Outward-rounded interval enclosure certified: [1.990000e-2, 1.404762e-1] subset [1.000000e-2, 2.500000e-1] |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v32_gray_scott_pde.witness.v1.json --source examples/v32_gray_scott_pde.vxl
```
