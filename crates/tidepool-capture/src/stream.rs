//! Reading one frame from a PipeWire video stream, such as a window the desktop portal shared.
//!
//! The stream asks for frames in shared memory, never DMA-BUF, so they can be read without a GPU
//! context: no video modifier is offered, so the compositor falls back to memory buffers. It also
//! asks for crop metadata, because GNOME sends a window with room around it and marks the
//! window's own area with a crop region.

use std::{cell::RefCell, io::Cursor, os::fd::OwnedFd, rc::Rc, time::Duration};

use image::RgbaImage;
use pipewire::{
    self as pw,
    spa::{
        self,
        buffer::{ChunkFlags, meta::MetaVideoCrop},
        param::{
            ParamType,
            format::{FormatProperties, MediaSubtype, MediaType},
            format_utils,
            video::{VideoFormat, VideoInfoRaw},
        },
        pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value, serialize::PodSerializer},
        utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes},
    },
    stream::{StreamFlags, StreamState},
};

use crate::{
    CaptureError,
    frame::{PixelFormat, RawFrame},
    geometry::PixelRect,
};

/// The largest frame accepted, in pixels along each side.
const MAX_SIZE: u32 = 16_384;

/// Connects to the PipeWire remote `remote`, reads the first complete frame from node `node_id`
/// and disconnects. Gives up after `timeout`. Blocks the calling thread while it waits.
pub fn read_frame(
    remote: OwnedFd,
    node_id: u32,
    timeout: Duration,
) -> Result<RgbaImage, CaptureError> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_fd_rc(remote, None)?;
    let outcome = Outcome::new(&main_loop);

    let _core_listener = core
        .add_listener_local()
        .error({
            let outcome = outcome.clone();
            move |id, _seq, _res, message| {
                outcome.finish(Err(CaptureError::Stream(format!(
                    "PipeWire object {id} failed: {message}"
                ))));
            }
        })
        .register();

    let stream = pw::stream::StreamBox::new(
        &core,
        "tidepool-capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let _stream_listener = stream
        .add_local_listener_with_user_data(None::<(PixelFormat, Rectangle)>)
        .state_changed({
            let outcome = outcome.clone();
            move |_, _, old, new| {
                tracing::debug!(?old, ?new, "screencast stream state changed");
                match new {
                    StreamState::Error(message) => {
                        outcome.finish(Err(CaptureError::Stream(message)));
                    }
                    StreamState::Unconnected => outcome.finish(Err(CaptureError::Stream(
                        "the stream closed before sending a picture".to_owned(),
                    ))),
                    _ => {}
                }
            }
        })
        .param_changed({
            let outcome = outcome.clone();
            move |stream, format, id, param| {
                let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
                    return;
                };
                match negotiated_format(param) {
                    Ok((pixel_format, size)) => {
                        tracing::debug!(
                            ?pixel_format,
                            width = size.width,
                            height = size.height,
                            "screencast stream format agreed"
                        );
                        *format = Some((pixel_format, size));
                        if let Err(err) = request_buffers(stream) {
                            outcome.finish(Err(err));
                        }
                    }
                    Err(err) => outcome.finish(Err(err)),
                }
            }
        })
        .process({
            let outcome = outcome.clone();
            move |stream, format| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let Some((format, size)) = *format else {
                    return;
                };
                if outcome.is_finished() {
                    return;
                }
                let crop = buffer
                    .find_meta::<MetaVideoCrop>()
                    .map(MetaVideoCrop::meta_region)
                    .filter(|region| region.is_valid())
                    .and_then(|region| {
                        let (position, size) = (region.position(), region.size());
                        Some(PixelRect {
                            x: position.x.try_into().ok()?,
                            y: position.y.try_into().ok()?,
                            width: size.width,
                            height: size.height,
                        })
                    });
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let chunk = data.chunk();
                let (offset, filled, stride) = (chunk.offset(), chunk.size(), chunk.stride());
                // Some compositors send empty or damaged buffers, for example while a window
                // resizes. Wait for the next one.
                if filled == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
                    return;
                }
                let Some(memory) = data.data() else {
                    outcome.finish(Err(CaptureError::Stream(
                        "the stream sent a picture Tidepool can't map into memory".to_owned(),
                    )));
                    return;
                };
                let image = RawFrame {
                    format,
                    width: size.width,
                    height: size.height,
                    stride: row_stride(stride, size.width),
                    data: filled_part(memory, offset, filled),
                }
                .to_rgba(crop);
                outcome.finish(image.ok_or(CaptureError::BadFrame));
            }
        })
        .register()?;

    let format = serialize(enum_format())?;
    stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [pod(&format)?],
    )?;

    let timer = main_loop.loop_().add_timer({
        let outcome = outcome.clone();
        move |_| outcome.finish(Err(CaptureError::NoFrame(timeout)))
    });
    timer
        .update_timer(Some(timeout), None)
        .into_result()
        .map_err(|err| CaptureError::Stream(format!("could not start the timeout: {err}")))?;

    main_loop.run();
    let _ = stream.disconnect();
    outcome.take()
}

