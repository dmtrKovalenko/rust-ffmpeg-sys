//! Calls into FFmpeg, so that the linker has to resolve the external codec libraries.
//! Without a reference to `libavcodec.a` a build with an incompatible x264 or x265 links fine.
#![cfg(feature = "avcodec")]

use std::ffi::CStr;

use ffmpeg_sys_fframes::*;

/// Opening an encoder calls the external library, finding it does not.
#[allow(dead_code)]
fn open_encoder(name: &CStr, pix_fmt: AVPixelFormat) {
    unsafe {
        let codec = avcodec_find_encoder_by_name(name.as_ptr());
        assert!(!codec.is_null(), "no encoder {name:?}");
        let mut context = avcodec_alloc_context3(codec);
        (*context).width = 128;
        (*context).height = 128;
        (*context).time_base = AVRational { num: 1, den: 25 };
        (*context).pix_fmt = pix_fmt;
        let result = avcodec_open2(context, codec, std::ptr::null_mut());
        avcodec_free_context(&mut context);
        assert_eq!(result, 0, "cannot open {name:?} with {pix_fmt:?}");
    }
}

#[test]
fn links_avcodec() {
    open_encoder(c"mpeg4", AVPixelFormat::AV_PIX_FMT_YUV420P);
}

#[cfg(feature = "build-lib-x264")]
#[test]
fn opens_x264() {
    open_encoder(c"libx264", AVPixelFormat::AV_PIX_FMT_YUV420P);
    open_encoder(c"libx264", AVPixelFormat::AV_PIX_FMT_YUV420P10LE);
}

#[cfg(feature = "build-lib-x265")]
#[test]
fn opens_x265() {
    open_encoder(c"libx265", AVPixelFormat::AV_PIX_FMT_YUV420P);
    open_encoder(c"libx265", AVPixelFormat::AV_PIX_FMT_YUV420P10LE);
    open_encoder(c"libx265", AVPixelFormat::AV_PIX_FMT_YUV420P12LE);
}

#[cfg(feature = "build-vulkan")]
#[test]
fn has_vulkan_encoders() {
    for name in [c"h264_vulkan", c"hevc_vulkan"] {
        let codec = unsafe { avcodec_find_encoder_by_name(name.as_ptr()) };
        assert!(!codec.is_null(), "no encoder {name:?}");
    }
}
