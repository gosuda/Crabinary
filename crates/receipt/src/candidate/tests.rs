use std::ffi::OsStr;

use super::{CandidateError, CandidateView, decode};
use crate::capability::Capability;
use crate::lane::{FrontLane, GenerationLane, LaneReason};

const GOOD: &str = concat!(
    r#"{"capabilities":["generate.a","generate.b"],"capability":"generate.a","#,
    r#""front":"ReferenceFront","lane":"ProductCode"}"#,
    "\n"
);

fn run(descriptor: Option<&str>, input: &str) -> Result<Vec<CandidateView>, CandidateError> {
    decode(
        descriptor.map(OsStr::new),
        input.as_bytes(),
        &GenerationLane::ProductCode,
    )
}

#[test]
fn builds_one_view_per_permitted_capability() {
    check_builds_one_view_per_permitted_capability();
}

fn check_builds_one_view_per_permitted_capability() {
    let views = run(Some("0"), GOOD).unwrap();
    let names: Vec<&str> = views.iter().map(|view| view.capability().name()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(views.iter().all(|view| view.capabilities().len() == 2));
    assert!(
        views
            .iter()
            .all(|view| view.lane() == &GenerationLane::ProductCode)
    );
    assert!(
        views
            .iter()
            .all(|view| matches!(view.front(), FrontLane::ReferenceFront { .. }))
    );
    let empty = GOOD.replace(r#"["generate.a","generate.b"]"#, "[]");
    assert!(run(Some("0"), &empty).unwrap().is_empty());
}

#[test]
fn rejects_each_bad_input() {
    check_rejects_each_bad_input();
}

fn check_rejects_each_bad_input() {
    let ordered = r#"["generate.a","generate.b"]"#;
    let bad = [
        GOOD.replace(ordered, r#"["generate.a","generate.a"]"#),
        GOOD.replace(ordered, r#"["generate.b","generate.a"]"#),
        GOOD.replace(ordered, r#"["fmt.a"]"#),
        GOOD.replace("ProductCode", "ReferenceCode"),
        GOOD.replace(r#""front":"ReferenceFront","#, ""),
        GOOD.replace("ReferenceFront", "OwnFront"),
        GOOD.replace(r#""lane""#, r#""extra":1,"lane""#),
        GOOD.replace(r#"{"cap"#, r#"{ "cap"#),
        format!("{GOOD}{GOOD}"),
        format!("{GOOD} "),
        GOOD.trim_end().to_owned(),
        GOOD[..GOOD.len() / 2].to_owned(),
        String::new(),
    ];
    for input in bad {
        assert!(run(Some("0"), &input).is_err(), "{input:?}");
    }
    for descriptor in [None, Some("3"), Some(""), Some("00")] {
        assert!(matches!(
            run(descriptor, GOOD),
            Err(CandidateError::Descriptor)
        ));
    }
}

#[test]
fn constructor_refuses_own_front_with_reference_code() {
    check_constructor_refuses_own_front_with_reference_code();
}

fn check_constructor_refuses_own_front_with_reference_code() {
    let capability: Capability = "generate.a".parse().unwrap();
    let lane = GenerationLane::ReferenceCode {
        reason: LaneReason::new("forced").unwrap(),
        capability: None,
    };
    let refused = CandidateView::new(capability.clone(), FrontLane::OwnFront, lane, Vec::new());
    assert!(matches!(refused, Err(CandidateError::Lanes)));
    let twice = vec![capability.clone(), capability.clone()];
    let view = CandidateView::new(
        capability,
        FrontLane::OwnFront,
        GenerationLane::ProductCode,
        twice,
    );
    assert_eq!(view.unwrap().capabilities().len(), 1);
}
