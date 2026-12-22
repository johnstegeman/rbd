import os, sys, tempfile, shutil, yaml, relate
os.environ["RELATE_SNAPSHOT_FORMAT"] = "markdown"
import run_ready as R
cases = yaml.safe_load(open('../cases.yaml'))
bad = 0
for case in cases:
    d = tempfile.mkdtemp()
    # build in a markdown-backed directory store, close (checkpoint), reopen, query
    orig = relate.connect
    p = os.path.join(d, "s")
    relate.connect = lambda *_a, **_k: orig(p)
    try:
        c = R.build(case); c.close()
    finally:
        relate.connect = orig
    shutil.rmtree(os.path.join(p, '.relate'), ignore_errors=True)
    c = orig(p)  # rebuilt from the notes alone
    ready = [r['id'] for r in R.run(c, R.READY)]
    from collections import defaultdict
    reasons = defaultdict(set)
    for r in R.run(c, R.REASONS): reasons[r['issue']].add((r['kind'], r['ref']))
    blocked = {k: sorted(v) for k, v in reasons.items()}
    exp = {k: sorted(tuple(x) for x in v) for k, v in case['blocked'].items()}
    ok = ready == sorted(case['ready']) and blocked == exp
    if not ok: bad += 1; print("FAIL", case['name'], ready, blocked)
    c.close(); shutil.rmtree(d)
print("markdown store, .relate removed, rebuilt from notes:", len(cases)-bad, "/", len(cases))
