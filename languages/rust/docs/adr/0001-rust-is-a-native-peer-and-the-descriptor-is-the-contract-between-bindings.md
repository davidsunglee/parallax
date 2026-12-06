# Rust is a native peer, and the descriptor is the contract between bindings

The Rust binding is written in Rust against the core specification and the
compatibility corpus. It calls no Python and shares no engine with the Python
binding. Python and Rust processes are expected to serve the same tables at the
same time, and what they agree on is the shared descriptor
([m-descriptor](../../../../core/spec/m-descriptor.md)): each binding builds its
model from it or checks a model compiled in its own language against it.

The first Rust users are long-running asynchronous services. A binding in their
own language gives them native types and async database access, and its public
API can be idiomatic Rust rather than Python's spelled in Rust. Parity needs no
shared engine: the compatibility corpus grades each binding against the same
cases as that binding claims them. The Rust internals still start from the
Python design
([ADR 0101](../../../../docs/adr/0101-a-new-language-target-studies-the-python-implementation.md)).

A wrapper that calls the Python binding across a foreign-function interface was
rejected. It puts an interpreter inside every Rust service and offers a
synchronous engine
([Python ADR 0005](../../../python/docs/adr/0005-python-v1-is-sync-only-on-psycopg3.md))
to callers that are asynchronous throughout.

One engine shared by both bindings was rejected. It would replace a Python
implementation that several rounds of measurement have shaped, to buy a parity
the corpus is there to prove of each binding. Sharing the descriptor instead
keeps what the bindings have in common in a serialized document with a schema
and corpus cases of its own.
