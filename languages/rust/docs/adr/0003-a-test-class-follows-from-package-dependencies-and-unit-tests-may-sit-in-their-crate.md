# A test's class follows from its package's dependencies, and unit tests may sit in their crate

A Rust test's scheduling class is derived from what its package depends on: a
dependency on a class's fixture crate, or on none for `dbfree`. Unit tests may
also be compiled into the crate they test. The
[Rust testing map](../../TESTING.md#placement) places both, and the
[Rust binding](../../spec/rust.md) §7 states how the topology check holds them.

Rust has no test markers and no collection hook, and nextest selects by
package, binary or name, so a class has to be carried by one of those. A
dependency is the only one the compiler checks: a test cannot use the fixture
without declaring it, so a test that reaches the resource cannot land in
another class. That is core's derived classification, which Python gets from
its fixture closure. The class is stated once, as a manifest dependency, and
everything else that names it can be checked against that statement.
Classifying by a module name and a name pattern was rejected: the class would
be authored, so every test would need checking against what it uses.

The dependency closes one direction only. A `dbfree` test could still reach a
database by calling the adapter with an address of its own, so the database
class brings a guard on that call with it, as Python's does. The cost is
granularity: the package is the unit of classification, so a surface holding
two classes holds two small packages.

Rust can test an item private to a crate only from inside that crate. Keeping
every unit test under `tests/unit/` would either make items public for tests
alone or compile each test file in with a `#[path]` attribute, which puts a
brittle relative path in every source file. Both were rejected: a test compiled
into its crate keeps a module's interface at `pub(crate)`, at the cost of a
second place unit tests can live.
