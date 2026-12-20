use std::{
    collections::BTreeMap,
    fs::{self, File},
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
};

use golden_core::extensions::{
    DiagnosticCode, ExtensionChange, LocalId, PackageArtifact, PermissionKind, PermissionScope, WireCounter,
    native_helper::{
        NATIVE_SHARED_STREAM_FEATURE, NativeFeature, NativeSession, NativeSessionError, NativeStreamDelivery,
        NativeStreamLayout, NativeStreamOffer, NativeStreamOverflow,
    },
};
use golden_io::owned_process::shared_mapping::SharedMappingWriter;
use serde_json::json;

use super::{VARIANT, approve, run_directories, runtime, wait_for};

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "process_sample.rs"]
mod process_sample;

const SAMPLE_BYTES: u32 = 300_033;
const MIB: u32 = 1024 * 1024;

#[derive(Default)]
pub(super) struct Producer(BTreeMap<WireCounter, MappedProducer>);

struct MappedProducer {
    offer: NativeStreamOffer,
    mapping: SharedMappingWriter,
    offered: u8,
    closing: bool,
}

pub(super) fn feature() -> NativeFeature {
    NativeFeature {
        id: NATIVE_SHARED_STREAM_FEATURE.parse().unwrap(),
        required: false,
    }
}

impl Producer {
    pub(super) fn deliver(&mut self, session: &mut NativeSession, pipe: &mut File, delivery: NativeStreamDelivery) {
        match delivery {
            NativeStreamDelivery::Offer {
                stream_id,
                offer,
                discard,
            } => {
                let bytes = NonZeroU32::new(offer.layout.capacity_bytes().unwrap()).unwrap();
                let key = NonZeroU64::new(offer.mapping_key.get()).unwrap();
                // SAFETY: this test is the owned helper. Exactly one mapping record follows its offer.
                let mapping = unsafe { SharedMappingWriter::receive(pipe, key, bytes) }.unwrap();
                let accepted = !discard
                    && offer.scope.as_str() == "bulk-reading"
                    && matches!(offer.layout.format.as_str(), "fixture-bytes" | "hold-detach");
                if accepted {
                    self.0.insert(
                        stream_id,
                        MappedProducer {
                            mapping,
                            offer,
                            offered: 0,
                            closing: false,
                        },
                    );
                } else {
                    drop(mapping);
                }
                session.respond_to_stream(stream_id, accepted).unwrap();
            }
            NativeStreamDelivery::Close { stream_id } => self.0.get_mut(&stream_id).unwrap().closing = true,
            _ => panic!("unexpected native stream producer delivery"),
        }
    }

    pub(super) fn advance(&mut self, session: &mut NativeSession) -> bool {
        let mut writes = false;
        self.0.retain(|&id, producer| {
            if producer.closing {
                let held =
                    producer.offer.layout.format.as_str() == "hold-detach" && !Path::new("allow-detach").exists();
                return held || !session.stream_can_detach(id);
            }
            if producer.offered < 3 {
                let byte = 50 + producer.offered;
                let length = SAMPLE_BYTES.min(producer.offer.layout.slot_bytes);
                let result = session.publish_stream_frame(id, length, |frame| {
                    let offset = producer.offer.layout.slot_range(frame.slot).unwrap().start as usize;
                    producer.mapping.write_at(offset, &vec![byte; length as usize])
                });
                match result {
                    Ok(Some(_)) => {
                        producer.offered += 1;
                        writes = true;
                    }
                    Err(NativeSessionError::Busy | NativeSessionError::Closing) => {}
                    _ => panic!("could not produce a native stream sample: {result:?}"),
                }
            }
            true
        });
        // The removal above drops mappings. Only acknowledge the exact IDs whose views were detached.
        let reservations = session.stream_reservations();
        for reservation in reservations {
            let id = reservation.stream_id;
            if !self.0.contains_key(&id) && session.stream_can_detach(id) {
                session.acknowledge_stream_close(id).unwrap();
                writes = true;
            }
        }
        writes
    }
}

fn provider(binary: &[u8], package: &str, mode: &str) -> PackageArtifact {
    PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":package, "name":"Mapped Samples", "version":"1.0.0",
            "permissions":[
                {"kind":"nativeHelper", "scope":VARIANT, "required":true},
                {"kind":"sharedStream", "scope":"bulk-reading", "required":false}
            ],
            "variants":[{"id":VARIANT,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"execution":"nativeHelper",
                "path":"payload/helper.exe","dependencies":["payload/mode.txt"]}]
        })).unwrap(),
        [("payload/helper.exe".parse().unwrap(), binary.to_vec()), ("payload/mode.txt".parse().unwrap(), mode.as_bytes().to_vec())].into(),
        Default::default(),
    ).unwrap()
}

