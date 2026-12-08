use crate::audio::AudioProducer;
use crate::libretro::sys::*;
use anyhow::{Context, Result, anyhow};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MAX_PLAYERS: usize = 4;

#[derive(Debug, Clone, Default)]
pub struct FrameBuffer {
    pub width: usize,
    pub height: usize,
    /// Android Bitmap ARGB_8888 format (0xAARRGGBB as i32) for zero-conversion Canvas blitting
    pub argb: Vec<i32>,
    pub frame_seq: u64,
}

struct HostState {
    pixel_format: c_int,
    rotation: u32,
    system_dir: CString,
    save_dir: CString,
    core_path: CString,
    username: CString,
    variables: HashMap<String, CString>,
    variables_updated: bool,
    inputs: [u16; MAX_PLAYERS],
    frame: FrameBuffer,
    av_info: retro_system_av_info,
    av_info_dirty: bool,
    audio_producer: Option<AudioProducer>,
    in_rollback: bool,
    last_core_message: Option<String>,
}

impl HostState {
    fn new(system_dir: &Path, save_dir: &Path, core_path: &Path, username: &str) -> Self {
        let to_cstr = |p: &Path| {
            CString::new(p.to_string_lossy().as_bytes())
                .unwrap_or_else(|_| CString::new(".").unwrap())
        };
        let mut variables = HashMap::new();
        for (k, v) in [
            ("pcsx_rearmed_gpu_thread_rendering", "disabled"),
            ("pcsx_rearmed_frameskip_type", "disabled"),
            ("pcsx_rearmed_multitap", "disabled"),
        ] {
            if let Ok(cv) = CString::new(v) {
                variables.insert(k.to_string(), cv);
            }
        }
        Self {
            pixel_format: RETRO_PIXEL_FORMAT_0RGB1555,
            rotation: 0,
            system_dir: to_cstr(system_dir),
            save_dir: to_cstr(save_dir),
            core_path: to_cstr(core_path),
            username: CString::new(username.as_bytes()).unwrap_or_else(|_| CString::new("Player").unwrap()),
            variables,
            variables_updated: false,
            inputs: [0; MAX_PLAYERS],
            frame: FrameBuffer::default(),
            av_info: retro_system_av_info::default(),
            av_info_dirty: false,
            audio_producer: None,
            in_rollback: false,
            last_core_message: None,
        }
    }
}

static ACTIVE_HOST: Mutex<Option<Box<HostState>>> = Mutex::new(None);
static mut HOST_PTR: *mut HostState = std::ptr::null_mut();

unsafe fn register_variable_default(host: &mut HostState, key: &str, value: &str) {
    if !host.variables.contains_key(key) {
        if let Ok(cval) = CString::new(value) {
            host.variables.insert(key.to_string(), cval);
        }
    }
}

