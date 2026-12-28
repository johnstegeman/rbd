import sys, yaml, relate
from collections import defaultdict

# ---- the queries under test (copied verbatim into docs/design/readiness.md) ----
DIRECT = """(
    EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' }
 OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
 OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' }
)"""
READY = f"""
MATCH (i:Issue {{status: 'open'}})
WHERE NOT EXISTS {{ MATCH (b:Issue)-[:BLOCKS]->(i) WHERE b.status <> 'closed' }}
  AND NOT EXISTS {{ MATCH (i)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }}
  AND NOT EXISTS {{ MATCH (g:Gate)-[:GATES]->(i) WHERE g.state <> 'passed' }}
  AND NOT EXISTS {{ MATCH (p:Issue)-[:PARENT_OF*1..]->(i)
                   WHERE p.status <> 'closed' AND {DIRECT.replace('(p)','(p)')} }}
  AND NOT EXISTS {{ MATCH (:Issue {{status: 'deferred'}})-[:PARENT_OF*1..]->(i) }}
RETURN i.name AS id
ORDER BY id
"""
REASONS = f"""
MATCH (b:Issue)-[:BLOCKS]->(i:Issue {{status: 'open'}}) WHERE b.status <> 'closed'
RETURN i.name AS issue, 'blocker' AS kind, b.name AS ref
UNION ALL
MATCH (i:Issue {{status: 'open'}})-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed'
RETURN i.name AS issue, 'awaiting' AS kind, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue {{status: 'open'}}) WHERE g.state <> 'passed'
RETURN i.name AS issue, 'gate' AS kind, g.name AS ref
UNION ALL
MATCH (p:Issue)-[:PARENT_OF*1..]->(i:Issue {{status: 'open'}})
WHERE p.status <> 'closed' AND {DIRECT}
RETURN DISTINCT i.name AS issue, 'ancestor' AS kind, p.name AS ref
UNION ALL
MATCH (p:Issue {{status: 'deferred'}})-[:PARENT_OF*1..]->(i:Issue {{status: 'open'}})
RETURN DISTINCT i.name AS issue, 'deferred_ancestor' AS kind, p.name AS ref
"""
BLOCKED_BY = """
MATCH (b:Issue)-[:BLOCKS]->(i:Issue) WHERE i.status <> 'closed' AND b.status <> 'closed'
RETURN i.name AS issue, b.name AS ref
UNION ALL
MATCH (i:Issue)-[:WAITS_FOR]->(a:Issue) WHERE i.status <> 'closed' AND a.status <> 'closed'
RETURN i.name AS issue, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue) WHERE i.status <> 'closed' AND g.state <> 'passed'
RETURN i.name AS issue, g.name AS ref
"""
OPEN = "MATCH (i:Issue {status: 'open'}) RETURN i.name AS id ORDER BY id"

def run(c, cy):
    cur = c.cursor(); cur.execute(cy); return cur.fetchall()

def build(case):
    c = relate.connect(":memory:")
    cur = c.cursor()
    for i, st in case.get('issues', {}).items():
        cur.execute("CREATE (:Issue {name: $n, status: $s})", {"n": i, "s": st})
    for w in case.get('wisps', []):
        cur.execute("CREATE (:Wisp {name: $n, status: 'open'})", {"n": w})
    for g in case.get('gates', []):
        cur.execute("CREATE (:Gate {name: $n, state: $s})", {"n": g['id'], "s": g['state']})
    def edge(rel, a, b, la=None, lb=None):
        la = la or ("Wisp" if a in case.get('wisps', []) else "Issue")
        lb = lb or ("Wisp" if b in case.get('wisps', []) else "Issue")
        cur.execute(f"MATCH (a:{la} {{name: $a}}), (b:{lb} {{name: $b}}) CREATE (a)-[:{rel}]->(b)", {"a": a, "b": b})
    for ch, p in case.get('parents', {}).items(): edge("PARENT_OF", p, ch)
    for a, b in case.get('blocks', []): edge("BLOCKS", a, b)
    for a, b in case.get('waits_for', []): edge("WAITS_FOR", a, b)
    for a, b in case.get('related', []): edge("RELATED", a, b)
    for a, b in case.get('discovered_from', []): edge("DISCOVERED_FROM", a, b)
    for g in case.get('gates', []): edge("GATES", g['id'], g['gates'], "Gate", "Issue")
    return c

def main(path):
    cases = yaml.safe_load(open(path))
    bad = 0
    for case in cases:
        c = build(case)
        ready = [r['id'] for r in run(c, READY)]
        reasons = defaultdict(set)
        for r in run(c, REASONS): reasons[r['issue']].add((r['kind'], r['ref']))
        blocked = {k: sorted(v) for k, v in reasons.items()}
        opens = [r['id'] for r in run(c, OPEN)]
        exp_blocked = {k: sorted(tuple(x) for x in v) for k, v in case['blocked'].items()}
        ok = ready == sorted(case['ready']) and blocked == exp_blocked \
             and sorted(ready + list(blocked)) == opens and not set(ready) & set(blocked)
        bb = defaultdict(set)
        for r in run(c, BLOCKED_BY): bb[r['issue']].add(r['ref'])
        want_bb = {k: {ref for kind, ref in v if kind in ('blocker', 'awaiting', 'gate')} for k, v in case['blocked'].items()}
        want_bb = {k: v for k, v in want_bb.items() if v}
        got_bb = {k: v for k, v in bb.items() if case['issues'].get(k) == 'open'}
        ok = ok and got_bb == want_bb
        print(("ok  " if ok else "FAIL"), case['name'])
        if not ok:
            bad += 1
            print("  ready   got", ready, "want", sorted(case['ready']))
            print("  blocked got", blocked); print("  blocked want", exp_blocked)
            print("  open", opens)
    print(f"{len(cases)-bad}/{len(cases)} passed"); sys.exit(1 if bad else 0)
if __name__ == "__main__": main(sys.argv[1])
