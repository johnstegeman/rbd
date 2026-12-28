import sys, yaml, relate
from collections import defaultdict, deque

LOAD = [
 ("blocks",    "MATCH (a:Issue)-[:BLOCKS]->(b:Issue) RETURN a.name AS a, b.name AS b"),
 ("waits_for", "MATCH (a:Issue)-[:WAITS_FOR]->(b:Issue) RETURN a.name AS a, b.name AS b"),
 ("parents",   "MATCH (a:Issue)-[:PARENT_OF]->(b:Issue) RETURN a.name AS a, b.name AS b"),
]
def run(c, cy, p=None):
    cur = c.cursor(); cur.execute(cy, p) if p else cur.execute(cy); return cur.fetchall()

def prec_edges(blocks, waits_for, parents):
    es = set()
    for a, b in blocks: es.add((a, b))
    for w, x in waits_for: es.add((x, w))      # awaited precedes waiter
    for p, c in parents: es.add((p, c))
    return es

def adj(es):
    g = defaultdict(list)
    for a, b in es: g[a].append(b)
    for k in g: g[k].sort()
    return g

def reach_path(g, start, goal):
    """BFS, neighbours in ascending id order, first discovery wins. start..goal inclusive."""
    if start == goal: return [start]
    prev = {start: None}; q = deque([start])
    while q:
        n = q.popleft()
        for m in g.get(n, []):
            if m in prev: continue
            prev[m] = n
            if m == goal:
                path = [m]
                while prev[path[-1]] is not None: path.append(prev[path[-1]])
                return path[::-1]
            q.append(m)
    return None

def would_cycle(es, new):
    """new = precedence edge (u, v). Cycle iff v reaches u. Returns [u, v, ..., ] without repeating u."""
    u, v = new
    if u == v: return [u]
    path = reach_path(adj(es | {new}), v, u)
    return None if path is None else [u] + path[:-1]

def sccs(es):
    g = adj(es); nodes = sorted(set(g) | {b for _, b in es})
    index, low, on, st, out, n = {}, {}, set(), [], [], [0]
    def strong(v):
        index[v] = low[v] = n[0]; n[0] += 1; st.append(v); on.add(v)
        for w in g.get(v, []):
            if w not in index: strong(w); low[v] = min(low[v], low[w])
            elif w in on: low[v] = min(low[v], index[w])
        if low[v] == index[v]:
            comp = []
            while True:
                w = st.pop(); on.discard(w); comp.append(w)
                if w == v: break
            out.append(sorted(comp))
    for v in nodes:
        if v not in index: strong(v)
    return out

def validate(es):
    g = adj(es); reports = []
    for comp in sccs(es):
        lo = comp[0]
        if len(comp) == 1 and (lo, lo) not in es: continue
        inside = {(a, b) for a, b in es if a in comp and b in comp}
        gi = adj(inside)
        if (lo, lo) in es: reports.append([lo]); continue
        # BFS from lo itself gives the same tie-break as the attempt rule:
        prev = {lo: None}; q = deque([lo]); found = None
        while q and not found:
            x = q.popleft()
            for y in gi.get(x, []):
                if y == lo: found = x; break
                if y not in prev: prev[y] = x; q.append(y)
        path = [found]
        while prev[path[-1]] is not None: path.append(prev[path[-1]])
        reports.append(path[::-1])
    return sorted(reports)

def load_graph(g):
    c = relate.connect(":memory:"); cur = c.cursor()
    ids = set()
    for k in ('blocks', 'waits_for', 'related', 'discovered_from', 'extra_parents'):
        for a, b in g.get(k, []): ids |= {a, b}
    for ch, p in g.get('parents', {}).items(): ids |= {ch, p}
    wisps = set(g.get('wisps', []))
    for i in sorted(ids):
        cur.execute(f"CREATE (:{'Wisp' if i in wisps else 'Issue'} {{name: $n, status: 'open'}})", {"n": i})
    def edge(rel, a, b):
        la = "Wisp" if a in wisps else "Issue"; lb = "Wisp" if b in wisps else "Issue"
        cur.execute(f"MATCH (a:{la} {{name: $a}}), (b:{lb} {{name: $b}}) CREATE (a)-[:{rel}]->(b)", {"a": a, "b": b})
    for a, b in g.get('blocks', []): edge("BLOCKS", a, b)
    for a, b in g.get('waits_for', []): edge("WAITS_FOR", a, b)
    for a, b in g.get('related', []): edge("RELATED", a, b)
    for a, b in g.get('discovered_from', []): edge("DISCOVERED_FROM", a, b)
    for ch, p in g.get('parents', {}).items(): edge("PARENT_OF", p, ch)
    for p, ch in g.get('extra_parents', []): edge("PARENT_OF", p, ch)
    loaded = {k: [(r['a'], r['b']) for r in run(c, q)] for k, q in LOAD}
    return c, loaded

def attempt(loaded, att):
    t, a, b = att['type'], att['from'], att['to']
    if t in ('related', 'discovered_from'): return 'ok'
    if t == 'parent_of':
        if (a, b) in loaded['parents']: return 'ok'
        if any(c == b for _, c in loaded['parents']): return {'error': 'second_parent'}
        new = (a, b)
    elif t == 'blocks':
        if (a, b) in loaded['blocks']: return 'ok'
        new = (a, b)
    else:
        if (a, b) in loaded['waits_for']: return 'ok'
        new = (b, a)
    es = prec_edges(loaded['blocks'], loaded['waits_for'], loaded['parents'])
    cyc = would_cycle(es, new)
    return 'ok' if cyc is None else {'cycle': cyc}

def main(path):
    doc = yaml.safe_load(open(path)); bad = 0
    for case in doc['attempts']:
        _, loaded = load_graph(case['graph'])
        got = attempt(loaded, case['attempt']); want = case['expect']
        ok = got == want
        if ok and isinstance(got, dict) and 'cycle' in got:
            # consistency with the sweep: after forcing the edge in, validation reports it
            t = case['attempt']; a, b = t['from'], t['to']
            new = {'blocks': (a, b), 'parent_of': (a, b), 'waits_for': (b, a)}[t['type']]
            es = prec_edges(loaded['blocks'], loaded['waits_for'], loaded['parents']) | {new}
            ok = any(set(got['cycle']) <= set(comp) for comp in sccs(es) if len(comp) > 1 or (comp[0], comp[0]) in es)
        print(("ok  " if ok else "FAIL"), "attempt", case['name'])
        if not ok: bad += 1; print("  got", got, "want", want)
    for case in doc['validate']:
        _, loaded = load_graph(case['graph'])
        es = prec_edges(loaded['blocks'], loaded['waits_for'], loaded['parents'])
        got = validate(es); ok = got == sorted(case['cycles'])
        want_pe = case.get('parent_errors')
        if want_pe is not None:
            kids = defaultdict(list)
            for p, c in loaded['parents']: kids[c].append(p)
            got_pe = sorted([c, sorted(ps)] for c, ps in kids.items() if len(ps) > 1)
            ok = ok and got_pe == sorted([[c, ps] for c, ps in want_pe])
        print(("ok  " if ok else "FAIL"), "validate", case['name'])
        if not ok: bad += 1; print("  got", got, "want", sorted(case['cycles']))
    total = len(doc['attempts']) + len(doc['validate'])
    print(f"{total-bad}/{total} passed"); sys.exit(1 if bad else 0)
if __name__ == "__main__": main(sys.argv[1])
