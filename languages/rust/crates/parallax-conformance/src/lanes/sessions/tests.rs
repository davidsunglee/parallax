use super::{Kind, Step, crowded};

fn step(blocks: bool) -> Step {
    Step {
        kind: Kind::Unobserved,
        statements: Vec::new(),
        blocks,
    }
}

#[test]
fn a_blocking_step_waits_alone() {
    let alone = vec![
        vec![(0, step(false))],
        vec![(1, step(true))],
        vec![(0, step(false))],
        vec![(1, step(false))],
    ];
    let beside_a_peer = vec![
        vec![(0, step(false))],
        vec![(0, step(false)), (1, step(true))],
    ];
    let beside_a_wait = vec![vec![(1, step(true))], vec![(0, step(true))]];

    assert_eq!(crowded(&alone), None);
    assert_eq!(crowded(&beside_a_peer), Some(1));
    assert_eq!(crowded(&beside_a_wait), Some(1));
}
