/// A managed value: core's carrier for one cell or one bind at the database
/// port.
///
/// The declaration that reads or writes a value names its Neutral Type, and
/// that declaration is the authority: the variant never decides the type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Int32(i32),
    Int64(i64),
    Float32(f32),
    Float64(f64),
    String(String),
}