unsafe extern "C" fn environment_cb(cmd: c_uint, data: *mut c_void) -> bool {
    let host = unsafe {
        if HOST_PTR.is_null() {
            return false;
        }
        &mut *HOST_PTR
    };

    match cmd {
        RETRO_ENVIRONMENT_SET_ROTATION => {
            if !data.is_null() {
                host.rotation = unsafe { *(data as *const c_uint) } % 4;
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_OVERSCAN | RETRO_ENVIRONMENT_GET_CAN_DUPE => {
            if !data.is_null() {
                unsafe { *(data as *mut bool) = true };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_MESSAGE => {
            if !data.is_null() {
                let msg = unsafe { &*(data as *const retro_message) };
                if !msg.msg.is_null() {
                    let text = unsafe { CStr::from_ptr(msg.msg) }.to_string_lossy().to_string();
                    host.last_core_message = Some(text);
                }
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SHUTDOWN
        | RETRO_ENVIRONMENT_SET_PERFORMANCE_LEVEL
        | RETRO_ENVIRONMENT_SET_INPUT_DESCRIPTORS
        | RETRO_ENVIRONMENT_SET_CONTROLLER_INFO
        | RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME
        | RETRO_ENVIRONMENT_SET_SERIALIZATION_QUIRKS
        | RETRO_ENVIRONMENT_SET_MEMORY_MAPS
        | RETRO_ENVIRONMENT_SET_SUPPORT_ACHIEVEMENTS
        | RETRO_ENVIRONMENT_SET_CORE_OPTIONS_DISPLAY => true,
        RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY | RETRO_ENVIRONMENT_GET_CORE_ASSETS_DIRECTORY => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = host.system_dir.as_ptr() };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = host.save_dir.as_ptr() };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_LIBRETRO_PATH => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = host.core_path.as_ptr() };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_USERNAME => {
            if !data.is_null() {
                unsafe { *(data as *mut *const c_char) = host.username.as_ptr() };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_LANGUAGE => {
            if !data.is_null() {
                unsafe { *(data as *mut c_uint) = RETRO_LANGUAGE_ENGLISH };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_PIXEL_FORMAT => {
            if !data.is_null() {
                let fmt = unsafe { *(data as *const c_int) };
                if matches!(fmt, RETRO_PIXEL_FORMAT_0RGB1555 | RETRO_PIXEL_FORMAT_XRGB8888 | RETRO_PIXEL_FORMAT_RGB565) {
                    host.pixel_format = fmt;
                    return true;
                }
            }
            false
        }
        RETRO_ENVIRONMENT_GET_INPUT_DEVICE_CAPABILITIES => {
            if !data.is_null() {
                unsafe { *(data as *mut u64) = (1u64 << RETRO_DEVICE_JOYPAD) | (1u64 << RETRO_DEVICE_ANALOG) };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_INPUT_BITMASKS => true,
        RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE => {
            if !data.is_null() {
                unsafe { *(data as *mut c_int) = if host.in_rollback { 0 } else { 3 } };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION => {
            if !data.is_null() {
                unsafe { *(data as *mut c_uint) = 2 };
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_VARIABLES => {
            if !data.is_null() {
                let mut ptr = data as *const retro_variable;
                loop {
                    let var = unsafe { &*ptr };
                    if var.key.is_null() { break; }
                    if !var.value.is_null() {
                        let key = unsafe { CStr::from_ptr(var.key) }.to_string_lossy();
                        let val_desc = unsafe { CStr::from_ptr(var.value) }.to_string_lossy();
                        if let Some((_, rest)) = val_desc.split_once(';') {
                            let first = rest.trim().split('|').next().unwrap_or("").trim();
                            if !first.is_empty() {
                                unsafe { register_variable_default(host, &key, first) };
                            }
                        }
                    }
                    ptr = unsafe { ptr.add(1) };
                }
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_CORE_OPTIONS | RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL => {
            if !data.is_null() {
                let mut ptr = if cmd == RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL {
                    unsafe { (*(data as *const retro_core_options_intl)).us }
                } else {
                    data as *const retro_core_option_definition
                };
                if !ptr.is_null() {
                    loop {
                        let def = unsafe { &*ptr };
                        if def.key.is_null() { break; }
                        let key = unsafe { CStr::from_ptr(def.key) }.to_string_lossy();
                        let val_ptr = if !def.default_value.is_null() { def.default_value } else { def.values[0].value };
                        if !val_ptr.is_null() {
                            let val = unsafe { CStr::from_ptr(val_ptr) }.to_string_lossy();
                            unsafe { register_variable_default(host, &key, &val) };
                        }
                        ptr = unsafe { ptr.add(1) };
                    }
                    return true;
                }
            }
            false
        }
        RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2 | RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL => {
            if !data.is_null() {
                let opts = if cmd == RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL {
                    unsafe { (*(data as *const retro_core_options_v2_intl)).us }
                } else {
                    data as *const retro_core_options_v2
                };
                if !opts.is_null() {
                    let mut ptr = unsafe { (*opts).definitions };
                    if !ptr.is_null() {
                        loop {
                            let def = unsafe { &*ptr };
                            if def.key.is_null() { break; }
                            let key = unsafe { CStr::from_ptr(def.key) }.to_string_lossy();
                            let val_ptr = if !def.default_value.is_null() { def.default_value } else { def.values[0].value };
                            if !val_ptr.is_null() {
                                let val = unsafe { CStr::from_ptr(val_ptr) }.to_string_lossy();
                                unsafe { register_variable_default(host, &key, &val) };
                            }
                            ptr = unsafe { ptr.add(1) };
                        }
                        return true;
                    }
                }
            }
            false
        }
        RETRO_ENVIRONMENT_GET_VARIABLE => {
            if !data.is_null() {
                let var = unsafe { &mut *(data as *mut retro_variable) };
                if !var.key.is_null() {
                    let key = unsafe { CStr::from_ptr(var.key) }.to_string_lossy();
                    if let Some(val) = host.variables.get(key.as_ref()) {
                        var.value = val.as_ptr();
                        return true;
                    }
                }
                var.value = std::ptr::null();
                return false;
            }
            false
        }
        RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE => {
            if !data.is_null() {
                unsafe { *(data as *mut bool) = host.variables_updated };
                host.variables_updated = false;
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO => {
            if !data.is_null() {
                host.av_info = unsafe { *(data as *const retro_system_av_info) };
                host.av_info_dirty = true;
                return true;
            }
            false
        }
        RETRO_ENVIRONMENT_SET_GEOMETRY => {
            if !data.is_null() {
                host.av_info.geometry = unsafe { *(data as *const retro_game_geometry) };
                host.av_info_dirty = true;
                return true;
            }
            false
        }
        _ => false,
    }
}

unsafe extern "C" fn video_refresh_cb(data: *const c_void, width: c_uint, height: c_uint, pitch: usize) {
    let host = unsafe {
        if HOST_PTR.is_null() { return; }
        &mut *HOST_PTR
    };
    if host.in_rollback || data.is_null() || width == 0 || height == 0 {
        return;
    }

    let w = width as usize;
    let h = height as usize;
    let src = data as *const u8;
    let (out_w, out_h) = match host.rotation {
        1 | 3 => (h, w),
        _ => (w, h),
    };

    host.frame.width = out_w;
    host.frame.height = out_h;
    host.frame.argb.resize(out_w * out_h, 0xFF000000u32 as i32);
    let dst = &mut host.frame.argb;

    if host.rotation == 0 {
        match host.pixel_format {
            RETRO_PIXEL_FORMAT_XRGB8888 => {
                for y in 0..h {
                    let row = unsafe { std::slice::from_raw_parts(src.add(y * pitch) as *const u32, w) };
                    let dst_row = &mut dst[y * w..(y + 1) * w];
                    for (d, &px) in dst_row.iter_mut().zip(row.iter()) {
                        *d = (0xFF000000u32 | (px & 0x00FFFFFF)) as i32;
                    }
                }
            }
            RETRO_PIXEL_FORMAT_RGB565 => {
                for y in 0..h {
                    let row = unsafe { std::slice::from_raw_parts(src.add(y * pitch) as *const u16, w) };
                    let dst_row = &mut dst[y * w..(y + 1) * w];
                    for (d, &px) in dst_row.iter_mut().zip(row.iter()) {
                        let r5 = ((px >> 11) & 0x1f) as u32;
                        let g6 = ((px >> 5) & 0x3f) as u32;
                        let b5 = (px & 0x1f) as u32;
                        let r = (r5 << 3) | (r5 >> 2);
                        let g = (g6 << 2) | (g6 >> 4);
                        let b = (b5 << 3) | (b5 >> 2);
                        *d = (0xFF000000u32 | (r << 16) | (g << 8) | b) as i32;
                    }
                }
            }
            _ => {
                for y in 0..h {
                    let row = unsafe { std::slice::from_raw_parts(src.add(y * pitch) as *const u16, w) };
                    let dst_row = &mut dst[y * w..(y + 1) * w];
                    for (d, &px) in dst_row.iter_mut().zip(row.iter()) {
                        let r5 = ((px >> 10) & 0x1f) as u32;
                        let g5 = ((px >> 5) & 0x1f) as u32;
                        let b5 = (px & 0x1f) as u32;
                        let r = (r5 << 3) | (r5 >> 2);
                        let g = (g5 << 3) | (g5 >> 2);
                        let b = (b5 << 3) | (b5 >> 2);
                        *d = (0xFF000000u32 | (r << 16) | (g << 8) | b) as i32;
                    }
                }
            }
        }
    } else {
        #[inline(always)]
        fn map_dst(x: usize, y: usize, w: usize, h: usize, rotation: u32) -> usize {
            match rotation {
                1 => (w - 1 - x) * h + y,
                2 => (h - 1 - y) * w + (w - 1 - x),
                3 => x * h + (h - 1 - y),
                _ => y * w + x,
            }
        }
        for y in 0..h {
            for x in 0..w {
                let argb = match host.pixel_format {
                    RETRO_PIXEL_FORMAT_XRGB8888 => {
                        let px = unsafe { *(src.add(y * pitch) as *const u32).add(x) };
                        (0xFF000000u32 | (px & 0x00FFFFFF)) as i32
                    }
                    RETRO_PIXEL_FORMAT_RGB565 => {
                        let px = unsafe { *(src.add(y * pitch) as *const u16).add(x) };
                        let r5 = ((px >> 11) & 0x1f) as u32;
                        let g6 = ((px >> 5) & 0x3f) as u32;
                        let b5 = (px & 0x1f) as u32;
                        let r = (r5 << 3) | (r5 >> 2);
                        let g = (g6 << 2) | (g6 >> 4);
                        let b = (b5 << 3) | (b5 >> 2);
                        (0xFF000000u32 | (r << 16) | (g << 8) | b) as i32
                    }
                    _ => {
                        let px = unsafe { *(src.add(y * pitch) as *const u16).add(x) };
                        let r5 = ((px >> 10) & 0x1f) as u32;
                        let g5 = ((px >> 5) & 0x1f) as u32;
                        let b5 = (px & 0x1f) as u32;
                        let r = (r5 << 3) | (r5 >> 2);
                        let g = (g5 << 3) | (g5 >> 2);
                        let b = (b5 << 3) | (b5 >> 2);
                        (0xFF000000u32 | (r << 16) | (g << 8) | b) as i32
                    }
                };
                dst[map_dst(x, y, w, h, host.rotation)] = argb;
            }
        }
    }

    host.frame.frame_seq = host.frame.frame_seq.wrapping_add(1);
}

unsafe extern "C" fn audio_sample_cb(left: i16, right: i16) {
    let host = unsafe {
        if HOST_PTR.is_null() { return; }
        &mut *HOST_PTR
    };
    if host.in_rollback { return; }
    if let Some(ref mut prod) = host.audio_producer {
        prod.push_i16_stereo(&[left, right]);
    }
}

unsafe extern "C" fn audio_sample_batch_cb(data: *const i16, frames: usize) -> usize {
    let host = unsafe {
        if HOST_PTR.is_null() || data.is_null() { return frames; }
        &mut *HOST_PTR
    };
    if host.in_rollback || frames == 0 { return frames; }
    if let Some(ref mut prod) = host.audio_producer {
        let slice = unsafe { std::slice::from_raw_parts(data, frames * 2) };
        prod.push_i16_stereo(slice);
    }
    frames
}

unsafe extern "C" fn input_poll_cb() {}

unsafe extern "C" fn input_state_cb(port: c_uint, device: c_uint, _index: c_uint, id: c_uint) -> i16 {
    let host = unsafe {
        if HOST_PTR.is_null() { return 0; }
        &*HOST_PTR
    };
    let port_idx = port as usize;
    if port_idx >= MAX_PLAYERS || (device & RETRO_DEVICE_MASK) != RETRO_DEVICE_JOYPAD {
        return 0;
    }
    let mask = host.inputs[port_idx];
    if id == RETRO_DEVICE_ID_JOYPAD_MASK {
        return mask as i16;
    }
    if id < 16 && (mask & (1u16 << id)) != 0 { 1 } else { 0 }
}

pub struct LibretroCore {
    _lib: Library,
    pub core_name: String,
    fn_deinit: FnRetroDeinit,
    fn_reset: FnRetroReset,
    fn_run: FnRetroRun,
    fn_serialize_size: FnRetroSerializeSize,
    fn_serialize: FnRetroSerialize,
    fn_unserialize: FnRetroUnserialize,
    fn_get_memory_data: Option<FnRetroGetMemoryData>,
    fn_get_memory_size: Option<FnRetroGetMemorySize>,
    fn_cheat_reset: Option<FnRetroCheatReset>,
    fn_cheat_set: Option<FnRetroCheatSet>,
    fn_unload_game: FnRetroUnloadGame,
    game_loaded: bool,
    _rom_buffer: Option<Vec<u8>>,
}

impl LibretroCore {
    pub fn load(
        core_id: &str,
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
        username: &str,
        audio_producer: Option<AudioProducer>,
    ) -> Result<Self> {
        if !core_path.exists() {
            return Err(anyhow!("核心不存在: {}", core_path.display()));
        }
        if !rom_path.exists() {
            return Err(anyhow!("游戏文件不存在: {}", rom_path.display()));
        }
        {
            let mut guard = ACTIVE_HOST.lock().unwrap();
            if guard.is_some() {
                return Err(anyhow!("已有正在运行的核心实例"));
            }
            let mut state = Box::new(HostState::new(system_dir, save_dir, core_path, username));
            state.audio_producer = audio_producer;
            unsafe { HOST_PTR = state.as_mut() as *mut HostState; }
            *guard = Some(state);
        }
        let res = Self::load_inner(core_id, core_path, rom_path);
        if res.is_err() {
            unsafe { HOST_PTR = std::ptr::null_mut(); }
            *ACTIVE_HOST.lock().unwrap() = None;
        }
        res
    }

    fn load_inner(core_id: &str, core_path: &Path, rom_path: &Path) -> Result<Self> {
        let lib = unsafe { Library::new(core_path).with_context(|| format!("dlopen失败: {}", core_path.display()))? };
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let s: libloading::Symbol<$ty> = unsafe { lib.get($name)? };
                *s
            }};
        }

        let fn_set_environment = sym!(b"retro_set_environment\0", FnRetroSetEnvironment);
        let fn_set_video_refresh = sym!(b"retro_set_video_refresh\0", FnRetroSetVideoRefresh);
        let fn_set_audio_sample = sym!(b"retro_set_audio_sample\0", FnRetroSetAudioSample);
        let fn_set_audio_sample_batch = sym!(b"retro_set_audio_sample_batch\0", FnRetroSetAudioSampleBatch);
        let fn_set_input_poll = sym!(b"retro_set_input_poll\0", FnRetroSetInputPoll);
        let fn_set_input_state = sym!(b"retro_set_input_state\0", FnRetroSetInputState);
        let fn_init = sym!(b"retro_init\0", FnRetroInit);
        let fn_deinit = sym!(b"retro_deinit\0", FnRetroDeinit);
        let fn_api_version = sym!(b"retro_api_version\0", FnRetroApiVersion);
        let fn_get_system_info = sym!(b"retro_get_system_info\0", FnRetroGetSystemInfo);
        let fn_get_system_av_info = sym!(b"retro_get_system_av_info\0", FnRetroGetSystemAvInfo);
        let fn_reset = sym!(b"retro_reset\0", FnRetroReset);
        let fn_run = sym!(b"retro_run\0", FnRetroRun);
        let fn_serialize_size = sym!(b"retro_serialize_size\0", FnRetroSerializeSize);
        let fn_serialize = sym!(b"retro_serialize\0", FnRetroSerialize);
        let fn_unserialize = sym!(b"retro_unserialize\0", FnRetroUnserialize);
        let fn_load_game = sym!(b"retro_load_game\0", FnRetroLoadGame);
        let fn_unload_game = sym!(b"retro_unload_game\0", FnRetroUnloadGame);
        let fn_set_controller_port_device = unsafe { lib.get::<FnRetroSetControllerPortDevice>(b"retro_set_controller_port_device\0").ok().map(|s| *s) };
        let fn_get_memory_data = unsafe { lib.get::<FnRetroGetMemoryData>(b"retro_get_memory_data\0").ok().map(|s| *s) };
        let fn_get_memory_size = unsafe { lib.get::<FnRetroGetMemorySize>(b"retro_get_memory_size\0").ok().map(|s| *s) };
        let fn_cheat_reset = unsafe { lib.get::<FnRetroCheatReset>(b"retro_cheat_reset\0").ok().map(|s| *s) };
        let fn_cheat_set = unsafe { lib.get::<FnRetroCheatSet>(b"retro_cheat_set\0").ok().map(|s| *s) };

        if unsafe { fn_api_version() } != RETRO_API_VERSION {
            return Err(anyhow!("Libretro API 版本不匹配"));
        }

        let mut sys_info = retro_system_info::default();
        unsafe { fn_get_system_info(&mut sys_info) };
        let core_name = if !sys_info.library_name.is_null() {
            unsafe { CStr::from_ptr(sys_info.library_name) }.to_string_lossy().to_string()
        } else {
            core_id.to_string()
        };

        unsafe {
            fn_set_environment(environment_cb);
            fn_set_video_refresh(video_refresh_cb);
            fn_set_audio_sample(audio_sample_cb);
            fn_set_audio_sample_batch(audio_sample_batch_cb);
            fn_set_input_poll(input_poll_cb);
            fn_set_input_state(input_state_cb);
            fn_init();
        }

        let (effective_path, rom_buffer) = if sys_info.need_fullpath {
            (rom_path.to_path_buf(), None)
        } else {
            let ext_lower = rom_path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if ext_lower == "zip" && !sys_info.block_extract {
                match extract_first_rom_from_zip(rom_path) {
                    Ok((inner, bytes)) => (rom_path.parent().unwrap_or_else(|| Path::new(".")).join(inner), Some(bytes)),
                    Err(_) => (rom_path.to_path_buf(), std::fs::read(rom_path).ok()),
                }
            } else {
                let meta = std::fs::metadata(rom_path)?;
                let buf = if meta.len() <= 256 * 1024 * 1024 { Some(std::fs::read(rom_path)?) } else { None };
                (rom_path.to_path_buf(), buf)
            }
        };

        let rom_path_c = CString::new(effective_path.to_string_lossy().as_bytes())?;
        let game_info = retro_game_info {
            path: rom_path_c.as_ptr(),
            data: rom_buffer.as_ref().map(|b| b.as_ptr() as *const c_void).unwrap_or(std::ptr::null()),
            size: rom_buffer.as_ref().map(|b| b.len()).unwrap_or(0),
            meta: std::ptr::null(),
        };

        if !unsafe { fn_load_game(&game_info) } {
            unsafe { fn_deinit() };
            return Err(anyhow!("核心 {} 无法加载游戏 {}", core_name, rom_path.display()));
        }

        if let Some(set_dev) = fn_set_controller_port_device {
            let ps1_two_port = matches!(core_id, "pcsx_rearmed" | "mednafen_psx");
            for port in 0..MAX_PLAYERS as c_uint {
                let dev = if ps1_two_port && port >= 2 {
                    RETRO_DEVICE_NONE
                } else {
                    RETRO_DEVICE_JOYPAD
                };
                unsafe { set_dev(port, dev) };
            }
        }

        let mut av_info = retro_system_av_info::default();
        unsafe { fn_get_system_av_info(&mut av_info) };
        unsafe {
            if !HOST_PTR.is_null() {
                (*HOST_PTR).av_info = av_info;
                if let Some(ref mut prod) = (*HOST_PTR).audio_producer {
                    prod.set_source_sample_rate(av_info.timing.sample_rate);
                }
            }
        }

        Ok(Self {
            _lib: lib,
            core_name,
            fn_deinit,
            fn_reset,
            fn_run,
            fn_serialize_size,
            fn_serialize,
            fn_unserialize,
            fn_get_memory_data,
            fn_get_memory_size,
            fn_cheat_reset,
            fn_cheat_set,
            fn_unload_game,
            game_loaded: true,
            _rom_buffer: rom_buffer,
        })
    }

    pub fn run_frame(&mut self, inputs: [u16; MAX_PLAYERS], rollback: bool) {
        unsafe {
            if !HOST_PTR.is_null() {
                (*HOST_PTR).inputs = inputs;
                (*HOST_PTR).in_rollback = rollback;
            }
            (self.fn_run)();
            if !HOST_PTR.is_null() {
                (*HOST_PTR).in_rollback = false;
                if (*HOST_PTR).av_info_dirty {
                    (*HOST_PTR).av_info_dirty = false;
                    let sr = (*HOST_PTR).av_info.timing.sample_rate;
                    if let Some(ref mut prod) = (*HOST_PTR).audio_producer {
                        prod.set_source_sample_rate(sr);
                    }
                }
            }
        }
    }

    pub fn reset(&mut self) {
        unsafe { (self.fn_reset)() };
    }

    pub fn fps(&self) -> f64 {
        let fps = unsafe { if HOST_PTR.is_null() { 60.0 } else { (*HOST_PTR).av_info.timing.fps } };
        if (20.0..=120.0).contains(&fps) { fps } else { 60.0 }
    }

    pub fn aspect_ratio(&self) -> f32 {
        unsafe {
            if HOST_PTR.is_null() { return 4.0 / 3.0; }
            let geo = (*HOST_PTR).av_info.geometry;
            let mut ar = if geo.aspect_ratio > 0.1 {
                geo.aspect_ratio
            } else if geo.base_height > 0 {
                geo.base_width as f32 / geo.base_height as f32
            } else {
                4.0 / 3.0
            };
            if matches!((*HOST_PTR).rotation, 1 | 3) && ar > 0.01 {
                ar = 1.0 / ar;
            }
            ar
        }
    }

    pub fn frame_buffer(&self) -> Option<&FrameBuffer> {
        unsafe { if HOST_PTR.is_null() { None } else { Some(&(*HOST_PTR).frame) } }
    }

    pub fn take_core_message(&self) -> Option<String> {
        unsafe { if HOST_PTR.is_null() { None } else { (*HOST_PTR).last_core_message.take() } }
    }

    pub fn serialize_size(&self) -> usize {
        unsafe { (self.fn_serialize_size)() }
    }

    pub fn serialize_state(&self) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        self.serialize_state_into(&mut buf)?;
        Ok(buf)
    }

    pub fn serialize_state_into(&self, buf: &mut Vec<u8>) -> Result<()> {
        let size = self.serialize_size();
        if size == 0 {
            return Err(anyhow!("serialize_size == 0"));
        }
        buf.resize(size, 0);
        if !unsafe { (self.fn_serialize)(buf.as_mut_ptr() as *mut c_void, size) } {
            return Err(anyhow!("retro_serialize failed"));
        }
        Ok(())
    }

    pub fn unserialize_state(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() || !unsafe { (self.fn_unserialize)(data.as_ptr() as *const c_void, data.len()) } {
            return Err(anyhow!("retro_unserialize failed"));
        }
        Ok(())
    }

    pub fn system_ram_crc32(&self) -> Option<u32> {
        let (get_data, get_size) = (self.fn_get_memory_data?, self.fn_get_memory_size?);
        let size = unsafe { get_size(RETRO_MEMORY_SYSTEM_RAM) };
        if size < 64 * 1024 {
            return None;
        }
        let ptr = unsafe { get_data(RETRO_MEMORY_SYSTEM_RAM) } as *const u8;
        if ptr.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, size) };
        Some(crc32fast::hash(slice))
    }

    pub fn apply_cheats(&mut self, active_codes: &[(usize, bool, String)]) {
        if let Some(reset) = self.fn_cheat_reset {
            unsafe { reset() };
        }
        if let Some(set) = self.fn_cheat_set {
            for (idx, enabled, code) in active_codes {
                if let Ok(cstr) = CString::new(code.as_str()) {
                    unsafe { set(*idx as c_uint, *enabled, cstr.as_ptr()) };
                }
            }
        }
    }
}

impl Drop for LibretroCore {
    fn drop(&mut self) {
        if self.game_loaded {
            unsafe { (self.fn_unload_game)() };
            self.game_loaded = false;
        }
        unsafe {
            (self.fn_deinit)();
            HOST_PTR = std::ptr::null_mut();
        }
        if let Ok(mut g) = ACTIVE_HOST.lock() {
            *g = None;
        }
    }
}

fn extract_first_rom_from_zip(zip_path: &Path) -> Result<(String, Vec<u8>)> {
    use std::io::Read;
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let ignored = ["txt", "nfo", "xml", "png", "jpg", "jpeg", "gif", "bmp", "srm", "md5", "url"];
    let mut chosen = None;
    for i in 0..archive.len() {
        let e = archive.by_index(i)?;
        if e.is_dir() || e.size() == 0 { continue; }
        let ext = Path::new(e.name()).extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if !ignored.contains(&ext.as_str()) {
            chosen = Some(i);
            break;
        }
    }
    let idx = chosen.ok_or_else(|| anyhow!("ZIP 内无有效 ROM"))?;
    let mut entry = archive.by_index(idx)?;
    let inner = Path::new(entry.name()).file_name().and_then(|s| s.to_str()).unwrap_or("game.rom").to_string();
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut bytes)?;
    Ok((inner, bytes))
}
