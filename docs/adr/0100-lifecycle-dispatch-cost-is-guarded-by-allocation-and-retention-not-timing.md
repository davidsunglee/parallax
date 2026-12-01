# Lifecycle dispatch cost is guarded by allocation and retention, not timing

Execution Lifecycle dispatch has no standing timing instrument. Its cost is
guarded by the Python suite's allocation and retention proofs: an unobserved
read, flush, or transaction allocates nothing and keeps nothing alive, a
declined root costs only its permitted opening, and a completed root, retried
transaction, or run of sequential roots leaves no lifecycle object alive. These
proofs are exact, so a regression fails them on any host.

This supersedes only the Python performance budgets in
[ADR 0060](0060-execution-observability-is-transient-and-provider-driven.md):

- the reproducible baseline it required for three lightweight production-style
  handlers;
- the 5 microsecond p95 dispatch target, the 5 percent p50 end-to-end target,
  and the 10 percent p95 end-to-end target, together with their role as a
  ratchet for later implementations;
- the performance budgets in its list of what language suites prove.

The timing budgets and the ratchet are withdrawn. The rest of ADR 0060 stands,
including its allocation and memory-retention requirements.

## Rationale

Nothing in the repository is enforced against elapsed time. Every CI job runs on
a floating runner label, and reports gate nothing. A timing budget could
therefore be published, but never held.

The baseline never had stable timings. Three consecutive runs on one machine
disagreed by 40 percent at p50 on the unobserved variant. The method being
applied tolerates a few percent between runs of the same code. The gap stayed
open as deferred-ledger entry D-94 until the report was retired.

Macro performance belongs to the cost class. Its memory gates are derived from
a retained capture and block in CI
([testing](../../TESTING.md#ci-and-cost-evidence)). Lifecycle dispatch needs no
second, timing-only measurement beside it.

## Alternatives

A quiet-machine baseline, kept as an unenforced report, was rejected. It would
publish one host's timings as a budget that no check can hold. It would also
have to be re-established on every runner change.

Enforcing the budgets on a pinned runner was rejected. The repository has no
pinned runner, and adopting one for a single feature would make its timing the
only elapsed-time gate in the project.
