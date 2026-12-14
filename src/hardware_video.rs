//! Optional, in-process GStreamer backend. Load only the runtime libraries so
//! the application can start and use its Rust decoders without GStreamer.
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr::{null_mut, NonNull};
use std::sync::mpsc::SyncSender;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use libloading::Library;

use super::{
    next_encoded, send_frame, DecoderConfig, DemuxedFrame, Event, Frame, Input, PlaybackTiming,
    ENCODED_BYTES, ENCODED_ITEMS, STREAM_ENDED, WINDOW_END,
};

pub(super) enum Attempt {
    Finished(Result<(), &'static str>),
    Fallback(Recovery),
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) replay: VecDeque<DemuxedFrame>,
    pub(super) terminal: Option<&'static str>,
    pub(super) last_output: Option<f64>,
    replay_bytes: usize,
}

impl Recovery {
    fn remember(&mut self, unit: DemuxedFrame) {
        if self.replay.is_empty() && !(unit.keyframe && unit.intact) {
            return;
        }
        self.replay_bytes += unit.frame.capacity();
        self.replay.push_back(unit);
        // Keep the latest usable keyframe at or before the last output. The
        // hardware decoder can still have pictures queued from the previous GOP.
        if let Some(position) = self.last_output.and_then(|last| {
            self.replay
                .iter()
                .rposition(|unit| unit.keyframe && unit.intact && unit.elapsed <= last)
        }) {
            for unit in self.replay.drain(..position) {
                self.replay_bytes -= unit.frame.capacity();
            }
        }
        if self.replay_bytes > ENCODED_BYTES || self.replay.len() > ENCODED_ITEMS {
            self.replay.clear();
            self.replay_bytes = 0;
        }
    }
}

pub(super) async fn decode(
    mut decoder: Decoder,
    input: &mut Input<'_, DemuxedFrame>,
    frames: &SyncSender<Event>,
    ctx: &Option<eframe::egui::Context>,
    timing: &PlaybackTiming,
    from: f64,
) -> Attempt {
    let mut recovery = Recovery::default();
    let mut config = None;
    let mut last_decoded = Instant::now();
    let mut pending = 0;
    loop {
        let mut unit = match next_encoded(input, last_decoded, 30).await {
            Ok(unit) => unit,
            Err(terminal @ (STREAM_ENDED | WINDOW_END)) => {
                recovery.terminal = Some(terminal);
                if decoder.finish().is_err() {
                    break;
                }
                loop {
                    match decoder.pull(Duration::from_millis(250)) {
                        Ok(Some((image, elapsed))) => {
                            recovery.last_output = Some(
                                recovery
                                    .last_output
                                    .map_or(elapsed, |last| last.max(elapsed)),
                            );
                            if !send_frame(frames, ctx, image, elapsed, Some(timing), from).await {
                                return Attempt::Finished(Ok(()));
                            }
                        }
                        Ok(None) if decoder.is_eos() && recovery.last_output.is_some() => {
                            return Attempt::Finished(Err(terminal));
                        }
                        _ => break,
                    }
                }
                break;
            }
            Err(error) => return Attempt::Finished(Err(error)),
        };
        let pushed = decoder.push(&unit);
        if unit.config.is_some() {
            config.clone_from(&unit.config);
        } else if unit.keyframe {
            unit.config.clone_from(&config);
        }
        recovery.remember(unit);
        if pushed.is_err() {
            break;
        }
        match decoder.pull(Duration::from_millis(4)) {
            Ok(Some((image, elapsed))) => {
                recovery.last_output = Some(
                    recovery
                        .last_output
                        .map_or(elapsed, |last| last.max(elapsed)),
                );
                if !send_frame(frames, ctx, image, elapsed, Some(timing), from).await {
                    return Attempt::Finished(Ok(()));
                }
                last_decoded = Instant::now();
                pending = 0;
            }
            Ok(None) => {
                pending += 1;
                if pending >= 120
                    || (pending >= 16 && last_decoded.elapsed() >= Duration::from_secs(4))
                {
                    break;
                }
            }
            Err(()) => break,
        }
    }
    Attempt::Fallback(recovery)
}

