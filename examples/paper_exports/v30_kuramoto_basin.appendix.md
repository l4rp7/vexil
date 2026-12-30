# Verified Scientific Proof Appendix: 3-Node Inertial Frustrated Kuramoto Power-Grid Synchronization Basin

- **Source Module**: `examples/v30_kuramoto_basin.vxl` (`module_sha256`: `dd2ff4d2484a1297556a5b8023c68c6cc5e1c54541661fd7bc9f660d8c987db0`)
- **Proof Witness**: `examples/witnesses/v30_kuramoto_basin.witness.v1.json` (`witness_sha256`: `86ef1f439e1b792609346a14d96c4e6f6532768f32a58c855e662c23578355ce`)
- **Independent Checker**: `vexil-kernel-1.0` (zero-dependency De Bruijn kernel)

## 1. Formal Model & Contracts

- **Declared SI/Scientific Units**: `Hz`, `N`, `J`, `W`
- **Conservation Laws**: `law power_balance`
- **Runtime-Guarded C-ABI Kernels**: `thermal_coupling` (2 `pre` guards), `order_parameter_3`, `accel_node1`, `accel_node2`, `accel_node3`, `classify_kuramoto_basin` (5 `pre` guards), `equilibrium_existence_margin` (2 `pre` guards)

## 2. Kernel-Checked Proof Derivation

| Step | Tier | Rule | Kernel-Verified Claim & Residual |
| --- | --- | --- | --- |
| `power_balance_exact` | Kernel-Proved (Exact `i128`) | `ExactLinearConservation` | Exact i128 identity `active_power_balance_mW` verified: sum(c_i * q_i) = 0 (3 terms) |
| `lyapunov_kuramoto_4d` | Certified-Inner-Regime (Outward IEEE-754) | `LyapunovContractionWitness` | n=4: ||LL^T-P||_F<=3.23e-15, ||A^TP+PA+Q||_F<=1.15e-14, lmin(P)>=0.6217, lmax(P)<=4.5003, r_e=1.3874e-2, r_box=2.5759e-3 |
| `thermal_existence_margin` | Certified-Inner-Regime (Outward Interval) | `IntervalEnclosureWitness` | Outward-rounded interval enclosure certified: [1.759661e0, 3.200000e0] subset [1.750000e0, 3.300000e0] |

## 3. Trust Boundary (`#print axioms` Equivalent)

| Axiom / Assumption | Classification |
| --- | --- |
| `ieee754_round_nearest_even` | Certified-Inner-Regime Mathematical Axiom |

## 4. Independent Replay Command

```bash
vexil kernel-check examples/witnesses/v30_kuramoto_basin.witness.v1.json --source examples/v30_kuramoto_basin.vxl
```
