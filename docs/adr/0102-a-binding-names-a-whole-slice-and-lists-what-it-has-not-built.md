# A binding names a whole slice and lists what it has not built

A language binding's manifest names one canonical slice and may add `unclaimed`,
a list of the modules and feature tags it has not built, which narrows that
slice's claim ([slices.md](../../core/spec/slices.md) *Adopting a slice*;
[language-spec-template.md](../../core/spec/language-spec-template.md)). Before
this decision a binding claimed exactly its slice, so a target could not record
a claim until it had built all of it.

A second target reaches a slice over many tickets, and each should prove what
it has built while the rest is still missing. The target still means to reach
the same slice as the binding that came first. Stating the distance from that
end point in one list keeps the destination visible, and each implementation
ticket shortens the list as it proves capabilities.

- **The list follows cases, not the module graph**
  ([slices.md](../../core/spec/slices.md#adopting-a-slice)). Work can then be
  cut by concept: a plain entity's writes can be claimed while temporal writes
  are not, although the unit of work depends on them.
- **An entry is a canonical module or a feature tag a member case carries**
  ([language-spec-template.md](../../core/spec/language-spec-template.md)).
  Module identity is already a tag on each case, so one list covers both
  grains. Refusing any other entry keeps a misspelling from passing as a
  narrowing that removes nothing, and refusing slice tags keeps one entry from
  unclaiming a whole slice, since every member case carries its slice's tag.
- **Topology and lifecycle follow the canonical claim**, so a binding declares
  its full structure from its first commit and narrowing a claim cannot erode
  a topology obligation.
- **The key is optional**
  ([language-spec-template.md](../../core/spec/language-spec-template.md)), so
  a binding that claims its whole slice writes nothing new.

A second, smaller canonical slice was rejected. Both targets end at the same
features, and every milestone of every target would need its own canonical
claim in `slices.md` and its own tags on the corpus. Restating a narrowed
`caseTags` filter in each binding was rejected because it copies the canonical
claim and can drift from it. The key is not named `deferred`, because a
`deferred` module in `modules.md` carries the opposite rule: no active module
may depend on it, while this list allows exactly that dependency. The slice and
adapter contracts already said "unclaimed" for what a claim leaves out.
