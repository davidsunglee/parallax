use super::{StringMatch, bound_pattern};

#[test]
fn an_affix_operator_escapes_its_text_and_a_pattern_operator_binds_its_pattern_as_written() {
    let cases = [
        (StringMatch::StartsWith, "A-", ("A-%", false)),
        (StringMatch::EndsWith, "50%", ("%50\\%", true)),
        (StringMatch::Contains, "a\\b_c", ("%a\\\\b\\_c%", true)),
        (StringMatch::Contains, "ΟΣ", ("%ΟΣ%", false)),
        (StringMatch::Like, "A_%", ("A_%", false)),
        (StringMatch::NotLike, "Ada%", ("Ada%", false)),
    ];
    for (operator, text, (pattern, escaped)) in cases {
        assert_eq!(
            bound_pattern(operator, text),
            (pattern.to_owned(), escaped),
            "{operator:?} {text}"
        );
    }
}
