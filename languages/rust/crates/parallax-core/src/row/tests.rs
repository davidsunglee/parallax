use super::FieldSet;
use crate::model::FieldPosition;

#[test]
fn a_field_set_ranks_and_unites_fields_across_words() {
    let fields = |positions: &[usize]| -> FieldSet {
        positions.iter().copied().map(FieldPosition::new).collect()
    };
    let wide = fields(&[70, 1, 64]);
    assert_eq!(
        wide.fields().map(FieldPosition::index).collect::<Vec<_>>(),
        [1, 64, 70]
    );
    assert_eq!(wide.rank(FieldPosition::new(70)), Some(2));
    assert_eq!(wide.rank(FieldPosition::new(2)), None);
    assert!(!wide.contains(FieldPosition::new(200)));
    let united = fields(&[3]).union(&wide);
    assert_eq!(united, fields(&[1, 3, 64, 70]));
    assert_eq!(united, wide.union(&fields(&[3])));
}
