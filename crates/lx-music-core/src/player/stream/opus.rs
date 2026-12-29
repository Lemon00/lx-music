//! Optional system libopus for Ogg mapping family 0. Loading it only for Opus
//! keeps other stations usable on Linux installations without the library.
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

type Create = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
type Decode = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut f32, c_int, c_int) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);
const MAX_FRAMES: usize = 5760; // 120 ms at 48 kHz

struct Library(NonNull<c_void>);
impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: this handle was returned by dlopen and has one owner.
        unsafe {
            libc::dlclose(self.0.as_ptr());
        }
    }
}

pub(super) struct Opus {
    _library: Library,
    state: NonNull<c_void>,
    decode_float: Decode,
    destroy: Destroy,
    channels: u16,
    skip: usize,
    gain: f32,
    samples: Vec<f32>,
}

impl Opus {
    pub(super) fn new(header: &[u8]) -> Result<Self, String> {
        if header.len() < 19
            || !header.starts_with(b"OpusHead")
            || header[18] != 0
            || !matches!(header[9], 1 | 2)
        {
            return Err("不支持的 Opus 声道映射".into());
        }
        let channels = u16::from(header[9]);
        let skip = u16::from_le_bytes([header[10], header[11]]) as usize;
        let gain_db = i16::from_le_bytes([header[16], header[17]]) as f32 / 256.0;
        // SAFETY: fixed SONAME and C strings. Symbols use the libopus ABI;
        // the library stays alive until after opus_decoder_destroy.
        unsafe {
            let library = Library(
                NonNull::new(libc::dlopen(
                    c"libopus.so.0".as_ptr(),
                    libc::RTLD_NOW | libc::RTLD_LOCAL,
                ))
                .ok_or("系统未安装 libopus.so.0")?,
            );
            let symbol = |name: &std::ffi::CStr| {
                NonNull::new(libc::dlsym(library.0.as_ptr(), name.as_ptr()))
                    .ok_or("系统 Opus 库接口不完整")
            };
            let create = std::mem::transmute::<*mut c_void, Create>(
                symbol(c"opus_decoder_create")?.as_ptr(),
            );
            let decode_float =
                std::mem::transmute::<*mut c_void, Decode>(symbol(c"opus_decode_float")?.as_ptr());
            let destroy = std::mem::transmute::<*mut c_void, Destroy>(
                symbol(c"opus_decoder_destroy")?.as_ptr(),
            );
            let mut error = 0;
            let state = NonNull::new(create(48000, channels.into(), &mut error))
                .ok_or("无法创建 Opus 解码器")?;
            Ok(Self {
                _library: library,
                state,
                decode_float,
                destroy,
                channels,
                skip,
                gain: 10.0f32.powf(gain_db / 20.0),
                samples: vec![0.0; MAX_FRAMES * channels as usize],
            })
        }
    }

    pub(super) fn channels(&self) -> u16 {
        self.channels
    }

    pub(super) fn decode(&mut self, packet: &[u8]) -> Result<&[f32], String> {
        if packet.is_empty() {
            return Ok(&[]);
        }
        let len = packet.len().try_into().map_err(|_| "Opus 音频包过大")?;
        // SAFETY: self owns the decoder exclusively; the input lives through
        // this call, and the output holds MAX_FRAMES samples per channel.
        let frames = unsafe {
            (self.decode_float)(
                self.state.as_ptr(),
                packet.as_ptr(),
                len,
                self.samples.as_mut_ptr(),
                MAX_FRAMES as c_int,
                0,
            )
        };
        let frames = usize::try_from(frames).map_err(|_| "Opus 音频解码失败")?;
        let skip = self.skip.min(frames);
        self.skip -= skip;
        let ch = self.channels as usize;
        let samples = &mut self.samples[skip * ch..frames * ch];
        for s in &mut *samples {
            *s *= self.gain;
        }
        Ok(samples)
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        // SAFETY: no copies of this decoder exist, and the library is live.
        unsafe {
            (self.destroy)(self.state.as_ptr());
        }
    }
}
