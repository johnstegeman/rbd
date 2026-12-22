# Readiness oracle (verification only)

Throwaway Python scripts used to verify docs/design/readiness.md against real
relate (relate-db 1.7.0). They are not product code and not part of CI; the
Rust tests in step 4 consume `../cases.yaml` and `../cycles.yaml` directly.

    pip install relate-db==1.7.0 pyyaml
    python3 run_ready.py  ../cases.yaml          # 37 readiness cases, in-memory store
    python3 run_cycles.py ../cycles.yaml         # 31 cycle cases (edges loaded through Cypher)
    python3 run_md_rebuild.py                    # same cases on a markdown store rebuilt from notes
    python3 perf.py 10000                        # timing at N issues (run from this folder)

`run_ready.py` holds the final Cypher (READY, REASONS, BLOCKED_BY); `run_cycles.py`
holds the reference cycle algorithm the Rust code must match.
