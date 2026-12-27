# Execution Authority Contract (`m-execution-authority`)

Execution Authority governs actor selection, scope, capture and joins.

## Terms

- **Principal** — the application-supplied pairing of one Subject Identity and one Database Authorization.
- **Subject Identity** — the nonempty application subject string read from a Principal and preserved verbatim.
- **Database Login Identity** — the provider-authenticated login captured by an opened Database runtime. Its audit projection uses the reserved `db-login:` prefix.
- **Database Authorization** — an immutable provider-owned value that describes the database privilege context paired by a Principal. Core treats this value as opaque.
- **Actor Identity** — the provider-neutral identity projection carried into planning: either a Subject Identity or a Database Login Identity.
- **Execution Actor** — the immutable authority captured by an Execution Scope: either a Subject Identity paired with Database Authorization or a Database Login Identity using the runtime login's existing authority.
- **Execution Scope** — the explicit, runtime-affine capability through which work is invoked. It captures exactly one Execution Actor for its lifetime.
- **Capture** — fixing the invoking Execution Scope's immutable Execution Actor as the transaction's actor.

## Principal contract

Read each Principal component once at scope creation. Capture immutable
values without retaining the Principal. Compare subjects by exact string
equality without trimming, folding, normalizing, parsing or reinterpretation.

Reject public subjects beginning with the exact `db-login:` prefix.
Construct login identities exclusively from provider-authenticated
runtime information.

## Database Authorization contract

Database Authorization is an opaque, immutable provider value. Core may retain it, compare it for equality, and pass it back to the provider; core MUST NOT inspect provider syntax or derive privileges from it.

The provider defines how a Database Authorization value is created and how it configures a checked-out connection. A provider MUST bind the value into the session before admitting application work under the associated Subject Principal. Failure to establish that authorization is a begin failure: no application callback runs and no transaction actor is captured.

Two Database Authorization values are equal only under the defining provider's value equality. Values originating from different opened Database runtimes MUST NOT be treated as interchangeable merely because their diagnostic representations match.

The database-login mode carries no caller-supplied Database Authorization. It uses the provider-authenticated login authority already owned by the opened runtime.

## Execution Actor equality

An Execution Actor is equal to another exactly when:

1. their identity modes and identity values are equal; and
2. both use database-login mode, or both carry equal Database Authorization values.

Equality MUST NOT consult mutable session state, ambient process state, thread locals, task locals, or callback nesting.

## Scope creation and use

Require an explicit Execution Scope for every database operation.
Never infer a Principal from ambient state. Derive a scope from an opened
runtime by supplying a complete Principal or, for infrastructure callers,
explicitly selecting database-login mode. Omission selects neither.

An Execution Scope is affine to the opened Database runtime that created it. Using it with another runtime MUST be refused before checkout or callback entry. A scope captures immutable values at creation and MUST NOT observe later mutation of caller-owned inputs. Deriving a scope's transaction options or read policy (`m-execution` *Read routing*) preserves its captured authority and acquires nothing.

Closing a Database runtime invalidates its scopes according to the database lifecycle contract. Scope existence does not extend runtime lifetime.

One exception is admitted. A binding MAY have a runtime closed by ownership alone: every holder able to start work on it, whether root, scope, stream or any other, shares in keeping it open, and it closes when the last of them is gone. A runtime so closed is out of every caller's reach, so no scope of it is left to invalidate. A binding that offers any other way to close an opened runtime, or that lets a holder able to start work outlast one, MUST NOT rely on this exception.

## Transaction capture

On each outer unit-of-work attempt, the runtime MUST establish the selected authorization before beginning application work. A transaction whose begin succeeded runs as the invoking scope's Execution Actor.

The captured actor is immutable for the transaction's lifetime, including retries. Each retry attempt re-establishes the same captured actor on its newly acquired connection. A retry MUST NOT re-read ambient or caller-mutated identity state.

No transaction actor exists when checkout, authorization setup, or transaction begin fails. Such a failure remains the existing boundary-begin failure and MUST NOT be reported as an authority mismatch.

