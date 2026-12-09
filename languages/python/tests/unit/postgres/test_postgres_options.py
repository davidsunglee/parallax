"""Immutable Postgres configuration: retention policies, endpoints, and the adapter (Docker-free).

Configuration is the half of the adapter that owns nothing. Constructing it
opens no connection, no pool, and no thread, which is what makes it safe to
build at import time, share between threads, reuse for two handles, and — for a
forking server — build before the fork and open after it. These pins grade that
resource-freedom, the validation that refuses a malformed policy BEFORE anything
is allocated, and the disclosure rule that keeps a connection string out of the
one error a caller is most likely to log.

What they do not grade is any behavior of a pool: nothing here opens one.
"""

from __future__ import annotations

import dataclasses
import threading
from typing import Any, cast

import psycopg
import pytest

from parallax.core.internal.db_port import DRIVER_MANAGED, Password
from parallax.postgres import OnDemandOptions, PoolOptions, PostgresAdapter, PostgresEndpoint

_SECRET = Password("hunter2")

# --------------------------------------------------------------------------- #
# Defaults: a starting point, stated once.                                     #
# --------------------------------------------------------------------------- #


def test_the_retaining_defaults_are_the_documented_starting_point() -> None:
    options = PoolOptions()
    assert (options.min_size, options.max_size) == (1, 10)
    assert (options.max_waiting, options.idle_timeout) == (0, 600.0)
    assert options.max_lifetime == 3600.0
    assert (options.reconnect_timeout, options.num_workers) == (300.0, 3)


def test_on_demand_exposes_no_setting_for_inventory_it_does_not_keep() -> None:
    # `min_size` and `idle_timeout` describe retained capacity, so a policy that
    # retains none has no spelling for either rather than a spelling that means
    # nothing.
    options = OnDemandOptions()
    assert options.max_size == 10
    assert not hasattr(options, "min_size")
    assert not hasattr(options, "idle_timeout")


def test_omitting_the_policy_selects_the_retaining_defaults() -> None:
    assert PostgresEndpoint("", credentials=DRIVER_MANAGED).pool == PoolOptions()


def test_the_runtime_budgets_are_the_adapter_s_and_default_to_the_documented_values() -> None:
    # One acquisition budget and one startup budget for the whole runtime, so
    # they live on the adapter rather than on a pool's retention.
    adapter = PostgresAdapter(writer=PostgresEndpoint("", credentials=DRIVER_MANAGED))
    assert (adapter.acquire_timeout, adapter.startup_timeout) == (15.0, 30.0)
    assert adapter.prepare_threshold == 5
    assert not hasattr(PoolOptions(), "acquire_timeout")
    assert not hasattr(OnDemandOptions(), "startup_timeout")


# --------------------------------------------------------------------------- #
# Validation: refused before anything is allocated.                            #
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("field", ["min_size", "max_size", "max_waiting", "num_workers"])
def test_an_integer_control_refuses_a_boolean(field: str) -> None:
    # `bool` is an `int` subclass, so `max_size=True` would otherwise configure a
    # capacity of one.
    with pytest.raises(TypeError, match=field):
        _options(**{field: True})


@pytest.mark.parametrize("field", ["min_size", "max_size", "max_waiting", "num_workers"])
def test_an_integer_control_refuses_an_integral_float(field: str) -> None:
    # Not coerced: `max_size=10.0` and `max_size=10` would be two spellings a
    # reader has to know are the same.
    with pytest.raises(TypeError, match=field):
        _options(**{field: 10.0})


def test_capacity_is_bounded_and_has_no_unlimited_sentinel() -> None:
    with pytest.raises(ValueError, match="max_size"):
        PoolOptions(max_size=0)
    with pytest.raises(ValueError, match="max_size"):
        OnDemandOptions(max_size=0)


def test_a_minimum_runs_from_zero_through_the_maximum() -> None:
    assert PoolOptions(min_size=0).min_size == 0
    assert PoolOptions(min_size=4, max_size=4).min_size == 4
    with pytest.raises(ValueError, match="min_size"):
        PoolOptions(min_size=5, max_size=4)
    with pytest.raises(ValueError, match="min_size"):
        PoolOptions(min_size=-1)


def test_the_waiting_queue_is_nonnegative_and_zero_means_uncounted() -> None:
    assert PoolOptions(max_waiting=0).max_waiting == 0
    with pytest.raises(ValueError, match="max_waiting"):
        PoolOptions(max_waiting=-1)


