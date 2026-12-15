use std::{collections::BTreeSet, time::Duration};

use golden_io::WorkerCancellation;
use golden_script::{BehaviorError, QuickJsBehavior};

const DOUBLE: &[u8] = include_bytes!("../../../../golden_extensions/tests/fixtures/level-package/behavior.js");
const DEADLINE: Duration = Duration::from_secs(2);

fn activate(source: &[u8]) -> Result<QuickJsBehavior, BehaviorError> {
    QuickJsBehavior::activate(source, BTreeSet::from(["double".into()]), WorkerCancellation::default())
}

#[test]
fn plan_module_activates_and_returns_a_data_only_proposal() {
    let behavior = activate(DOUBLE).unwrap();
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":6}"#
    );

    let source = br#"
        let calls = 0;
        export default {
          activate(ctx) {
            if (typeof engine !== 'undefined' || typeof process !== 'undefined' ||
                typeof fetch !== 'undefined' || 'project' in ctx || 'edit' in ctx)
                throw new Error('unexpected host authority');
            ctx.features.bind('double', async ({value}) => ({value: value + ++calls}));
          }
        };
    "#;
    let first = activate(source).unwrap();
    let second = activate(source).unwrap();
    assert_eq!(
        first.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":4}"#
    );
    assert_eq!(
        first.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":5}"#
    );
    assert_eq!(
        second.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":4}"#
    );
}

#[test]
fn binding_errors_and_runaway_javascript_are_bounded() {
    for source in [
        "export default {activate(ctx){}}",
        "export default {activate(ctx){ctx.features.bind('double', x=>x); try{ctx.features.bind('double', x=>x)}catch{}}}",
        "export default {activate(ctx){ctx.features.bind('unlisted', x=>x)}}",
    ] {
        assert!(matches!(activate(source.as_bytes()), Err(BehaviorError::Bindings(_))));
    }

    let behavior =
        activate(b"export default {activate(ctx){ctx.features.bind('double',()=>{while(true){}})}}").unwrap();
    assert_eq!(
        behavior.invoke("double", b"null", 1024, DEADLINE),
        Err(BehaviorError::Timeout)
    );
    let behavior = activate(DOUBLE).unwrap();
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 2, DEADLINE),
        Err(BehaviorError::InvalidResult)
    );
    assert_eq!(
        behavior.invoke("double", br#"{"value":3}"#, 1024, DEADLINE).unwrap(),
        br#"{"value":6}"#
    );
}