/// The result of reading a frame, shared between the stream's callbacks. The first result wins
/// and stops the main loop.
#[derive(Clone)]
struct Outcome(Rc<OutcomeInner>);

struct OutcomeInner {
    result: RefCell<Option<Result<RgbaImage, CaptureError>>>,
    main_loop: pw::main_loop::MainLoopWeak,
}

impl Outcome {
    fn new(main_loop: &pw::main_loop::MainLoopRc) -> Self {
        Self(Rc::new(OutcomeInner {
            result: RefCell::default(),
            main_loop: main_loop.downgrade(),
        }))
    }

    fn is_finished(&self) -> bool {
        self.0.result.borrow().is_some()
    }

    fn finish(&self, result: Result<RgbaImage, CaptureError>) {
        if self.is_finished() {
            return;
        }
        self.0.result.replace(Some(result));
        if let Some(main_loop) = self.0.main_loop.upgrade() {
            main_loop.quit();
        }
    }

    fn take(&self) -> Result<RgbaImage, CaptureError> {
        self.0.result.take().unwrap_or_else(|| {
            Err(CaptureError::Stream(
                "the stream stopped without a result".to_owned(),
            ))
        })
    }
}

/// The bytes from one row to the next. Producers may leave the stride at 0 for tightly packed rows.
fn row_stride(stride: i32, width: u32) -> usize {
    match usize::try_from(stride) {
        Ok(0) | Err(_) => width as usize * 4,
        Ok(stride) => stride,
    }
}

/// The part of a buffer's memory holding the frame: `filled` bytes from `offset`, trimmed to the
/// memory.
fn filled_part(memory: &[u8], offset: u32, filled: u32) -> &[u8] {
    let start = (offset as usize).min(memory.len());
    let end = start.saturating_add(filled as usize).min(memory.len());
    &memory[start..end]
}

/// Reads the format the compositor agreed to.
fn negotiated_format(param: &Pod) -> Result<(PixelFormat, Rectangle), CaptureError> {
    let (media_type, media_subtype) = format_utils::parse_format(param)
        .map_err(|err| CaptureError::Stream(format!("unreadable stream format: {err}")))?;
    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
        return Err(CaptureError::Stream(
            "the stream isn't raw video".to_owned(),
        ));
    }
    let mut info = VideoInfoRaw::default();
    info.parse(param)
        .map_err(|err| CaptureError::Stream(format!("unreadable video format: {err}")))?;
    let pixel_format = match info.format() {
        VideoFormat::BGRA => PixelFormat::Bgra,
        VideoFormat::BGRx => PixelFormat::Bgrx,
        VideoFormat::RGBA => PixelFormat::Rgba,
        VideoFormat::RGBx => PixelFormat::Rgbx,
        other => return Err(CaptureError::PixelFormat(format!("{other:?}"))),
    };
    Ok((pixel_format, info.size()))
}