type Handle = *mut c_void;

// Public layouts from gstminiobject.h and gstbuffer.h (GStreamer 1.x).
// PTS is exposed by a C macro rather than an exported function.
#[repr(C)]
struct MiniObject {
    type_id: usize,
    ref_count: c_int,
    lock_state: c_int,
    flags: u32,
    copy: Handle,
    dispose: Handle,
    free: Handle,
    private_uint: u32,
    private_pointer: Handle,
}

#[repr(C)]
struct Buffer {
    object: MiniObject,
    pool: Handle,
    pts: u64,
}

macro_rules! gstreamer_api {
    ($($library:ident { $($name:ident: $signature:ty),+ $(,)? })+) => {
        struct Api {
            $($($name: $signature,)+)+
            _libraries: [Library; 2],
            _plugins: Vec<Library>,
        }

        impl Api {
            fn load() -> Option<Self> {
                let ([$($library),+], plugins) = open_libraries()?;
                // These symbols are all from GStreamer's stable C ABI. Keep
                // both libraries loaded for the lifetime of their functions.
                unsafe {
                    let api = Self {
                        $($($name: *$library.get(stringify!($name).as_bytes()).ok()?,)+)+
                        _libraries: [$($library),+],
                        _plugins: plugins,
                    };
                    // Scan plugins in this process; no gst-plugin-scanner helper is needed.
                    (api.gst_registry_fork_set_enabled)(0);
                    ((api.gst_init_check)(null_mut(), null_mut(), null_mut()) != 0).then_some(api)
                }
            }
        }
    };
}

gstreamer_api! {
    core {
        gst_init_check: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char, *mut Handle) -> c_int,
        gst_registry_fork_set_enabled: unsafe extern "C" fn(c_int),
        gst_parse_launch_full: unsafe extern "C" fn(*const c_char, Handle, u32, *mut Handle) -> Handle,
        gst_bin_get_by_name: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
        gst_element_get_bus: unsafe extern "C" fn(Handle) -> Handle,
        gst_element_set_state: unsafe extern "C" fn(Handle, c_int) -> c_int,
        gst_bus_pop_filtered: unsafe extern "C" fn(Handle, u32) -> Handle,
        gst_object_unref: unsafe extern "C" fn(Handle),
        gst_mini_object_unref: unsafe extern "C" fn(Handle),
        gst_buffer_new_allocate: unsafe extern "C" fn(Handle, usize, Handle) -> Handle,
        gst_buffer_fill: unsafe extern "C" fn(Handle, usize, *const c_void, usize) -> usize,
        gst_buffer_extract: unsafe extern "C" fn(Handle, usize, Handle, usize) -> usize,
        gst_sample_get_buffer: unsafe extern "C" fn(Handle) -> Handle,
        gst_sample_get_caps: unsafe extern "C" fn(Handle) -> Handle,
        gst_caps_get_structure: unsafe extern "C" fn(Handle, u32) -> Handle,
        gst_structure_get_int: unsafe extern "C" fn(Handle, *const c_char, *mut c_int) -> c_int,
    }
    app {
        gst_app_src_push_buffer: unsafe extern "C" fn(Handle, Handle) -> c_int,
        gst_app_src_end_of_stream: unsafe extern "C" fn(Handle) -> c_int,
        gst_app_src_get_current_level_bytes: unsafe extern "C" fn(Handle) -> u64,
        gst_app_sink_try_pull_sample: unsafe extern "C" fn(Handle, u64) -> Handle,
        gst_app_sink_is_eos: unsafe extern "C" fn(Handle) -> c_int,
    }
}

