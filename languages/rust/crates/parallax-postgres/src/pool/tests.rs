use parallax_core::AcquisitionReason;

use super::refusal_reason;

#[test]
fn a_refusal_is_classified_by_its_sqlstate_class() {
    let classified: Vec<_> = [
        (Some("08006"), false),
        (Some("57P03"), false),
        (Some("53300"), false),
        (Some("28P01"), false),
        (Some("28000"), false),
        (Some("3D000"), false),
        (Some("53200"), false),
    ]
    .into_iter()
    .map(|(sqlstate, unreached)| refusal_reason(sqlstate, unreached))
    .collect();
    assert_eq!(
        classified,
        [
            AcquisitionReason::Unavailable,
            AcquisitionReason::Unavailable,
            AcquisitionReason::Unavailable,
            AcquisitionReason::AuthenticationRefused,
            AcquisitionReason::AuthenticationRefused,
            AcquisitionReason::PreparationFailed,
            AcquisitionReason::PreparationFailed,
        ]
    );
}

#[test]
fn a_refusal_without_a_sqlstate_is_classified_by_whether_a_socket_was_reached() {
    assert_eq!(
        [refusal_reason(None, true), refusal_reason(None, false)],
        [
            AcquisitionReason::Unavailable,
            AcquisitionReason::PreparationFailed
        ]
    );
}
