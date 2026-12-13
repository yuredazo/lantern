use std::ffi::{c_char, c_void};

// These follow libobs 33.0.3 (libobs/obs-source.h, graphics/graphics.h, obs-data.h,
// obs-properties.h, util/base.h); check them against the headers when moving to a newer OBS.

#[repr(C)]
pub(crate) struct Data {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct Source {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct Properties {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct Property {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct Effect {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct EffectParam {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct Texture {
    _private: [u8; 0],
}

pub(crate) const SOURCE_TYPE_INPUT: u32 = 0;
pub(crate) const SOURCE_VIDEO: u32 = 1 << 0;
pub(crate) const SOURCE_SRGB: u32 = 1 << 15;
pub(crate) const COMBO_TYPE_EDITABLE: i32 = 1;
pub(crate) const COMBO_FORMAT_STRING: i32 = 3;
pub(crate) const GS_RGBA: i32 = 3;
pub(crate) const GS_BLEND_ONE: i32 = 1;
pub(crate) const GS_BLEND_INVSRCALPHA: i32 = 5;
pub(crate) const LOG_WARNING: i32 = 200;
pub(crate) const LOG_INFO: i32 = 300;

pub(crate) const fn api_version(major: u32, minor: u32, patch: u32) -> u32 {
    (major << 24) | (minor << 16) | patch
}

// The leading fields of obs_source_info; obs_register_source_s takes the size, so OBS
// treats every field after video_render as unset.
#[repr(C)]
pub(crate) struct SourceInfo {
    pub(crate) id: *const c_char,
    pub(crate) kind: u32,
    pub(crate) output_flags: u32,
    pub(crate) get_name: Option<unsafe extern "C" fn(*mut c_void) -> *const c_char>,
    pub(crate) create: Option<unsafe extern "C" fn(*mut Data, *mut Source) -> *mut c_void>,
    pub(crate) destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) get_width: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub(crate) get_height: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub(crate) get_defaults: Option<unsafe extern "C" fn(*mut Data)>,
    pub(crate) get_properties: Option<unsafe extern "C" fn(*mut c_void) -> *mut Properties>,
    pub(crate) update: Option<unsafe extern "C" fn(*mut c_void, *mut Data)>,
    pub(crate) activate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) deactivate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) show: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) hide: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) video_tick: Option<unsafe extern "C" fn(*mut c_void, f32)>,
    pub(crate) video_render: Option<unsafe extern "C" fn(*mut c_void, *mut Effect)>,
}

#[link(name = "obs", kind = "raw-dylib")]
unsafe extern "C" {
    pub(crate) fn obs_register_source_s(info: *const SourceInfo, size: usize);
    pub(crate) fn blog(level: i32, format: *const c_char, ...);
    pub(crate) fn obs_enter_graphics();
    pub(crate) fn obs_leave_graphics();

    pub(crate) fn obs_data_get_string(data: *mut Data, name: *const c_char) -> *const c_char;
    pub(crate) fn obs_data_set_default_string(
        data: *mut Data,
        name: *const c_char,
        value: *const c_char,
    );
    pub(crate) fn obs_properties_create() -> *mut Properties;
    pub(crate) fn obs_properties_add_list(
        properties: *mut Properties,
        name: *const c_char,
        description: *const c_char,
        kind: i32,
        format: i32,
    ) -> *mut Property;
    pub(crate) fn obs_property_list_add_string(
        property: *mut Property,
        name: *const c_char,
        value: *const c_char,
    ) -> usize;

    pub(crate) fn gs_get_device_obj() -> *mut c_void;
    pub(crate) fn gs_texture_create(
        width: u32,
        height: u32,
        format: i32,
        levels: u32,
        data: *const *const u8,
        flags: u32,
    ) -> *mut Texture;
    pub(crate) fn gs_texture_destroy(texture: *mut Texture);
    pub(crate) fn gs_texture_get_obj(texture: *mut Texture) -> *mut c_void;
    pub(crate) fn gs_effect_get_param_by_name(
        effect: *const Effect,
        name: *const c_char,
    ) -> *mut EffectParam;
    pub(crate) fn gs_effect_set_texture_srgb(param: *mut EffectParam, texture: *mut Texture);
    pub(crate) fn gs_draw_sprite(texture: *mut Texture, flip: u32, width: u32, height: u32);
    pub(crate) fn gs_blend_state_push();
    pub(crate) fn gs_blend_state_pop();
    pub(crate) fn gs_blend_function(source: i32, destination: i32);
    pub(crate) fn gs_framebuffer_srgb_enabled() -> bool;
    pub(crate) fn gs_enable_framebuffer_srgb(enable: bool);
}
