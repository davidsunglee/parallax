use super::{StringMatch, bound_pattern};

#[test]
fn an_affix_operator_escapes_its_text_and_a_pattern_operator_binds_its_pattern_as_written() {
    let cases = [
        (StringMatch::StartsWith, "A-", false, ("A-%", false)),
        (StringMatch::EndsWith, "50%", false, ("%50\\%", true)),
        (
            StringMatch::Contains,
            "a\\b_c",
            false,
            ("%a\\\\b\\_c%", true),
        ),
        (StringMatch::Contains, "Ada", true, ("%ada%", false)),
        (StringMatch::Like, "A_%", false, ("A_%", false)),
        (StringMatch::NotLike, "Ada%", true, ("Ada%", false)),
    ];
    for (operator, text, case_insensitive, (pattern, escaped)) in cases {
        assert_eq!(
            bound_pattern(operator, text, case_insensitive),
            (pattern.to_owned(), escaped),
            "{operator:?} {text}"
        );
    }
}
