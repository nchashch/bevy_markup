//! The formatter's counters at their edges: each limit lets its maximum
//! through and refuses one more. The differential tests never reach them
//! (generated resources stay far below), and a limit that's off by one
//! either way passed them.

use super::*;
use std::sync::Arc;

fn bundle(source: &str) -> Bundle {
    let (resource, errors) = super::super::parse(source).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let mut bundle = Bundle::new(&"en".parse().unwrap());
    bundle.add_resource(Arc::new(resource));
    bundle
}

#[test]
fn depth_allows_the_limit_and_leave_gives_a_level_back() {
    let bundle = bundle("m = x\n");
    let mut scope = Scope::new(&bundle, None);
    for _ in 0..MAX_FORMAT_DEPTH {
        assert_eq!(scope.enter(), Ok(()));
    }
    assert_eq!(scope.enter(), Err(FormatError::TooDeep));
    let mut scope = Scope::new(&bundle, None);
    for _ in 0..MAX_FORMAT_DEPTH {
        scope.enter().unwrap();
    }
    scope.leave();
    assert_eq!(scope.depth, MAX_FORMAT_DEPTH - 1);
    assert_eq!(scope.enter(), Ok(()));
}

#[test]
fn steps_allow_the_limit() {
    let bundle = bundle("m = x\n");
    let mut scope = Scope::new(&bundle, None);
    for _ in 0..MAX_FORMAT_STEPS {
        assert_eq!(scope.step(), Ok(()));
    }
    assert_eq!(scope.steps, MAX_FORMAT_STEPS);
    assert_eq!(scope.step(), Err(FormatError::TooManySteps));
}

#[test]
fn bytes_allow_the_limit() {
    let mut written = 0;
    assert_eq!(charge(&mut written, MAX_FORMAT_BYTES - 1), Ok(()));
    assert_eq!(charge(&mut written, 1), Ok(()));
    assert_eq!(written, MAX_FORMAT_BYTES);
    assert_eq!(charge(&mut written, 1), Err(FormatError::TooLong));
    // Saturating: a huge charge is refused, not wrapped.
    let mut written = 1;
    assert_eq!(charge(&mut written, usize::MAX), Err(FormatError::TooLong));
}

/// A number is charged for what it wrote, not for the text before it.
#[test]
fn a_number_is_charged_its_own_digits() {
    let bundle = bundle("m = x\n");
    let mut scope = Scope::new(&bundle, None);
    let mut out = "x".repeat(1000);
    scope.number(&mut out, &Number::new(25.0)).unwrap();
    assert_eq!(out.len(), 1002);
    assert_eq!(scope.written, 2);
}

/// The pattern the call formats is a cycle when it is referenced again,
/// before anything else is on the active list.
#[test]
fn the_root_pattern_is_a_cycle() {
    let bundle = bundle("m = x\n");
    let pattern = bundle.message("m").unwrap().value.as_ref().unwrap();
    let mut scope = Scope::new(&bundle, None);
    scope.root = pattern;
    let mut out = String::new();
    assert_eq!(scope.track(&mut out, pattern), Err(FormatError::Cyclic));
    assert_eq!(out, "");
}
