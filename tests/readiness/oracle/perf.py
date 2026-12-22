import relate, random, time, sys
import run_ready as R
random.seed(7)
N = int(sys.argv[1])
c = relate.connect(":memory:"); cur = c.cursor()
ids = [f"p-{i:05d}" for i in range(N)]
st = lambda: random.choices(['open','closed','in_progress','deferred'],[60,25,10,5])[0]
rows = [{"n": i, "s": st()} for i in ids]
cur.execute("UNWIND $rows AS r CREATE (:Issue {name: r.n, status: r.s})", {"rows": rows})
# hierarchy: every 10th issue is an epic with 8 children; some grandchildren
par = []
for e in range(0, N-10, 10):
    for k in range(1, 9): par.append({"a": ids[e], "b": ids[e+k]})
    par.append({"a": ids[e+1], "b": ids[e+9]})
bl = []
for _ in range(int(N*0.4)):
    a, b = random.sample(range(N), 2)
    if a < b: bl.append({"a": ids[a], "b": ids[b]})   # a<b keeps it acyclic
for rel, rs in (("PARENT_OF", par), ("BLOCKS", bl)):
    cur.execute(f"UNWIND $rows AS r MATCH (a:Issue {{name: r.a}}), (b:Issue {{name: r.b}}) CREATE (a)-[:{rel}]->(b)", {"rows": rs})
gs = [{"g": f"g-{i}", "s": random.choice(['pending','passed','failed']), "t": ids[random.randrange(N)]} for i in range(N//20)]
cur.execute("UNWIND $rows AS r CREATE (:Gate {name: r.g, state: r.s})", {"rows": gs})
cur.execute("UNWIND $rows AS r MATCH (g:Gate {name: r.g}), (i:Issue {name: r.t}) CREATE (g)-[:GATES]->(i)", {"rows": gs})
for name, q in (("ready", R.READY), ("reasons", R.REASONS)):
    t = time.time(); r = R.run(c, q); print(N, name, len(r), "rows", f"{(time.time()-t)*1000:.0f} ms")
ready = {r['id'] for r in R.run(c, R.READY)}
blocked = {r['issue'] for r in R.run(c, R.REASONS)}
opens = {r['id'] for r in R.run(c, R.OPEN)}
print("partition holds:", ready | blocked == opens and not ready & blocked)
