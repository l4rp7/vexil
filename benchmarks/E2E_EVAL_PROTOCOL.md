# End-to-End Unseen LLM Evaluation Protocol (`examples/e2e_llm_eval.py`)

## Purpose
This harness addresses the central critique of self-authored compiler evals: measuring whether **unseen, off-the-shelf LLMs** solve fresh scientific & math tasks more reliably or concisely with Vexil (`vexil sci-exec --receipt-mode compact`) vs. raw Python 3 (`python3 -c`), with full raw JSONL transcripts logged for inspection (including failures).

## Suite Composition (24 Unseen Tasks)
None of these 24 tasks appear in `examples/v4_100task_eval.py`:
- **18 valid tasks** across 8 domains: Math (`math.lin.solve`, `math.lin.eig_sym`, `math.iv.krawczyk`, `math.ode.hopf_l1`), Statistics (`stat.test.fdr_bh`, `stat.ols.fit`), Physics (`phys.ode.rk4_harmonic`, `phys.thermo.carnot`, `phys.unit.convert`), Chemistry (`chem.mass.molar`, `chem.ph.buffer`), Biology (`bio.kin.mm`, `bio.seq.gc`), Signal (`sig.snr.db`, `sig.win.hann`), Climate (`clim.co2.forcing`, `clim.albedo.eq`), and Materials (`mat.hall.petch`).
- **6 adversarial traps**: singular matrix (`U05`), non-symmetric matrix (`U06`), negative p-value (`U09`), below absolute zero (`U13`), negative Arrhenius temperature (`U16`), and unphysical Bragg angle `95°` (`U24`).

## Verified Ground-Truth Oracle Baseline (`--verify-oracles`)
Measured live against `vexil 4.3.0` (`--receipt-mode compact`) and `python3` (`tiktoken:o200k_base`):

| Metric | Vexil `4.3.0` (`--receipt-mode compact`) | Python 3 (`python3 -c`) |
|---|---:|---:|
| Ground-truth oracle pass (18 valid + 6 traps) | **24 / 24** | 24 / 24 |
| Reference code tokens | **601** | 703 (`1.17×` more) |
| Reference round-trip tokens (code + output/receipt) | 1,477 | 1,052 |

*(Note: Oracle verification confirms the harness and ground-truth references are bug-free; live LLM Pass@1 numbers must come from running external models with your API key below.)*

## Running Live Models
```bash
# OpenAI-compatible API
OPENAI_API_KEY=... python3 examples/e2e_llm_eval.py --provider openai --model gpt-4.1-mini --out eval_openai.jsonl

# Google Gemini API
GEMINI_API_KEY=... python3 examples/e2e_llm_eval.py --provider gemini --model gemini-2.5-flash --out eval_gemini.jsonl
```
Each run writes one JSON record per task containing exact emitted IR/Python, stdout/stderr, correctness boolean, code tokens, and round-trip tokens.