#[cfg(target_os = "linux")]
fn open_libraries() -> Option<([Library; 2], Vec<Library>)> {
    // Resolve the versioned sonames using the system dynamic loader.
    unsafe {
        Some((
            [
                Library::new("libgstreamer-1.0.so.0").ok()?,
                Library::new("libgstapp-1.0.so.0").ok()?,
            ],
            Vec::new(),
        ))
    }
}

#[cfg(target_os = "windows")]
fn open_libraries() -> Option<([Library; 2], Vec<Library>)> {
    use libloading::os::windows::Library as WindowsLibrary;
    use std::{os::windows::ffi::OsStrExt, path::PathBuf};
    use windows::{
        core::PCWSTR,
        Win32::System::LibraryLoader::{
            AddDllDirectory, RemoveDllDirectory, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        },
    };

    let installed = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .map(|path| path.join("gstreamer/1.0/msvc_x86_64"));
    let configured = std::env::var_os("GSTREAMER_1_0_ROOT_MSVC_X86_64")
        .or_else(|| std::env::var_os("GSTREAMER_ROOT_X86_64"))
        .map(PathBuf::from);
    let default = PathBuf::from(r"C:\gstreamer\1.0\msvc_x86_64");
    [configured, installed, Some(default)]
        .into_iter()
        .flatten()
        .filter(|path| path.is_absolute())
        .find_map(|root| {
            let bin = root.join("bin");
            let plugin_dir = root.join("lib/gstreamer-1.0");
            let bin_wide: Vec<u16> = bin.as_os_str().encode_wide().chain([0]).collect();
            // GStreamer's plugin DLLs live outside bin and depend on DLLs
            // from bin. Preload only the pipeline's plugins with an explicit
            // search path so the user doesn't need to put GStreamer on PATH.
            unsafe {
                let cookie = AddDllDirectory(PCWSTR(bin_wide.as_ptr()));
                if cookie.is_null() {
                    return None;
                }
                let load = |path| {
                    WindowsLibrary::load_with_flags(
                        path,
                        (LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS).0,
                    )
                    .ok()
                    .map(Library::from)
                };
                let loaded = (|| {
                    let libraries = [
                        load(bin.join("gstreamer-1.0-0.dll"))?,
                        load(bin.join("gstapp-1.0-0.dll"))?,
                    ];
                    let plugins = [
                        "gstapp.dll",
                        "gstcoreelements.dll",
                        "gstd3d11.dll",
                        "gstvideoparsersbad.dll",
                        "gstvideoconvertscale.dll",
                    ]
                    .into_iter()
                    .filter_map(|name| load(plugin_dir.join(name)))
                    .collect();
                    Some((libraries, plugins))
                })();
                let _ = RemoveDllDirectory(cookie);
                loaded
            }
        })
}

