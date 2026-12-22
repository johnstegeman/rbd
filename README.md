# rbd (relate beads)

A small, graph-native issue tracker for AI-supervised development, built on [relate](https://github.com/relatedb/relate), Neo4j's embedded openCypher database.

rbd keeps the core of what [beads](https://github.com/steveyegge/beads) offers for agent workflows: issues, typed dependency edges, a computed list of what is ready to work on, claims, gates, memories and exchange through GitHub. Issues are stored as one markdown note each in a relate store, so the data is readable, diffable and mergeable with ordinary git, and relate answers the graph questions.

## Status

Design phase. There is no installable tool yet. The first step is a spike to confirm the language and how rbd links relate.

## Documentation

- [Product requirements](docs/design/prd.md)
- [Implementation specification](docs/design/implementation-spec.md)
- [Architecture decision records](docs/ADRs/)

## Contributing

Read `AGENTS.md` first. It describes the conventions, including when a change needs an architecture decision record.

## License

Not yet chosen.
