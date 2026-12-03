# Language Target Instructions

- Start with the target's binding entrypoint at `spec/<language>.md`, then read only the core contracts relevant to the change. `IMPLEMENTING.md` describes adding a target and changing its claim.
- Binding documents record language-specific public decisions, not a second account of core semantics or private implementation structure. Preserve the required source and artifact topology declarations and their independent enforcement.
- Core specs, schemas, compatibility cases, and the conformance-adapter contract are the portable inputs and the authority for behavior. A new target studies the Python implementation's internal design, weighs it strongly, and improves on it where it can; reference-harness internals supply no design. `IMPLEMENTING.md` states both rules.
- Do not alter an oracle to accommodate an implementation defect. Change the affected portable contract and executable evidence together only when intended behavior changes.
- Prove portable behavior with compatibility cases. Read the target's `TESTING.md` before changing tests: it ranks the other seams. Follow root verification policy and report any database-backed checks that could not run.
