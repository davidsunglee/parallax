# Transaction errors distinguish propagation from translation

A closure that catches an optimistic conflict can decide that the caller
must approve a new price. Replaying that decision could complete a purchase
the caller declined. Yet propagating the same failure through `?` should
still allow [automatic retry](../../../../core/spec/m-auto-retry.md).

`From<parallax::Error>` lets the framework return an application error but
says nothing about which errors the application chooses to propagate.
Looking down an error's source chain would mistake a business decision
that keeps a diagnostic for propagation. Comparing codes would accept
an unrelated conflict. [TransactionError](../../spec/execution.md#transactions)
therefore asks the application to expose the original failure explicitly.
A custom error type needs one more implementation. Applications using
`parallax::Error` directly already have it.

**Python prior art.** The [Python transaction runner](../../../python/packages/parallax-core/src/parallax/core/_execution/_transaction/_runner.py)
classifies the escaping exception after rollback. Rust adopts that timing
and uses the trait to preserve failure identity across typed conversions.
