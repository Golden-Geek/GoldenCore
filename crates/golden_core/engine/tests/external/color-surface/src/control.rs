use std::{
    collections::BTreeMap,
    error::Error,
    fs::File,
    io,
    num::NonZeroU64,
    os::windows::io::AsRawHandle,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

use golden_extensions::{
    WireCounter,
    native_helper::{
        NATIVE_D3D11_STREAM_FEATURE, NATIVE_PROTOCOL, NativeCredit, NativeDelivery, NativeFeature, NativeFraming,
        NativeHello, NativeHelperFrame, NativePeer, NativeRetirementReason, NativeSession, NativeSessionError,
        NativeStreamDelivery, NativeWrite,
    },
};
use golden_io::owned_process::shared_handles;
use windows::{
    Win32::{
        Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE},
        System::Pipes::PeekNamedPipe,
    },
    core::HRESULT,
};

use super::{Model, texture::ImportedSlots};

type Failure = Box<dyn Error + Send + Sync>;

struct Stream {
    slots: ImportedSlots,
    bytes: u32,
    sent: Option<[u8; 3]>,
    closing: bool,
}

pub fn run(mut pipe: File, model: &Model) -> Result<(), Failure> {
    let codec = NativeFraming::default();
    let offer = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![NativeFeature {
            id: NATIVE_D3D11_STREAM_FEATURE.parse().unwrap(),
            required: false,
        }],
        routes: Vec::new(),
        max_frame_bytes: 4096,
        receive_credit: NativeCredit { frames: 4, bytes: 4096 },
    };
    codec.write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: offer.clone() })?;
    let response = codec
        .read_host(&mut pipe)?
        .ok_or_else(|| io::Error::other("host closed during negotiation"))?;
    let accepted = offer.verify_accept(response, Duration::ZERO)?;
    if accepted.identity.package.as_str() != "studio.color-surface" {
        return Err(io::Error::other("unexpected Color Surface package identity").into());
    }
    let mut session = NativeSession::new(NativePeer::Helper, accepted, Vec::new())?;
    let mut streams = BTreeMap::new();
    let clock = Instant::now();
    loop {
        let Some(readable) = pipe_ready(&pipe)? else {
            return Ok(());
        };
        if readable {
            let incoming = session.read_next(&mut pipe, || clock.elapsed());
            if let Some(retired) = session.take_retirement() {
                return retirement(retired.reason);
            }
            match incoming? {
                Some(NativeDelivery::Stream(NativeStreamDelivery::Offer {
                    stream_id,
                    offer,
                    discard,
                })) => {
                    let target = offer
                        .d3d11
                        .ok_or_else(|| io::Error::other("expected a D3D11 stream offer"))?;
                    let key = NonZeroU64::new(offer.mapping_key.get())
                        .ok_or_else(|| io::Error::other("missing D3D11 handle key"))?;
                    // SAFETY: this is the one handle record following this accepted D3D11 offer on the inherited pipe.
                    let handles = unsafe { shared_handles::receive(&mut pipe, key, usize::from(offer.layout.slots)) }?;
                    let approved = !discard && streams.len() < 4;
                    let slots = approved.then(|| ImportedSlots::open(target, handles)).transpose();
                    match slots {
                        Ok(Some(slots)) => {
                            streams.insert(
                                stream_id,
                                Stream {
                                    slots,
                                    bytes: offer.layout.slot_bytes,
                                    sent: None,
                                    closing: false,
                                },
                            );
                            session.respond_to_stream(stream_id, true)?;
                        }
                        Ok(None) => session.respond_to_stream(stream_id, false)?,
                        Err(error) => {
                            eprintln!("Color Surface could not import the D3D11 slots: {error}");
                            session.respond_to_stream(stream_id, false)?;
                        }
                    }
                }
                Some(NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id })) => {
                    streams.get_mut(&stream_id).ok_or(NativeSessionError::Protocol)?.closing = true;
                }
                Some(NativeDelivery::PeerShutdown { .. }) | None => {}
                _ => return Err(NativeSessionError::Protocol.into()),
            }
        }
        if flush(&mut session, &mut pipe, &clock)? {
            return Ok(());
        }
        let color = model.color();
        for (&id, stream) in &mut streams {
            if stream.closing || stream.sent == Some(color) {
                continue;
            }
            match session.publish_stream_frame(id, stream.bytes, |frame| stream.slots.paint(frame.slot, color)) {
                Ok(Some(_)) => stream.sent = Some(color),
                Ok(None) | Err(NativeSessionError::Closing) => {}
                Err(NativeSessionError::StreamWrite(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
        let detached: Vec<WireCounter> = streams
            .keys()
            .copied()
            .filter(|&id| session.stream_can_detach(id))
            .collect();
        for id in detached {
            streams.remove(&id);
            session.acknowledge_stream_close(id)?;
        }
        model
            .streaming
            .store(streams.values().any(|stream| !stream.closing), Ordering::Release);
        if flush(&mut session, &mut pipe, &clock)? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(8));
    }
}

fn flush(session: &mut NativeSession, pipe: &mut File, clock: &Instant) -> Result<bool, Failure> {
    loop {
        let written = session.write_next(pipe, clock.elapsed());
        if let Some(retired) = session.take_retirement() {
            retirement(retired.reason)?;
            return Ok(true);
        }
        if written? == NativeWrite::Idle {
            return Ok(false);
        }
    }
}

fn retirement(reason: NativeRetirementReason) -> Result<(), Failure> {
    match reason {
        NativeRetirementReason::Disconnected
        | NativeRetirementReason::Transport
        | NativeRetirementReason::GracefulShutdown => Ok(()),
        _ => Err(io::Error::other(format!("Color Surface control retired: {reason:?}")).into()),
    }
}

fn pipe_ready(pipe: &File) -> windows::core::Result<Option<bool>> {
    let mut bytes = 0;
    // SAFETY: this worker owns the live pipe. No thread reads from it concurrently.
    let status = unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), None, 0, None, Some(&mut bytes), None) };
    match status {
        Ok(()) => Ok(Some(bytes > 0)),
        Err(error)
            if [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED]
                .iter()
                .any(|value| error.code() == HRESULT::from_win32(value.0)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
