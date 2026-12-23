//! The PostgreSQL database adapter, and the only production crate that may
//! depend on the driver.

mod adapter;
mod binding;
mod codec;
mod connection_source;
mod endpoint;
mod pool;
mod pool_metrics;
mod readiness;
mod role;
mod tls;

use parallax_core::Dialect;

pub use adapter::{PostgresAdapter, PostgresAdapterBuilder, ReaderStartup};
pub use binding::{PostgresBinding, PostgresSequence, PostgresTable};
pub use endpoint::PostgresEndpoint;
pub use role::PostgresRole;
pub use tls::RootCertificates;

/// The dialect this adapter's statements are spelled in, declared without a
/// connection.
pub const DIALECT: Dialect = Dialect::POSTGRES;
