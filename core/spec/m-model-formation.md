# m-model-formation — Deterministic Model Formation

Formation explicitly composes module-owned Rule Sets and compilers.
The runner depends only on `m-metamodel`, imports no contributors and
owns no semantic rule or Issue Code. Contributors depend on both modules.

All bindings follow the manifest's ownership and invocation order.
At run time the composition root supplies an immutable Formation Manifest
(contract data) and a Formation Profile (implementations). The contributor
interfaces, profile checks and contract failures below apply to this mode.
[Fixed composition](#fixed-composition) enforces the corresponding
invariants at compile time.

Neither mode permits discovery, import-time registration, decorators,
entry points, plugins, ambient registries or mutable contributor lists.

## Contributor interfaces

The following interfaces are exact. `ModuleIdentity` is a canonical
`m-<slug>` identity from the core module catalog.

```text
FormationManifestEntry
  owner: ModuleIdentity
  rule_set: FixedResolver | Required | Absent
  issue_codes: immutable set<IssueCode>
  compiler: MetadataCompilerRequirement
          | ModelCompilerRequirement(FacetKey<?>)
          | Absent
  required_modules: immutable set<ModuleIdentity>
  required_facets: immutable set<FacetKey<?>>

FormationManifest
  entries: nonempty immutable sequence<FormationManifestEntry>

ModelRuleSet
  owner: ModuleIdentity
  issue_codes: immutable set<IssueCode>
  validate(candidate: CandidateMetamodel)
    -> immutable sequence<MetamodelIssue>

MetadataCompiler
  owner: ModuleIdentity = m-metamodel
  compile(candidate: CandidateMetamodel) -> CompiledMetadata

ModelCompiler<T>
  owner: ModuleIdentity
  facet_key: FacetKey<T>
  requires: immutable set<FacetKey<?>>
  compile(metadata: CompiledMetadata,
          required_facets: immutable mapping<FacetKey<?>, object>) -> T

FormationProfile
  rule_sets: immutable sequence<ModelRuleSet>
  metadata_compiler: MetadataCompiler
  model_compilers: immutable sequence<ModelCompiler<?>>
```

`required_facets` contains exactly the compiler's declared `requires` keys.
Each returned value is immutable and is installed only under its compiler's
`facet_key`. Rule sets emit issues only; compilers emit facets only. A compiler
cannot return an issue sequence, metadata patch, or partial Entity update.

The fixed foundational resolver is owned by `m-metamodel` and is not a profile
contributor. Its exact collaboration result is:

```text
ResolutionResult =
    Resolved(candidate: CandidateMetamodel)
  | Rejected(issues: nonempty immutable sequence<MetamodelIssue>)

resolve(unresolved: UnresolvedMetamodel) -> ResolutionResult
```

## Authoritative formation manifest

Catalog completeness is measured against this manifest, never against the
runtime objects that happen to be supplied. The manifest is the authoritative
closed set for the normalized metamodel contract. A runtime Formation Profile
is complete only when its contributors match every required row and no other
row. The table below is the normative content of the Formation Manifest. Each
runtime's composition root supplies that content as immutable identity/code/
facet/dependency data separately from the Formation Profile; the runner never
derives manifest entries from contributor objects.

| Owner | Rule set | Complete owned Issue Codes | Compiler / facet | Required modules | Required facets |
|---|---|---|---|---|---|
| `m-metamodel` | fixed resolver, not a supplied Rule Set | `metamodel-invalid-entity-identity`, `metamodel-duplicate-entity-identity`, `metamodel-unresolved-entity-reference`, `metamodel-entity-reference-not-expressible`, `metamodel-unresolved-attribute-reference`, `metamodel-unresolved-relationship-reference`, `metamodel-local-member-collision`, `metamodel-temporal-member-reserved`, `metamodel-primary-key-missing`, `metamodel-primary-key-multiple`, `metamodel-primary-key-index-noncanonical`, `metamodel-invalid-index-identity`, `metamodel-index-identity-duplicate`, `metamodel-index-empty`, `metamodel-index-attribute-missing`, `metamodel-index-attribute-not-local`, `metamodel-index-attribute-duplicate`, `metamodel-index-temporal-attribute`, `metamodel-as-of-dimension-duplicate`, `metamodel-as-of-attribute-missing`, `metamodel-as-of-attribute-owner`, `metamodel-as-of-attribute-type`, `metamodel-as-of-attribute-noncanonical`, `metamodel-as-of-attribute-duplicate` | mandatory Metadata Compiler; no facet | none | none |
| `m-pk-gen` | required | `pk-gen-key-sequence-conflict`, `pk-gen-key-sequence-subtype-override` | none | `m-metamodel`, `m-model-formation` | none |
| `m-inheritance` | required | `inheritance-cycle`, `inheritance-missing-root`, `inheritance-concrete-without-abstract-root`, `inheritance-concrete-subtype-with-children`, `inheritance-missing-concrete-subtype`, `inheritance-strategy-redeclared`, `inheritance-missing-tag-value`, `inheritance-duplicate-tag-value`, `inheritance-tag-on-concrete-subtype-strategy`, `inheritance-tph-root-table-required`, `inheritance-tph-descendant-table-forbidden`, `inheritance-tpcs-abstract-table-forbidden`, `inheritance-tpcs-concrete-table-required`, `inheritance-primary-key-missing`, `inheritance-primary-key-multiple`, `inheritance-temporality-not-root-owned`, `inheritance-optimistic-locking-not-root-owned`, `inheritance-persistence-not-root-owned`, `inheritance-layout-not-root-owned`, `inheritance-member-shadowing`, `inheritance-materialization-key-collision` | `InheritanceFacet` under `FacetKey(m-inheritance)` | `m-metamodel`, `m-model-formation` | none |
| `m-storage-layout` | required | `storage-layout-column-collision`, `storage-layout-document-member-column-override`, `storage-layout-index-over-document-member` | `StorageLayoutFacet` under `FacetKey(m-storage-layout)` | `m-metamodel`, `m-model-formation`, `m-inheritance`, `m-relationship` | `FacetKey(m-inheritance)`, `FacetKey(m-relationship)` |
| `m-value-object` | required | `value-object-empty`, `value-object-containment-cycle`, `value-object-many-nullable`, `value-object-nesting-too-deep` | none; accepted occurrences are expanded by the Metadata Compiler after validation | `m-metamodel`, `m-model-formation` | none |
| `m-relationship` | required | `relationship-join-source-invalid`, `relationship-join-target-invalid`, `relationship-join-type-mismatch`, `relationship-cardinality-join-mismatch`, `relationship-reverse-cycle`, `relationship-reverse-not-defining`, `relationship-reverse-inconsistent`, `relationship-defining-duplicate`, `relationship-order-on-to-one`, `relationship-order-attribute-invalid` | `RelationshipFacet` under `FacetKey(m-relationship)` | `m-metamodel`, `m-model-formation` | none |
| `m-temporal-read` | none | none | `TemporalFacet` under `FacetKey(m-temporal-read)` | `m-metamodel`, `m-model-formation`, `m-inheritance` | `FacetKey(m-inheritance)` |
| `m-concurrency` | required | `concurrency-multiple-version-attributes`, `concurrency-temporal-explicit-version` | `ConcurrencyFacet` under `FacetKey(m-concurrency)` | `m-metamodel`, `m-model-formation`, `m-inheritance`, `m-temporal-read` | `FacetKey(m-inheritance)`, `FacetKey(m-temporal-read)` |

An owner named here owns its complete Issue Code set exclusively. The owning
module's specification defines each rule's semantics. A rule moves between
owners only by changing this manifest and both affected module specifications
together. The fixed resolver owns every `metamodel-*` code; the formation
runner owns none.

Every manifest owner and required module MUST be present in the module catalog
with matching dependency edges.

## Fixed composition

A binding whose contributors are composed when the binding is compiled supplies
no Formation Profile object, so it has no profile to drift-check. It discharges
the invariants the drift checks and contract codes guard by construction:

- Each owner's Issue Codes are a closed set that only that owner can emit, and a
  check in the binding's own test suite shows each set equals the owner's
  manifest row less the codes the binding never raises. A binding never raises
  a code when it derives the fact the code checks rather than reading it from a
  declaration, or when every frontend it offers refuses the code's input
  before formation, by its types or by the descriptor schema. The binding's
  specification lists each such code with its reason, and the check reads that
  list.
- A contributor's result has a type that admits only its owner's issues or its
  owner's facet, so no undeclared code, foreign issue, or wrong facet can be
  returned.
- A contributor cannot fail except by returning issues; a defect it could raise
  is a defect of the binding, not a formation outcome.
- Issues equal under `(code, location, related)` are one issue, as Descriptor
  Violations are, rather than a contract failure.
- Contributors are invoked in the invocation order below, and a Rule Set
  reads only the modules its manifest row requires.

Such a binding may add its Model Compilers in stages. Until a facet has its
first reader in the binding, the accepted Metamodel holds no value for it;
every facet the binding builds is still installed before the Metamodel is
published, and publication stays atomic.

## Profile drift checks

Before resolution, a runner that receives a Formation Profile validates the complete profile against the
manifest in this exact order:

1. The Metadata Compiler is present exactly once and owned by `m-metamodel`.
2. Rule Set owner presence and absence match the manifest exactly.
3. Each Rule Set's `issue_codes` equals its manifest set exactly.
4. Every Issue Code is nonempty kebab-case and begins with the owner's catalog
   stem after `m-`.
5. No Issue Code is owned by more than one row.
6. Model Compiler owner/key presence and absence match the manifest exactly.
7. Every compiler key is unique and its owner matches the manifest.
8. Every required facet key is declared, and the dependency graph of compiler
   keys is acyclic.
9. Required module and facet edges match the manifest.

The first failing step raises `formation-profile-drift` except where the closed
error table below assigns a more specific code. Manifest row order is the table
order above and makes drift diagnostics deterministic.

## Invocation and ordering

Formation is single-publication even if an implementation parallelizes pure
work. Observable invocation and failure selection follow this deterministic
order:

1. Drift-check the complete Formation Profile. Fixed composition has no
   profile and skips this step.
2. Invoke the fixed resolver exactly once.
3. If resolution returns issues, canonical-sort them and raise one
   `MetamodelValidationError`; invoke no Rule Set or compiler.
4. Invoke Rule Sets sequentially in manifest order, skipping rows without one.
   Each Rule Set is invoked exactly once with the same Candidate Metamodel.
5. Under run-time composition, validate every returned issue against that
   Rule Set's declared set and reject duplicate issue identities. Fixed
   composition holds each declared set by construction and collapses equal
   issues into one. Then canonical-sort the aggregate.
6. If the aggregate is nonempty, raise one `MetamodelValidationError`; invoke
   no compiler.
7. Invoke the Metadata Compiler exactly once.
8. Invoke Model Compilers in topological facet-dependency order. When two are
   simultaneously eligible, ascending owner Module Identity breaks the tie.
9. After every compiler succeeds, atomically construct the Metamodel from the
   exact Compiled Metadata object and complete facet mapping.

An implementation MAY execute independent rule sets or compilers concurrently
only if it reproduces the same returned issue order, compiler eligibility, and
failure selection as this sequence. No partial Metamodel, facet set, hub state,
class binding, or export cache is published.

## Validation and contract errors

`MetamodelValidationError` contains one nonempty immutable, canonically ordered
sequence of `MetamodelIssue`. It represents invalid model input only.

Unexpected contributor behavior is a different supported failure, a formation
contract failure, which reports:

```text
code: Formation Contract Code
owner: ModuleIdentity | absent
cause: exception | absent
```

The Code column below defines the complete set of Formation Contract Codes.

| Failure | Code | Owner | Cause |
|---|---|---|---|
| Profile structure or manifest mismatch without a more specific code | `formation-profile-drift` | offending owner when known | preserved when raised while reading a contributor contract |
| Invalid owner prefix or malformed declared/emitted code | `formation-issue-code-invalid` | Rule Set owner, or `m-metamodel` for resolver output | absent |
| Resolver or Rule Set emits a well-formed code outside its declared complete set | `formation-issue-undeclared` | `m-metamodel` for resolver output; otherwise Rule Set owner | absent |
| Two emitted issues share `(code, location, related)` | `formation-issue-duplicate` | second emitter | absent |
| Required compiler/facet key is absent | `formation-facet-missing` | required owner when known | absent |
| Compiler/facet key occurs more than once | `formation-facet-duplicate` | duplicated owner | absent |
| Resolver raises instead of returning `ResolutionResult` | `formation-resolver-failed` | `m-metamodel` | original exception preserved |
| Resolver returns a value other than the closed `ResolutionResult`, a mutable issue collection, or an issue/value of the wrong semantic type | `formation-resolver-result-invalid` | `m-metamodel` | absent |
| Rule Set raises instead of returning its issue sequence | `formation-rule-set-failed` | Rule Set owner | original exception preserved |
| Rule Set returns a mutable collection or an element other than `MetamodelIssue` | `formation-rule-set-result-invalid` | Rule Set owner | absent |
| Metadata or Model Compiler raises, returns the wrong facet, or reaches an impossible state | `formation-compiler-failed` | compiler owner | original exception preserved when one exists |

Preserving a cause means retaining the original exception object where the host
language permits and using native exception chaining. Contract errors never
become Metamodel Issues or validation errors.

For resolver and Rule Set results, immutability is part of the return type, not
an implementation preference. A foreign-owner or malformed Issue Code is
`formation-issue-code-invalid`; a well-formed owner-local but undeclared code is
`formation-issue-undeclared`. A compiler that returns a mutable/wrong-type value,
the wrong facet type, or a facet under the wrong key is
`formation-compiler-failed`. No arbitrary callback exception escapes the runner.

## Facet ownership

Each compiler owns its immutable facet over the sole Compiled Metadata
graph. Preserve declaration identities and provenance without copying
the graph or modifying local Metadata. A facet MAY index its own derived
values. Consumers reach facets through their owners. `m-metamodel`
depends on none of them.