def test_maintenance_needs_at_least_one_worker() -> None:
    with pytest.raises(ValueError, match="num_workers"):
        PoolOptions(num_workers=0)


def _options(**overrides: object) -> PoolOptions:
    """A retaining policy built from an untyped mapping, as a caller may.

    Validation exists for values the annotations already refuse, so the pins for
    it hand the constructor what a checked call site could not: the point is the
    runtime refusal, not a second copy of the type checker's own verdict.
    """
    return PoolOptions(**cast("Any", overrides))


@pytest.mark.parametrize("field", ["idle_timeout", "max_lifetime", "reconnect_timeout"])
def test_a_duration_takes_finite_positive_seconds(field: str) -> None:
    # Zero and infinity would be sentinels for "disabled" and "unlimited", and
    # neither is a control this configuration offers.
    assert getattr(_options(**{field: 5}), field) == 5.0
    for refused in (True, "5"):
        with pytest.raises(TypeError, match=field):
            _options(**{field: refused})
    for outside in (0, -1.0, float("inf")):
        with pytest.raises(ValueError, match=field):
            _options(**{field: outside})


def _adapter(**overrides: object) -> PostgresAdapter:
    return PostgresAdapter(
        writer=PostgresEndpoint("", credentials=DRIVER_MANAGED), **cast("Any", overrides)
    )


@pytest.mark.parametrize("field", ["acquire_timeout", "startup_timeout"])
def test_a_runtime_budget_takes_finite_positive_seconds(field: str) -> None:
    assert getattr(_adapter(**{field: 5}), field) == 5.0
    for refused in (True, "5"):
        with pytest.raises(TypeError, match=field):
            _adapter(**{field: refused})
    for outside in (0, -1.0, float("inf")):
        with pytest.raises(ValueError, match=field):
            _adapter(**{field: outside})


def test_the_writer_is_a_required_endpoint() -> None:
    with pytest.raises(TypeError, match="writer"):
        PostgresAdapter()  # pyright: ignore[reportCallIssue] - the missing keyword's runtime refusal is what this proves
    with pytest.raises(TypeError) as refused:
        PostgresAdapter(writer=cast("Any", "postgresql://app:hunter2@localhost/app"))
    assert str(refused.value) == "writer takes a PostgresEndpoint"
    with pytest.raises(TypeError):
        PostgresAdapter(PostgresEndpoint("", credentials=DRIVER_MANAGED))  # pyright: ignore[reportCallIssue] - every adapter field is keyword-only, which is what this proves


def test_a_reader_is_an_optional_endpoint_of_its_own() -> None:
    writer = PostgresEndpoint("host=writer", credentials=DRIVER_MANAGED)
    reader = PostgresEndpoint(
        "host=reader", credentials=Password("hunter2"), pool=OnDemandOptions(max_size=20)
    )

    assert PostgresAdapter(writer=writer).reader is None
    routed = PostgresAdapter(writer=writer, reader=reader)
    assert (routed.writer, routed.reader) == (writer, reader)
    with pytest.raises(TypeError) as refused:
        PostgresAdapter(writer=writer, reader=cast("Any", "host=reader"))
    assert str(refused.value) == "reader takes a PostgresEndpoint"


def test_reader_startup_is_omitted_unless_a_reader_decision_is_spelled() -> None:
    # Omission and a choice promise different things: omitted, a configured
    # reader defers and no reader is no contradiction; chosen without a reader,
    # it is a decision about nothing and is refused.
    writer = PostgresEndpoint("host=writer", credentials=DRIVER_MANAGED)
    reader = PostgresEndpoint("host=reader", credentials=DRIVER_MANAGED)

    omitted = PostgresAdapter(writer=writer, reader=reader)
    assert repr(omitted.reader_startup) == "OMITTED"
    assert repr(PostgresAdapter(writer=writer).reader_startup) == "OMITTED"
    for startup in ("deferrable", "required"):
        chosen = PostgresAdapter(writer=writer, reader=reader, reader_startup=cast("Any", startup))
        assert chosen.reader_startup == startup
        with pytest.raises(ValueError, match="no reader is configured"):
            PostgresAdapter(writer=writer, reader_startup=cast("Any", startup))
    with pytest.raises(ValueError, match="reader_startup must be one of"):
        PostgresAdapter(writer=writer, reader=reader, reader_startup=cast("Any", "eventually"))
    # Dropping the reader from a configuration that only omitted the choice stays valid.
    assert dataclasses.replace(omitted, reader=None).reader is None


