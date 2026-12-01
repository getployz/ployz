use super::{StepName, Steps};
use crate::ServiceName;

fn service() -> ServiceName {
    "api".parse().unwrap()
}

#[test]
fn the_last_end_of_a_step_is_its_latest_services() {
    let mut steps = Steps::default();
    let web: ServiceName = "web".parse().unwrap();
    assert_eq!(steps.last_ended(StepName::Building), None);
    steps.start(StepName::Building, Some(&service()), 100);
    steps.start(StepName::Building, Some(&web), 100);
    steps.end(StepName::Building, Some(&web), 300);
    steps.end(StepName::Building, Some(&service()), 200);
    assert_eq!(steps.last_ended(StepName::Building), Some(300));
}