Standalone operations execute under their invoking scope's actor for their acquisition. They MUST apply the same provider authorization setup and cleanup obligations as transactional operations, but they do not create joinable transaction state.

## Join authority

An unqualified join is a call made through the active Execution Scope without independently selecting another scope. It reuses the enclosing transaction actor by construction.

A binding that hands application code the active transaction as an explicit value, rather than finding it from ambient state, makes that transaction's existing attempt directly available. A call made through that value is an unqualified join by construction and carries the transaction's own actor, access mode and options, so steps 3 to 5 of the refusal order below have nothing to compare. Such a binding has no entrypoint call that joins: an outer entrypoint invoked while the same execution owner's transaction is active asks for a second boundary, which the binding MAY refuse before acquiring anything. Core names the join refusals as concepts and outcomes; each binding owns the error codes it reports them with.

An explicitly scoped joining call retains its own captured scope actor even when it enters code already inside a transaction. Implementations MUST NOT overwrite that selected actor with the active transaction actor before checking equality.

A joining call is admitted only if its selected actor equals the transaction's captured actor. Equal values from independently derived scopes MUST be accepted; object identity and scope identity are not authority criteria.

The mandatory join refusal order is:

1. verify that the active transaction may be joined by the current execution owner under `m-unit-work`;
2. verify that the active transaction is not rollback-only (`m-execution` *Attempts*);
3. compare the joining Execution Actor with the transaction's captured actor and refuse unequal actors as **authority mismatch**;
4. compare the joining entrypoint's access mode with the transaction's and refuse a different mode as **access-mode mismatch** (`m-execution` *Read-only transactions*);
5. compare the transaction options that entrypoint takes and apply the existing option-conflict rule; and
6. enter the joined body.

Refusal precedes all database work for the joined body and leaves the
enclosing transaction and actor in place. Changing Principal or Database
Authorization requires a new outer boundary after this one settles.

## Provider binding and revocation

A provider MUST apply subject authorization after checkout and before transaction begin or standalone application work, whichever Route (`m-db-port`) serves the acquisition. It MUST scope that authorization to the single acquisition. A connection that replaces another beneath the lease — on the same route, or on the writer after a preferred acquisition fell back — carries the same captured authority and has the bound authorization installed before it is admitted; a refused authorization is never a reason to fall back.

On every exit path, the provider MUST attempt to revoke subject authorization before releasing the connection. This includes successful commit, rollback, callback failure, retry, begin failure after authorization setup, cancellation, and standalone-operation completion.

A key reservation (`m-pk-gen`) is the one operation that runs under the Database Login Identity whatever Execution Actor the execution that needed keys captured. Accepting a model whose keys a KeySequence generates authorizes exactly that narrowly defined statement, on the runtime's reservation capacity (`m-db-port`), outside the application's transaction and committed on its own; it installs no subject authorization, elevates nothing the application's transaction runs, and offers no general privileged-execution interface. The application's own statements keep the captured authorization and whatever row-level policies apply to it, so an application role needs no privilege on the sequence.

Apply `m-db-port` cleanup outcomes. Failed authorization revocation
**MUST** prevent ordinary return. The provider **SHOULD** invalidate
the connection. Report `release-unconfirmed` if invalidation cannot be
confirmed. Cleanup failures appear in lifecycle diagnostics without
changing settled outcomes.

## Diagnostics and confidentiality

Lifecycle diagnostics MAY identify Principal mode and a safe Principal representation, and the portable routing roles an acquisition requested and landed on (`m-execution-lifecycle` *Resource events*). They MUST NOT serialize endpoints, hosts, Database Authorization values, provider credentials, role-setting SQL, authentication tokens, or secrets.

Providers SHOULD expose stable, non-secret reason categories for authorization setup and revocation failures. Diagnostic rendering MUST NOT be used for Execution Actor equality.

## Non-goals

This module does not define application authentication, user directories, permission policy, row-level-security rules, provider role names, credential rotation, connection-pool implementation, or logging redaction beyond the confidentiality boundary above. It defines the portable authority values and lifecycle invariants those mechanisms must respect.