def test_on_demand_validates_the_controls_it_keeps() -> None:
    assert OnDemandOptions(max_lifetime=60).max_lifetime == 60.0
    with pytest.raises(ValueError, match="reconnect_timeout"):
        OnDemandOptions(reconnect_timeout=0)
    with pytest.raises(TypeError, match="num_workers"):
        OnDemandOptions(num_workers=cast("Any", True))


@pytest.mark.parametrize("policy", [PoolOptions, OnDemandOptions])
def test_neither_policy_offers_a_checkout_validation_control(policy: Any) -> None:
    # A checkout sends nothing, and a connection that broke while idle is
    # replaced at its first use instead, so there is no setting to turn a
    # validation query back on.
    assert "validate_on_checkout" not in {field.name for field in dataclasses.fields(policy)}
    with pytest.raises(TypeError, match="validate_on_checkout"):
        policy(validate_on_checkout=True)


def test_no_relationship_is_invented_between_independent_controls() -> None:
    # An acquisition budget longer than the startup budget, and an idle
    # retirement longer than a lifetime, are odd rather than invalid: they are
    # separate controls and Parallax states no ordering between them.
    assert _adapter(acquire_timeout=60.0, startup_timeout=1.0).acquire_timeout == 60.0
    assert PoolOptions(idle_timeout=7200.0, max_lifetime=60.0).idle_timeout == 7200.0


def test_the_policy_itself_is_typed_and_a_bare_flag_is_not_one() -> None:
    with pytest.raises(TypeError, match="PoolOptions or OnDemandOptions"):
        PostgresEndpoint("", credentials=DRIVER_MANAGED, pool=cast("Any", False))
    with pytest.raises(TypeError, match="PoolOptions or OnDemandOptions"):
        PostgresEndpoint("", credentials=DRIVER_MANAGED, pool=cast("Any", None))


def test_prepared_statement_tuning_is_a_nonnegative_int_or_none() -> None:
    assert _adapter(prepare_threshold=None).prepare_threshold is None
    assert _adapter(prepare_threshold=0).prepare_threshold == 0
    with pytest.raises(TypeError, match="prepare_threshold"):
        _adapter(prepare_threshold=True)
    with pytest.raises(ValueError, match="prepare_threshold"):
        _adapter(prepare_threshold=-1)


# --------------------------------------------------------------------------- #
# Immutability, reuse, and resource-freedom.                                   #
# --------------------------------------------------------------------------- #


def test_configuration_is_frozen_and_changed_by_constructing_another() -> None:
    options = PoolOptions(max_size=20)
    with pytest.raises(dataclasses.FrozenInstanceError):
        options.max_size = 30  # pyright: ignore[reportAttributeAccessIssue] - the frozen record's refusal at runtime is what this proves
    # `replace` revalidates rather than bypassing the constructor, so a
    # derived configuration cannot hold a value the original would have refused.
    assert dataclasses.replace(options, max_size=30).max_size == 30
    with pytest.raises(ValueError, match="max_size"):
        dataclasses.replace(options, max_size=0)


def test_an_endpoint_and_an_adapter_are_frozen_and_equal_by_value() -> None:
    endpoint = PostgresEndpoint(
        "host=localhost dbname=app", credentials=_SECRET, pool=PoolOptions(max_size=4)
    )
    adapter = PostgresAdapter(writer=endpoint, acquire_timeout=3.0)
    with pytest.raises(dataclasses.FrozenInstanceError):
        endpoint.connection_string = "host=other"  # pyright: ignore[reportAttributeAccessIssue] - the frozen record's refusal at runtime is what this proves
    with pytest.raises(dataclasses.FrozenInstanceError):
        adapter.acquire_timeout = 4.0  # pyright: ignore[reportAttributeAccessIssue] - the frozen record's refusal at runtime is what this proves
    assert endpoint == PostgresEndpoint(
        "host=localhost dbname=app", credentials=_SECRET, pool=PoolOptions(max_size=4)
    )
    assert adapter == PostgresAdapter(writer=endpoint, acquire_timeout=3)


