use parallax_core::{
    CellError, NativeCell, NeutralType, ResultSet, ResultSetRow, TemporalBound, Value,
};

use super::probed_login;

/// Rows of a probed value and a login, as a server could answer them.
struct Probed(Vec<Answer>);

struct Answer(i64, &'static str);

impl ResultSet for Probed {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

impl ResultSetRow for Answer {
    fn width(&self) -> usize {
        2
    }

    fn value(&self, column: usize, _: NeutralType) -> Result<Value, CellError> {
        Ok(match column {
            0 => Value::Int64(self.0),
            _ => Value::String(self.1.to_owned()),
        })
    }

    fn temporal_bound(&self, _: usize) -> Result<Option<TemporalBound>, CellError> {
        unreachable!("the probe reads no axis end")
    }

    fn json(&self, _: usize) -> Result<Option<&str>, CellError> {
        unreachable!("the probe reads no document")
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        unreachable!("the probe reads no undecoded cell")
    }
}

#[test]
fn a_login_is_captured_only_beside_the_value_the_probe_bound() {
    let captured = probed_login(&Probed(vec![Answer(1, "app")])).unwrap();
    assert_eq!(&*captured, "app");
    for answered in [
        vec![Answer(2, "app")],
        Vec::new(),
        vec![Answer(1, "app"), Answer(1, "app")],
    ] {
        let refused = probed_login(&Probed(answered)).unwrap_err();
        assert!(
            refused.to_string().contains("a different value back"),
            "{refused}"
        );
    }
}
