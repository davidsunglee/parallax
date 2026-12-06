//! The PostgreSQL database adapter, and the only production crate that may
//! depend on the driver.

// A link-only import keeps the declared edge until code here uses it.
use parallax_core as _;