def test_neither_half_of_the_destination_reaches_the_representation() -> None:
    # A repr is a place values get logged. The string can still carry a secret
    # other than the password, and the credential IS one.
    endpoint = PostgresEndpoint(
        "postgresql://user@localhost/app?options=-c%20application_name%3Dhunter2",
        credentials=_SECRET,
    )

    assert "hunter2" not in repr(endpoint)
    assert "hunter2" not in repr(PostgresAdapter(writer=endpoint))
    assert endpoint.connection_string.endswith("application_name%3Dhunter2")
    assert endpoint.credentials is _SECRET


def test_a_provider_s_own_source_is_held_out_of_the_representation_too() -> None:
    # `Password` hides its own secret, but a source is any object a provider
    # wrote: a broker's is an ordinary record whose repr shows what it holds.
    # Excluding the field is what keeps that out of every log line this value
    # reaches, rather than trusting each provider's repr.
    @dataclasses.dataclass(frozen=True)
    class Broker:
        token: str

        def resolve(self) -> Password:
            return Password(self.token)

    source = Broker("hunter2")

    endpoint = PostgresEndpoint("dbname=app", credentials=source)

    assert "hunter2" not in repr(endpoint)
    assert endpoint.credentials is source


def test_configuration_reaches_no_driver_and_starts_no_thread(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Constructing is a spelling check and nothing more: no socket, no pool, no
    # maintenance worker — which is what makes building one before a fork safe.
    def refuse(*_args: object, **_kwargs: object) -> object:
        raise AssertionError("configuration must open no connection")

    monkeypatch.setattr(psycopg, "connect", refuse)
    before = threading.active_count()

    PostgresAdapter(
        writer=PostgresEndpoint(
            "host=localhost dbname=app",
            credentials=DRIVER_MANAGED,
            pool=OnDemandOptions(max_size=3),
        )
    )

    assert threading.active_count() == before


def test_the_dialect_is_readable_without_configuring_anything() -> None:
    # A composition root selects an adapter and lowers SQL in the spelling it
    # will execute in before any configuration, let alone any resource, exists.
    assert PostgresAdapter.dialect is _adapter().dialect


# --------------------------------------------------------------------------- #
# The connection string: libpq's grammar, and a credential-safe refusal.       #
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "connection_string",
    [
        "host=localhost dbname=app",
        "postgresql://localhost/app",
        "postgresql://user@localhost:5432/app?sslmode=require",
        "service=app",
        "",
    ],
)
def test_every_libpq_form_is_accepted_including_the_empty_string(connection_string: str) -> None:
    # The empty string asks libpq to take everything from the environment, which
    # is a deployment's choice rather than a missing value.
    assert (
        PostgresEndpoint(connection_string, credentials=_SECRET).connection_string
        == connection_string
    )


def test_a_non_string_is_refused_by_type() -> None:
    with pytest.raises(TypeError, match=r"connection_string must be a string\."):
        PostgresEndpoint(cast("Any", 5432), credentials=DRIVER_MANAGED)


def test_malformed_syntax_is_refused_without_quoting_the_input_back() -> None:
    # The refusal is fixed text: a parser's own message can quote the input it
    # rejected, and the input is a connection string.
    with pytest.raises(ValueError) as refused:
        PostgresEndpoint("host=localhost dbname", credentials=DRIVER_MANAGED)

    assert str(refused.value) == (
        "Invalid PostgreSQL connection string; expected libpq keyword/value syntax "
        "or a PostgreSQL URI."
    )
    assert "dbname" not in str(refused.value)
    # The native parser's own exception is suppressed rather than chained, so it
    # reaches neither the displayed cause chain nor a log that renders one.
    assert refused.value.__cause__ is None
    assert refused.value.__suppress_context__ is True


# --------------------------------------------------------------------------- #
# The credential: required, typed, and the connection string's only exclusion. #
# --------------------------------------------------------------------------- #


def test_a_credential_declaration_is_required_with_no_default_and_no_none() -> None:
    # A bare `PostgresEndpoint(conninfo)` would mean "the password is in the
    # string, or the driver finds it". With the refusal below it could only mean
    # the latter, so the choice is spelled rather than defaulted.
    with pytest.raises(TypeError, match="credentials"):
        PostgresEndpoint("host=localhost dbname=app")  # pyright: ignore[reportCallIssue] - the missing keyword's runtime refusal is what this proves
    with pytest.raises(TypeError, match=r"CredentialSource or DRIVER_MANAGED\."):
        PostgresEndpoint("host=localhost dbname=app", credentials=cast("Any", None))