struct Object(NonNull<c_void>, &'static Api);

impl Object {
    fn new(handle: Handle, api: &'static Api) -> Option<Self> {
        Some(Self(NonNull::new(handle)?, api))
    }

    fn handle(&self) -> Handle {
        self.0.as_ptr()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // Each Object owns one GstObject reference.
        unsafe { (self.1.gst_object_unref)(self.handle()) };
    }
}

pub(super) struct Decoder {
    api: &'static Api,
    pipeline: Object,
    source: Object,
    sink: Object,
    bus: Object,
    time_origin: Option<f64>,
    annex_b: Vec<u8>,
}

impl Decoder {
    pub(super) fn open(h264: bool) -> Option<Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        let api = API.get_or_init(Api::load).as_ref()?;
        let codec = if h264 { "h264" } else { "h265" };
        #[cfg(target_os = "linux")]
        let prefixes = ["va", "vaapi"];
        #[cfg(target_os = "windows")]
        let prefixes = ["d3d11"];
        // Name hardware decoders explicitly; never autoplug a software decoder.
        prefixes.into_iter().find_map(|prefix| {
            let description = CString::new(format!(
                "appsrc name=source format=time caps=\"video/x-{codec},stream-format=byte-stream,alignment=au\" \
                 ! {codec}parse ! {prefix}{codec}dec ! video/x-raw ! videoconvert \
                 ! video/x-raw,format=RGB ! appsink name=sink sync=false max-buffers=2"
            ))
            .ok()?;
            // All handles are owned references (or null). The description
            // contains only fixed element names and caps, never stream data.
            unsafe {
                const PARSE_FATAL_ERRORS: u32 = 1;
                let pipeline = Object::new(
                    (api.gst_parse_launch_full)(description.as_ptr(), null_mut(), PARSE_FATAL_ERRORS, null_mut()),
                    api,
                )?;
                let source = Object::new((api.gst_bin_get_by_name)(pipeline.handle(), c"source".as_ptr()), api)?;
                let sink = Object::new((api.gst_bin_get_by_name)(pipeline.handle(), c"sink".as_ptr()), api)?;
                let bus = Object::new((api.gst_element_get_bus)(pipeline.handle()), api)?;
                let decoder = Self { api, pipeline, source, sink, bus, time_origin: None, annex_b: Vec::new() };
                const PLAYING: c_int = 4;
                ((api.gst_element_set_state)(decoder.pipeline.handle(), PLAYING) != 0).then_some(decoder)
            }
        })
    }

    pub(super) fn push(&mut self, unit: &DemuxedFrame) -> Result<(), ()> {
        let origin = *self.time_origin.get_or_insert(unit.elapsed - 60.0);
        let pts = Duration::try_from_secs_f64(unit.elapsed - origin).map_err(|_| ())?;
        let pts = u64::try_from(pts.as_nanos()).map_err(|_| ())?;
        self.annex_b.clear();
        if let Some(config) = unit.config.as_deref() {
            match config {
                DecoderConfig::H264(extra) => append_avcc_headers(&mut self.annex_b, extra)?,
                DecoderConfig::H265(params) => {
                    for nal in params {
                        append_nal(&mut self.annex_b, nal);
                    }
                }
            }
        }
        let mut data = unit.frame.as_slice();
        while !data.is_empty() {
            let size =
                u32::from_be_bytes(data.get(..4).ok_or(())?.try_into().map_err(|_| ())?) as usize;
            let (nal, tail) = data[4..].split_at_checked(size).ok_or(())?;
            append_nal(&mut self.annex_b, nal);
            data = tail;
        }
        let count = self.annex_b.len();
        // The new buffer is writable up to push_buffer, which takes ownership
        // even on flow errors. Only the public PTS field is touched.
        unsafe {
            let source = self.source.handle();
            if (self.api.gst_app_src_get_current_level_bytes)(source).saturating_add(count as u64)
                > ENCODED_BYTES as u64
            {
                return Err(());
            }
            let buffer = (self.api.gst_buffer_new_allocate)(null_mut(), count, null_mut());
            if buffer.is_null() {
                return Err(());
            }
            if (self.api.gst_buffer_fill)(buffer, 0, self.annex_b.as_ptr().cast(), count) != count {
                (self.api.gst_mini_object_unref)(buffer);
                return Err(());
            }
            (*buffer.cast::<Buffer>()).pts = pts;
            if (self.api.gst_app_src_push_buffer)(source, buffer) != 0 {
                return Err(());
            }
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<(), ()> {
        // EOS flushes pictures retained by the parser and decoder.
        (unsafe { (self.api.gst_app_src_end_of_stream)(self.source.handle()) } == 0)
            .then_some(())
            .ok_or(())
    }

    pub(super) fn is_eos(&self) -> bool {
        unsafe { (self.api.gst_app_sink_is_eos)(self.sink.handle()) != 0 }
    }

    pub(super) fn pull(&self, timeout: Duration) -> Result<Option<(Frame, f64)>, ()> {
        // All pointers obtained from the sample remain valid until it is unreffed.
        unsafe {
            const MESSAGE_ERROR: u32 = 1 << 1;
            let error = (self.api.gst_bus_pop_filtered)(self.bus.handle(), MESSAGE_ERROR);
            if !error.is_null() {
                (self.api.gst_mini_object_unref)(error);
                return Err(());
            }
            let sample = (self.api.gst_app_sink_try_pull_sample)(
                self.sink.handle(),
                timeout.as_nanos() as u64,
            );
            if sample.is_null() {
                return Ok(None);
            }
            let result = self.read_sample(sample);
            (self.api.gst_mini_object_unref)(sample);
            result.map(Some)
        }
    }

    unsafe fn read_sample(&self, sample: Handle) -> Result<(Frame, f64), ()> {
        let caps = NonNull::new((self.api.gst_sample_get_caps)(sample)).ok_or(())?;
        let structure =
            NonNull::new((self.api.gst_caps_get_structure)(caps.as_ptr(), 0)).ok_or(())?;
        let buffer = NonNull::new((self.api.gst_sample_get_buffer)(sample)).ok_or(())?;
        let dimension = |field: &std::ffi::CStr| {
            let mut value = 0;
            let found =
                (self.api.gst_structure_get_int)(structure.as_ptr(), field.as_ptr(), &mut value);
            (found != 0 && value > 0)
                .then_some(value as usize)
                .ok_or(())
        };
        let (width, height) = (dimension(c"width")?, dimension(c"height")?);
        if width.checked_mul(height).ok_or(())? > 8_294_400 {
            return Err(());
        }
        let pts = (*buffer.as_ptr().cast::<Buffer>()).pts;
        if pts == u64::MAX {
            return Err(());
        }
        let row = width * 3;
        // System-memory RGB from videoconvert uses rows aligned to 4 bytes.
        let stride = row.next_multiple_of(4);
        let mut rgb = vec![0; stride * height];
        if (self.api.gst_buffer_extract)(buffer.as_ptr(), 0, rgb.as_mut_ptr().cast(), rgb.len())
            != rgb.len()
        {
            return Err(());
        }
        if stride != row {
            for y in 1..height {
                rgb.copy_within(y * stride..y * stride + row, y * row);
            }
            rgb.truncate(row * height);
        }
        let elapsed = Duration::from_nanos(pts).as_secs_f64() + self.time_origin.ok_or(())?;
        Ok((
            Frame {
                width,
                height,
                rgb,
                recording_elapsed: None,
            },
            elapsed,
        ))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        const NULL_STATE: c_int = 1;
        // Stop streaming threads before dropping the pipeline and its elements.
        unsafe { (self.api.gst_element_set_state)(self.pipeline.handle(), NULL_STATE) };
    }
}

fn append_nal(output: &mut Vec<u8>, nal: &[u8]) {
    if !nal.is_empty() {
        output.extend_from_slice(&[0, 0, 0, 1]);
        output.extend_from_slice(nal);
    }
}

fn append_avcc_headers(output: &mut Vec<u8>, extra: &[u8]) -> Result<(), ()> {
    // The software parser strips the NAL header and emulation-prevention
    // bytes. Keep the original NAL payloads when converting avcC to Annex B.
    if extra.first() != Some(&1) {
        return Err(());
    }
    let mut data = extra.get(5..).ok_or(())?;
    for count_mask in [0x1f, 0xff] {
        let (&count, rest) = data.split_first().ok_or(())?;
        data = rest;
        for _ in 0..(count & count_mask) {
            let (&[hi, lo], rest) = data.split_first_chunk::<2>().ok_or(())?;
            let (nal, tail) = rest
                .split_at_checked(usize::from(u16::from_be_bytes([hi, lo])))
                .ok_or(())?;
            append_nal(output, nal);
            data = tail;
        }
    }
    Ok(())
}
