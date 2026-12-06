# A new language target studies the Python implementation

A new language target designs its internals from the Python implementation as
well as from the core specification, schemas, compatibility corpus, and
conformance-adapter contract. It studies each Python decision and the
measurement or constraint behind it, gives that decision strong weight, and
improves on it where the target can. [IMPLEMENTING.md](../../IMPLEMENTING.md)
*Adding a language target* states the rule. This supersedes ADR 0016 in part:
its "only" no longer holds, and its reasons for keeping the reference harness
out of every target's design still do.

ADR 0016 kept each target independent by limiting its inputs to the portable
contracts. That was written before any target had been optimized. Python has
since been through several rounds of runtime and memory work that shaped its
canonical data structures, its processing paths, its batching, and its
in-memory representations. None of that is portable behavior, so the core
specification does not carry it, and a target that read only the contracts
would rediscover each result by measuring again or ship without it.

The portable contracts remain the authority for behavior, and the public API
remains each target's own decision, recorded in its binding. Studying Python
does not make it an oracle: where its code and a core contract disagree, the
disagreement is resolved explicitly in the contract or in the code. The
reference harness stays outside every target's design for ADR 0016's reason. It
validates the corpus and was never shaped by an ORM's demands.

Copying Python's structure into each target was rejected. Its idioms answer to
Python's object model and runtime, and a target's type system can often make a
representation smaller or a path more direct. Keeping ADR 0016's rule was
rejected because the cost of rediscovering measured decisions falls on every
new target, while the independence it protected is already guarded by the
corpus and by each binding's own public decisions.
