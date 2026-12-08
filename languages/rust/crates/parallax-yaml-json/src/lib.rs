//! The YAML and JSON reader and writer shared by the crates that read
//! documents. Both formats decode to one [`JsonValue`] tree.

mod core_schema;
mod error;
mod integer;
mod json_value;
mod read_json;
mod read_yaml;
mod write_json;
mod write_yaml;

pub use error::{Format, SyntaxError};
pub use integer::Integer;
pub use json_value::{JsonValue, Mapping, RepeatedKey};
pub use read_json::parse_json;
pub use read_yaml::parse_yaml;
pub use write_json::{JsonWriteError, to_json};
pub use write_yaml::to_yaml;
