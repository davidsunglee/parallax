use parallax_case_runner::observations::Observations;
use parallax_yaml_json::parse_yaml;

#[test]
fn an_emission_holding_more_than_an_envelope_admits_is_unread() {
    let envelope = |besides: &str| {
        parse_yaml(&format!(
            "{{emissions: [{{casePointer: /objectQuery, sql: select 1, binds: []{besides}}}], \
             observations: {{databaseCalls: 1}}}}"
        ))
        .unwrap()
    };
    assert!(Observations::read(&envelope(", purpose: reservation")).is_ok());
    let unread = Observations::read(&envelope(", novel: 1")).unwrap_err();
    assert!(unread.contains("novel"), "{unread}");
}