fn layout(format: &str, slots: u8, slot_bytes: u32) -> NativeStreamLayout {
    NativeStreamLayout {
        format: format.parse().unwrap(),
        slots,
        slot_bytes,
        overflow: NativeStreamOverflow::Backpressure,
    }
}

fn payload_for(directory: &Path, package: &str) -> PathBuf {
    wait_for(|| {
        run_directories(directory)
            .into_iter()
            .map(|directory| directory.join("payload"))
            .find(|path| {
                let identity = fs::read(path.join("accepted.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
                identity.is_some_and(|identity| identity["package"] == package)
            })
    })
}

/// Run explicitly. Each generation launches a process and claims the whole
/// shared-stream budget, so a leaked reservation blocks the very next probe.
pub(super) fn churn() {
    let directory = tempfile::tempdir().unwrap();
    let host = runtime(directory.path());
    let manager = host.extensions();
    let binary = fs::read(std::env::current_exe().unwrap()).unwrap();
    let package = provider(&binary, "test.native-stream-churn", "stream");
    let permission = PermissionScope {
        kind: PermissionKind::SharedStream,
        scope: "bulk-reading".parse().unwrap(),
    };
    let mut previous = WireCounter::new(0);
    for cycle in 1..=25 {
        let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
        approve(&manager, &selection);
        let review = manager.review_activation(&selection).unwrap();
        manager
            .approve_activation(&selection, review.epoch, &[permission.clone()].into())
            .unwrap();
        for crash in [false, true] {
            let status = manager
                .apply(ExtensionChange::Enable {
                    selection: selection.clone(),
                })
                .unwrap();
            let generation = status.active[&selection.package].generation;
            assert!(generation.get() > previous.get());
            previous = generation;
            let lease = host.extension_registry().lease(&selection.package).unwrap();
            let payload = payload_for(directory.path(), selection.package.as_str());
            let subscribe =
                || host.subscribe_native_stream(&lease, &permission.scope, layout("fixture-bytes", 1, 64 * MIB));
            let stream = subscribe().unwrap();
            let sample = wait_for(|| stream.try_receive().unwrap());
            assert_eq!(sample.sequence.get(), 1);
            assert_eq!(sample.bytes, vec![50; SAMPLE_BYTES as usize]);
            assert_eq!(subscribe().err().unwrap().code, DiagnosticCode::Busy);
            if crash {
                fs::write(payload.join("exit-now"), []).unwrap();
                wait_for(|| lease.check().is_err().then_some(()));
            }
            manager
                .apply(ExtensionChange::Disable {
                    package: selection.package.clone(),
                })
                .unwrap();
            assert_eq!(lease.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
            assert_eq!(stream.try_receive().unwrap_err().code, DiagnosticCode::StaleGeneration);
            drop(stream);
            wait_for(|| {
                (manager.status().retiring.is_empty() && run_directories(directory.path()).is_empty()).then_some(())
            });
            assert!(host.extension_registry().lease(&selection.package).is_none());
        }
        let removed = manager.remove(&selection.package).unwrap();
        assert!(removed.active.is_empty() && removed.retiring.is_empty() && removed.installed.is_empty());
        assert!(manager.installed_artifact(&selection).is_err());
        println!("cycle={cycle} generation={} live_helpers=0 retiring=0", previous.get());
        #[cfg(all(windows, target_arch = "x86_64"))]
        process_sample::record(cycle);
    }
    let replay = host
        .read_model()
        .replay(None, golden_core::ui_sync::UiSubscriptionScope::WholeGraph);
    println!(
        "retained_events={} replay_json_bytes={}",
        replay.events.len(),
        serde_json::to_vec(&replay).unwrap().len()
    );
}

pub(super) fn verify() {
    let directory = tempfile::tempdir().unwrap();
    let host = runtime(directory.path());
    let manager = host.extensions();
    let binary = fs::read(std::env::current_exe().unwrap()).unwrap();
    let selection = |name, mode| {
        let provider = provider(&binary, name, mode);
        let selection = manager.stage(provider.archive_bytes().to_vec()).unwrap();
        approve(&manager, &selection);
        selection
    };
    let first = selection("test.native-stream-one", "stream");
    let second = selection("test.native-stream-two", "stream");
    let legacy = selection("test.native-stream-legacy", "stream-legacy");
    let scope: LocalId = "bulk-reading".parse().unwrap();
    let permission = PermissionScope {
        kind: PermissionKind::SharedStream,
        scope: scope.clone(),
    };
    let enable = |selection: &golden_core::extensions::PackageSelection| {
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
    };
    enable(&first);
    let unapproved = host.extension_registry().lease(&first.package).unwrap();
    assert_eq!(
        host.subscribe_native_stream(&unapproved, &scope, layout("fixture-bytes", 1, SAMPLE_BYTES))
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    manager
        .apply(ExtensionChange::Disable {
            package: first.package.clone(),
        })
        .unwrap();
    wait_for(|| run_directories(directory.path()).is_empty().then_some(()));
    for selected in [&first, &second, &legacy] {
        let review = manager.review_activation(selected).unwrap();
        manager
            .approve_activation(selected, review.epoch, &[permission.clone()].into())
            .unwrap();
        enable(selected);
    }
    let lease = |package| host.extension_registry().lease(package).unwrap();
    let first_lease = lease(&first.package);
    let second_lease = lease(&second.package);
    assert_eq!(
        host.subscribe_native_stream(
            &lease(&legacy.package),
            &scope,
            layout("fixture-bytes", 1, SAMPLE_BYTES)
        )
        .err()
        .unwrap()
        .code,
        DiagnosticCode::Unavailable
    );
    assert_eq!(
        host.subscribe_native_stream(
            &first_lease,
            &"another-scope".parse().unwrap(),
            layout("fixture-bytes", 1, SAMPLE_BYTES)
        )
        .err()
        .unwrap()
        .code,
        DiagnosticCode::PermissionDenied
    );

    let declined = host
        .subscribe_native_stream(&first_lease, &scope, layout("unavailable-format", 1, SAMPLE_BYTES))
        .unwrap();
    wait_for(|| match declined.try_receive() {
        Ok(None) => None,
        Err(issue) => {
            assert_eq!(issue.code, DiagnosticCode::Unavailable);
            Some(())
        }
        Ok(Some(_)) => panic!("helper sent data for a rejected format"),
    });
    drop(declined);

    let large = host
        .subscribe_native_stream(&first_lease, &scope, layout("hold-detach", 1, 64 * MIB))
        .unwrap();
    assert_eq!(
        wait_for(|| large.try_receive().unwrap()).bytes,
        vec![50; SAMPLE_BYTES as usize]
    );
    let subscribe_second =
        || host.subscribe_native_stream(&second_lease, &scope, layout("fixture-bytes", 2, SAMPLE_BYTES));
    assert_eq!(subscribe_second().err().unwrap().code, DiagnosticCode::Busy);
    drop(large);
    assert_eq!(subscribe_second().err().unwrap().code, DiagnosticCode::Busy);
    fs::write(
        payload_for(directory.path(), first.package.as_str()).join("allow-detach"),
        [],
    )
    .unwrap();
    let consumer = wait_for(|| match subscribe_second() {
        Ok(consumer) => Some(consumer),
        Err(issue) if issue.code == DiagnosticCode::Busy => None,
        Err(issue) => panic!("stream not available after detach: {issue:?}"),
    });
    for index in 0_u8..3 {
        let sample = wait_for(|| consumer.try_receive().unwrap());
        assert_eq!(sample.sequence.get(), 1 + u64::from(index));
        assert_eq!(sample.bytes, vec![50 + index; SAMPLE_BYTES as usize]);
    }

    drop(consumer);
    let crash =
        wait_for(
            || match host.subscribe_native_stream(&second_lease, &scope, layout("fixture-bytes", 1, 64 * MIB)) {
                Ok(consumer) => Some(consumer),
                Err(issue) if issue.code == DiagnosticCode::Busy => None,
                Err(issue) => panic!("a new stream could not open: {issue:?}"),
            },
        );
    assert_eq!(wait_for(|| crash.try_receive().unwrap()).bytes[0], 50);
    let second_payload = payload_for(directory.path(), second.package.as_str());
    fs::write(second_payload.join("exit-now"), []).unwrap();
    wait_for(|| second_lease.check().is_err().then_some(()));
    assert_eq!(crash.try_receive().unwrap_err().code, DiagnosticCode::StaleGeneration);
    wait_for(|| (!second_payload.exists()).then_some(()));
    let original = host
        .subscribe_native_stream(&first_lease, &scope, layout("fixture-bytes", 1, 64 * MIB))
        .unwrap();
    assert_eq!(wait_for(|| original.try_receive().unwrap()).bytes[0], 50);
    manager.revoke_grant(&first, &permission).unwrap();
    assert_eq!(
        original.try_receive().unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    println!(
        "Native production streams verified scoped admission, legacy negotiation, bounded delivery, detach, crash and revocation"
    );
}
