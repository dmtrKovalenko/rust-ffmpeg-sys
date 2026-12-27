//! Calls into FFmpeg, so that the linker has to resolve the external codec libraries.
//! Without a reference to `libavcodec.a` a build with an incompatible x264 or x265 links fine.
#![cfg(feature = "avcodec")]

use ffmpeg_sys_fframes::avcodec_find_encoder_by_name;

fn has_encoder(name: &std::ffi::CStr) -> bool {
    unsafe { !avcodec_find_encoder_by_name(name.as_ptr()).is_null() }
}

#[test]
fn links_avcodec() {
    assert!(has_encoder(c"mpeg4"));
}

#[cfg(feature = "build-lib-x264")]
#[test]
fn links_x264() {
    assert!(has_encoder(c"libx264"));
}

#[cfg(feature = "build-lib-x265")]
#[test]
fn links_x265() {
    assert!(has_encoder(c"libx265"));
}

#[cfg(feature = "build-vulkan")]
#[test]
fn has_vulkan_encoders() {
    assert!(has_encoder(c"h264_vulkan"));
    assert!(has_encoder(c"hevc_vulkan"));
}
