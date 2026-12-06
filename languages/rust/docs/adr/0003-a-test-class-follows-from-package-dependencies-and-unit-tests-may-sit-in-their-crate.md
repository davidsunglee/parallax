# A test's class follows from its package's dependencies, and unit tests may sit in their crate

A Rust test's scheduling class is derived from what its package depends on.
Each class resource gets a fixture crate of its own under `tests/_support/`,
and a test package that depends on that crate is in that class; one that
depends on none is in `dbfree`. Tests compiled into a crate, in a
`#[cfg(test)]` module, belong to the unit surface. The
[Rust testing map](../../TESTING.md) places both, and the
[Rust binding](../../spec/rust.md) §7 states how the topology check holds them.

Rust has no test markers and no collection hook, and nextest selects by
package, binary or name, so a class has to be carried by one of those. A
dependency is the only one the compiler checks: a test cannot use the fixture
without declaring it, so a test that reaches the resource cannot land in
another class. That is core's derived classification, which Python gets from
its fixture closure. The class is stated once, as a manifest dependency; the
package's directory and name repeat it, and each nextest profile's filter is
derived from the fixture crates, so the topology check can hold all four
together. Classifying by a module name and a name pattern was rejected: the
class would be authored, so every test would need checking against what it
uses.

The dependency closes one direction only. A `dbfree` test could still reach a
database by calling the adapter with an address of its own, so the database
class brings a guard on that call with it, as Python's does. The cost is
granularity: the package is the unit of classification, so a surface holding
two classes holds two small packages.

Rust can test an item private to a crate only from inside that crate. Keeping
every unit test under `tests/unit/` would either make items public for tests
alone or compile each test file in with a `#[path]` attribute, which puts a
brittle relative path in every source file. Both were rejected. Tests compiled
into their crate keep a module's interface at `pub(crate)`, need no fixture
crate, and are therefore `dbfree`; `tests/unit/` remains for unit tests that
need no private access.