/// Asks for buffers in shared memory, with crop metadata.
fn request_buffers(stream: &pw::stream::Stream) -> Result<(), CaptureError> {
    let memory_types = (1 << spa::sys::SPA_DATA_MemFd) | (1 << spa::sys::SPA_DATA_MemPtr);
    let buffers = serialize(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![property(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: memory_types,
                    flags: Vec::new(),
                },
            ))),
        )],
    })?;
    let crop = serialize(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            property(
                spa::sys::SPA_PARAM_META_type,
                Value::Id(Id(spa::sys::SPA_META_VideoCrop)),
            ),
            property(
                spa::sys::SPA_PARAM_META_size,
                Value::Int(size_of::<spa::sys::spa_meta_region>() as i32),
            ),
        ],
    })?;
    stream.update_params(&mut [pod(&buffers)?, pod(&crop)?])?;
    Ok(())
}

/// The formats Tidepool can read: 8-bit RGB in any channel order, alpha preferred, at any size.
fn enum_format() -> Object {
    let formats = [
        VideoFormat::BGRA,
        VideoFormat::BGRx,
        VideoFormat::RGBA,
        VideoFormat::RGBx,
    ];
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            property(
                FormatProperties::MediaType.as_raw(),
                Value::Id(Id(MediaType::Video.as_raw())),
            ),
            property(
                FormatProperties::MediaSubtype.as_raw(),
                Value::Id(Id(MediaSubtype::Raw.as_raw())),
            ),
            property(
                FormatProperties::VideoFormat.as_raw(),
                Value::Choice(ChoiceValue::Id(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: Id(formats[0].as_raw()),
                        alternatives: formats.iter().map(|f| Id(f.as_raw())).collect(),
                    },
                ))),
            ),
            property(
                FormatProperties::VideoSize.as_raw(),
                Value::Choice(ChoiceValue::Rectangle(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: Rectangle {
                            width: 1920,
                            height: 1080,
                        },
                        min: Rectangle {
                            width: 1,
                            height: 1,
                        },
                        max: Rectangle {
                            width: MAX_SIZE,
                            height: MAX_SIZE,
                        },
                    },
                ))),
            ),
            property(
                FormatProperties::VideoFramerate.as_raw(),
                Value::Choice(ChoiceValue::Fraction(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: Fraction { num: 0, denom: 1 },
                        min: Fraction { num: 0, denom: 1 },
                        max: Fraction {
                            num: 1000,
                            denom: 1,
                        },
                    },
                ))),
            ),
        ],
    }
}

fn property(key: u32, value: Value) -> Property {
    Property {
        key,
        flags: PropertyFlags::empty(),
        value,
    }
}

fn serialize(object: Object) -> Result<Vec<u8>, CaptureError> {
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(bytes, _)| bytes.into_inner())
        .map_err(|err| CaptureError::Stream(format!("could not build a stream parameter: {err}")))
}

fn pod(bytes: &[u8]) -> Result<&Pod, CaptureError> {
    Pod::from_bytes(bytes)
        .ok_or_else(|| CaptureError::Stream("built an invalid stream parameter".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_rows_have_a_stride_of_four_bytes_per_pixel() {
        assert_eq!(row_stride(0, 10), 40);
        assert_eq!(row_stride(-40, 10), 40);
        assert_eq!(row_stride(64, 10), 64);
    }

    #[test]
    fn filled_part_stays_inside_the_memory() {
        let memory = [1, 2, 3, 4, 5, 6];
        assert_eq!(filled_part(&memory, 2, 3), &[3, 4, 5]);
        assert_eq!(filled_part(&memory, 4, 10), &[5, 6]);
        assert!(filled_part(&memory, 9, 3).is_empty());
    }

    #[test]
    fn stream_parameters_serialize() {
        let format = serialize(enum_format()).unwrap();
        assert!(pod(&format).unwrap().is_object());
    }
}