def test_a_value_that_is_neither_declaration_nor_source_is_refused_without_quoting_it() -> None:
    # A bare string in this position is most likely the password itself, so the
    # refusal names the two kinds it takes and never the value it got.
    with pytest.raises(TypeError) as refused:
        PostgresEndpoint("host=localhost dbname=app", credentials=cast("Any", "hunter2"))

    assert str(refused.value) == "credentials takes a CredentialSource or DRIVER_MANAGED."
    assert "hunter2" not in str(refused.value)


def test_any_object_that_resolves_a_credential_is_accepted_structurally() -> None:
    # A provider registers nothing: a token source in another distribution and a
    # test's fake are recognized the same way `Password` is.
    class Minted:
        def resolve(self) -> Password:
            return Password("minted")

    source = Minted()

    assert PostgresEndpoint("dbname=app", credentials=source).credentials is source


def test_a_source_class_passed_where_one_of_its_instances_was_meant_is_refused() -> None:
    # `credentials=Password` resolves nothing: its `resolve` has no instance to
    # bind. Configuration validates what it can locally, so this is a refusal
    # here rather than a credential failure a retaining pool retries per
    # connection until a caller's budget runs out.
    with pytest.raises(TypeError, match="CredentialSource or DRIVER_MANAGED"):
        PostgresEndpoint("dbname=app", credentials=cast("Any", Password))


def test_an_object_whose_resolve_is_not_callable_is_refused() -> None:
    # Recognizing a source structurally sees only that the attribute exists,
    # and a value parked under that name is not something to ask.
    class NotASource:
        resolve = "hunter2"

    with pytest.raises(TypeError) as refused:
        PostgresEndpoint("dbname=app", credentials=cast("Any", NotASource()))

    assert str(refused.value) == "credentials takes a CredentialSource or DRIVER_MANAGED."


@pytest.mark.parametrize(
    "carrying",
    ["host=localhost dbname=app password=hunter2", "postgresql://user:hunter2@localhost/app"],
)
def test_a_connection_string_carrying_a_password_is_refused_either_spelling(
    carrying: str,
) -> None:
    # A secret has exactly one home. The refusal is the same fixed text the
    # syntax refusal is: the string can carry other secrets, so it is never
    # quoted back, and nothing native is chained that would quote it instead.
    with pytest.raises(ValueError) as refused:
        PostgresEndpoint(carrying, credentials=_SECRET)

    assert str(refused.value) == (
        "connection_string must not carry a password; supply it through credentials."
    )
    assert "hunter2" not in str(refused.value)
    assert refused.value.__cause__ is None


def test_a_password_in_the_string_is_refused_under_the_driver_managed_declaration_too() -> None:
    # The refusal is about where a secret may live, not about which credential
    # was declared beside it.
    with pytest.raises(ValueError, match="must not carry a password"):
        PostgresEndpoint("dbname=app password=hunter2", credentials=DRIVER_MANAGED)


def test_deriving_a_configuration_revalidates_every_rule() -> None:
    # `replace` reconstructs through the constructor, so a derived configuration
    # cannot hold a credential or a string the original would have refused.
    endpoint = PostgresEndpoint("dbname=app", credentials=_SECRET)
    adapter = PostgresAdapter(writer=endpoint)

    assert dataclasses.replace(endpoint, credentials=DRIVER_MANAGED).credentials is DRIVER_MANAGED
    with pytest.raises(TypeError, match="CredentialSource or DRIVER_MANAGED"):
        dataclasses.replace(endpoint, credentials=cast("Any", "hunter2"))
    with pytest.raises(ValueError, match="must not carry a password"):
        dataclasses.replace(endpoint, connection_string="dbname=app password=hunter2")
    with pytest.raises(ValueError, match="acquire_timeout"):
        dataclasses.replace(adapter, acquire_timeout=0)


def test_local_parsing_proves_nothing_about_what_the_string_names() -> None:
    # Environment, service files, credentials and server settings resolve when a
    # physical connection is created, so immutable configuration does not freeze
    # inputs a deployment expects to change underneath it.
    assert PostgresEndpoint(
        "host=nowhere.invalid port=1 dbname=absent", credentials=DRIVER_MANAGED
    ).connection_string
    assert PostgresEndpoint(
        "service=one-that-does-not-exist", credentials=DRIVER_MANAGED
    ).connection_string
