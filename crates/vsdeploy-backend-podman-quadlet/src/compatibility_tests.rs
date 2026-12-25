//! The plan texts 0.8.0 stored stay readable (D1): a Plan prepared by it can
//! still be promoted, stopped and removed.
#![allow(
    clippy::disallowed_types,
    reason = "the test compares the JSON text of 0.8.0 with what the typed model writes"
)]
use crate::render::NativePlan;

#[test]
fn a_plan_text_of_080_reads_and_writes_back_the_same() {
    let samples: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/compatibility/records-0.8.0.json"
    ))
    .unwrap();
    let plans = samples["plans.backend"].as_array().unwrap();
    assert_eq!(plans.len(), 2, "the Plans of the fixture");
    for old in plans {
        let plan: NativePlan = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&plan).unwrap(), old);
    }
}
