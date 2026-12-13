#![cfg(windows)]

mod obs;

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use lantern::{Error, Receiver};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::core::Interface;

const SENDER: &CStr = c"sender";
const DEFAULT_SENDER: &CStr = c"Amayadori";
const RETRY_SECONDS: f32 = 1.;
const LATE_REPORT_SECONDS: f32 = 60.;

static MODULE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

#[unsafe(no_mangle)]
pub extern "C" fn obs_module_set_pointer(module: *mut c_void) {
    MODULE.store(module, Ordering::Release);
}

#[unsafe(no_mangle)]
pub extern "C" fn obs_current_module() -> *mut c_void {
    MODULE.load(Ordering::Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn obs_module_ver() -> u32 {
    obs::api_version(33, 0, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn obs_module_load() -> bool {
    let info = obs::SourceInfo {
        id: c"lantern_source".as_ptr(),
        kind: obs::SOURCE_TYPE_INPUT,
        output_flags: obs::SOURCE_VIDEO | obs::SOURCE_SRGB,
        get_name: Some(name),
        create: Some(create),
        destroy: Some(destroy),
        get_width: Some(width),
        get_height: Some(height),
        get_defaults: Some(defaults),
        get_properties: Some(properties),
        update: Some(update),
        activate: None,
        deactivate: None,
        show: None,
        hide: None,
        video_tick: Some(tick),
        video_render: Some(render),
    };
    unsafe { obs::obs_register_source_s(&info, size_of::<obs::SourceInfo>()) };
    true
}

struct Shown {
    sender: String,
    receiver: Option<Receiver>,
    texture: *mut obs::Texture,
    size: (u32, u32),
    retry_in: f32,
    complaint: Option<String>,
    report_in: f32,
    late_reported: u64,
}

impl Shown {
    fn refresh(&mut self) {
        if self.receiver.is_none() {
            if self.retry_in > 0. {
                return;
            }
            self.retry_in = RETRY_SECONDS;
            let Some(device) = device() else {
                return;
            };
            match Receiver::open(&self.sender, &device) {
                Ok(receiver) => {
                    self.receiver = Some(receiver);
                    self.late_reported = 0;
                    self.complaint = None;
                }
                Err(error) => {
                    self.complain(&error);
                    return;
                }
            }
        }
        let Some(receiver) = &mut self.receiver else {
            return;
        };
        let newest = receiver
            .frame()
            .map(|frame| frame.map(|frame| (frame.texture.clone(), frame.width, frame.height)));
        match newest {
            Ok(Some((frame, width, height))) => {
                if self.size != (width, height) || self.texture.is_null() {
                    self.release();
                    self.texture = unsafe {
                        obs::gs_texture_create(width, height, obs::GS_RGBA, 1, ptr::null(), 0)
                    };
                    self.size = (width, height);
                }
                if let Err(error) = copy(&frame, self.texture) {
                    self.complain(&Error::Windows(error));
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.receiver = None;
                self.release();
                self.complain(&error);
            }
        }
    }

    fn report_late(&mut self) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let late = receiver.late() - self.late_reported;
        if late == 0 {
            return;
        }
        self.late_reported += late;
        let report = format!(
            "Lantern source '{}': {late} times in the last minute no new frame was finished in time",
            self.sender
        );
        if let Ok(text) = CString::new(report) {
            unsafe { obs::blog(obs::LOG_INFO, c"%s".as_ptr(), text.as_ptr()) };
        }
    }

    fn release(&mut self) {
        if !self.texture.is_null() {
            unsafe { obs::gs_texture_destroy(self.texture) };
            self.texture = ptr::null_mut();
        }
        self.size = (0, 0);
    }

    fn complain(&mut self, error: &Error) {
        if matches!(error, Error::NotFound) {
            return;
        }
        let complaint = format!("Lantern source '{}': {error}", self.sender);
        if self.complaint.as_ref() != Some(&complaint) {
            if let Ok(text) = CString::new(complaint.as_str()) {
                unsafe { obs::blog(obs::LOG_WARNING, c"%s".as_ptr(), text.as_ptr()) };
            }
            self.complaint = Some(complaint);
        }
    }
}

fn device() -> Option<ID3D11Device> {
    let raw = unsafe { obs::gs_get_device_obj() };
    unsafe { ID3D11Device::from_raw_borrowed(&raw) }.cloned()
}

fn copy(source: &ID3D11Texture2D, destination: *mut obs::Texture) -> windows::core::Result<()> {
    let device = device().ok_or(windows::core::Error::empty())?;
    let raw = unsafe { obs::gs_texture_get_obj(destination) };
    let destination =
        unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }.ok_or(windows::core::Error::empty())?;
    let context = unsafe { device.GetImmediateContext() }?;
    unsafe { context.CopyResource(destination, source) };
    Ok(())
}

fn sender_of(settings: *mut obs::Data) -> String {
    let value = unsafe { obs::obs_data_get_string(settings, SENDER.as_ptr()) };
    if value.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

unsafe extern "C" fn name(_: *mut c_void) -> *const c_char {
    c"Lantern".as_ptr()
}

unsafe extern "C" fn create(settings: *mut obs::Data, _: *mut obs::Source) -> *mut c_void {
    Box::into_raw(Box::new(Shown {
        sender: sender_of(settings),
        receiver: None,
        texture: ptr::null_mut(),
        size: (0, 0),
        retry_in: 0.,
        complaint: None,
        report_in: LATE_REPORT_SECONDS,
        late_reported: 0,
    }))
    .cast()
}

unsafe extern "C" fn destroy(data: *mut c_void) {
    let mut shown = unsafe { Box::from_raw(data.cast::<Shown>()) };
    unsafe { obs::obs_enter_graphics() };
    shown.release();
    shown.receiver = None;
    unsafe { obs::obs_leave_graphics() };
}

unsafe extern "C" fn width(data: *mut c_void) -> u32 {
    unsafe { &*data.cast::<Shown>() }.size.0
}

unsafe extern "C" fn height(data: *mut c_void) -> u32 {
    unsafe { &*data.cast::<Shown>() }.size.1
}

unsafe extern "C" fn defaults(settings: *mut obs::Data) {
    unsafe { obs::obs_data_set_default_string(settings, SENDER.as_ptr(), DEFAULT_SENDER.as_ptr()) };
}

unsafe extern "C" fn properties(_: *mut c_void) -> *mut obs::Properties {
    unsafe {
        let properties = obs::obs_properties_create();
        let list = obs::obs_properties_add_list(
            properties,
            SENDER.as_ptr(),
            c"Sender".as_ptr(),
            obs::COMBO_TYPE_EDITABLE,
            obs::COMBO_FORMAT_STRING,
        );
        for sender in lantern::senders().unwrap_or_default() {
            if let Ok(sender) = CString::new(sender) {
                obs::obs_property_list_add_string(list, sender.as_ptr(), sender.as_ptr());
            }
        }
        properties
    }
}

unsafe extern "C" fn update(data: *mut c_void, settings: *mut obs::Data) {
    let shown = unsafe { &mut *data.cast::<Shown>() };
    let sender = sender_of(settings);
    if sender != shown.sender {
        shown.sender = sender;
        shown.receiver = None;
        shown.retry_in = 0.;
        shown.complaint = None;
    }
}

unsafe extern "C" fn tick(data: *mut c_void, seconds: f32) {
    let shown = unsafe { &mut *data.cast::<Shown>() };
    shown.retry_in -= seconds;
    shown.report_in -= seconds;
    if shown.report_in <= 0. {
        shown.report_in = LATE_REPORT_SECONDS;
        shown.report_late();
    }
}

unsafe extern "C" fn render(data: *mut c_void, effect: *mut obs::Effect) {
    let shown = unsafe { &mut *data.cast::<Shown>() };
    shown.refresh();
    if shown.texture.is_null() {
        return;
    }
    let (width, height) = shown.size;
    unsafe {
        let previous = obs::gs_framebuffer_srgb_enabled();
        obs::gs_enable_framebuffer_srgb(true);
        obs::gs_blend_state_push();
        obs::gs_blend_function(obs::GS_BLEND_ONE, obs::GS_BLEND_INVSRCALPHA);
        let image = obs::gs_effect_get_param_by_name(effect, c"image".as_ptr());
        obs::gs_effect_set_texture_srgb(image, shown.texture);
        obs::gs_draw_sprite(shown.texture, 0, width, height);
        obs::gs_blend_state_pop();
        obs::gs_enable_framebuffer_srgb(previous);
    }
}
