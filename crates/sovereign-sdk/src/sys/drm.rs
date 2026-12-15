// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Raw DRM/KMS ioctls (`/dev/dri/card*`), uapi layouts from
//! `include/uapi/drm/drm.h` and `drm_mode.h`.
//!
//! Each function builds the exact `struct drm_*` argument, issues one
//! `_IOWR('d', nr, size)` ioctl and decodes the reply. Arrays the kernel
//! fills (`GETRESOURCES`, `GETCONNECTOR`) or reads (`SETCRTC`, `DIRTYFB`)
//! are Rust `Vec`s/slices owned by the function for the whole call; their
//! pointers and element counts go into the argument together, and the
//! kernel writes at most `count` elements (Linux and Aetherion both copy an
//! array only if it fits whole: the two-call protocol).

use std::io;
use std::os::fd::BorrowedFd;

use rustix::ioctl::{NoArg, Opcode, Updater, ioctl, opcode};

/// `struct drm_mode_modeinfo` (68 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModeInfo {
    pub clock: u32,
    pub hdisplay: u16,
    pub hsync_start: u16,
    pub hsync_end: u16,
    pub htotal: u16,
    pub hskew: u16,
    pub vdisplay: u16,
    pub vsync_start: u16,
    pub vsync_end: u16,
    pub vtotal: u16,
    pub vscan: u16,
    pub vrefresh: u32,
    pub flags: u32,
    pub kind: u32,
    pub name: [u8; 32],
}

/// `struct drm_version` (64 bytes).
#[repr(C)]
struct Version {
    major: i32,
    minor: i32,
    patch: i32,
    name_len: usize,
    name: *mut u8,
    date_len: usize,
    date: *mut u8,
    desc_len: usize,
    desc: *mut u8,
}

/// `struct drm_get_cap`.
#[repr(C)]
#[derive(Default)]
struct GetCap {
    capability: u64,
    value: u64,
}

/// `struct drm_mode_card_res`.
#[repr(C)]
#[derive(Default)]
struct CardRes {
    fb_ptr: u64,
    crtc_ptr: u64,
    connector_ptr: u64,
    encoder_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

/// `struct drm_mode_crtc`.
#[repr(C)]
#[derive(Default)]
struct ModeCrtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: ModeInfo,
}

/// `struct drm_mode_get_encoder`.
#[repr(C)]
#[derive(Default)]
struct GetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

/// `struct drm_mode_get_connector`.
#[repr(C)]
#[derive(Default)]
struct GetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

/// `struct drm_mode_create_dumb`.
#[repr(C)]
#[derive(Default)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

/// `struct drm_mode_map_dumb`.
#[repr(C)]
#[derive(Default)]
struct MapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

/// `struct drm_mode_destroy_dumb`.
#[repr(C)]
#[derive(Default)]
struct DestroyDumb {
    handle: u32,
}

/// `struct drm_mode_fb_cmd2`.
#[repr(C)]
#[derive(Default)]
struct FbCmd2 {
    fb_id: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    flags: u32,
    handles: [u32; 4],
    pitches: [u32; 4],
    offsets: [u32; 4],
    modifier: [u64; 4],
}

/// `struct drm_mode_fb_dirty_cmd`.
#[repr(C)]
#[derive(Default)]
struct FbDirty {
    fb_id: u32,
    flags: u32,
    color: u32,
    num_clips: u32,
    clips_ptr: u64,
}

/// `struct drm_clip_rect`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClipRect {
    pub x1: u16,
    pub y1: u16,
    pub x2: u16,
    pub y2: u16,
}

/// `struct drm_mode_crtc_page_flip`.
#[repr(C)]
#[derive(Default)]
struct PageFlip {
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

// The kernel checks the size encoded in every opcode against its layout.
const _: () = {
    use std::mem::size_of;
    assert!(size_of::<ModeInfo>() == 68);
    assert!(size_of::<Version>() == 64);
    assert!(size_of::<GetCap>() == 16);
    assert!(size_of::<CardRes>() == 64);
    assert!(size_of::<ModeCrtc>() == 104);
    assert!(size_of::<GetEncoder>() == 20);
    assert!(size_of::<GetConnector>() == 80);
    assert!(size_of::<CreateDumb>() == 32);
    assert!(size_of::<MapDumb>() == 16);
    assert!(size_of::<DestroyDumb>() == 4);
    assert!(size_of::<FbCmd2>() == 104);
    assert!(size_of::<FbDirty>() == 24);
    assert!(size_of::<ClipRect>() == 8);
    assert!(size_of::<PageFlip>() == 24);
};

const fn rw<T>(nr: u8) -> Opcode {
    opcode::read_write::<T>(b'd', nr)
}

const VERSION: Opcode = rw::<Version>(0x00);
const GET_CAP: Opcode = rw::<GetCap>(0x0c);
const SET_MASTER: Opcode = opcode::none(b'd', 0x1e);
const DROP_MASTER: Opcode = opcode::none(b'd', 0x1f);
const GETRESOURCES: Opcode = rw::<CardRes>(0xa0);
const SETCRTC: Opcode = rw::<ModeCrtc>(0xa2);
const GETENCODER: Opcode = rw::<GetEncoder>(0xa6);
const GETCONNECTOR: Opcode = rw::<GetConnector>(0xa7);
const RMFB: Opcode = rw::<u32>(0xaf);
const PAGE_FLIP: Opcode = rw::<PageFlip>(0xb0);
const DIRTYFB: Opcode = rw::<FbDirty>(0xb1);
const CREATE_DUMB: Opcode = rw::<CreateDumb>(0xb2);
const MAP_DUMB: Opcode = rw::<MapDumb>(0xb3);
const DESTROY_DUMB: Opcode = rw::<DestroyDumb>(0xb4);
const ADDFB2: Opcode = rw::<FbCmd2>(0xb8);

/// Most clip rectangles one `DIRTYFB` may carry (Aetherion's limit).
pub(crate) const MAX_CLIPS: usize = 256;

fn err(e: rustix::io::Errno) -> io::Error {
    io::Error::from(e)
}

/// Driver name and description (`DRM_IOCTL_VERSION`).
pub(crate) fn version(fd: BorrowedFd<'_>) -> io::Result<(i32, i32, String, String)> {
    let mut name = [0u8; 64];
    let mut date = [0u8; 64];
    let mut desc = [0u8; 128];
    let mut v = Version {
        major: 0,
        minor: 0,
        patch: 0,
        name_len: name.len(),
        name: name.as_mut_ptr(),
        date_len: date.len(),
        date: date.as_mut_ptr(),
        desc_len: desc.len(),
        desc: desc.as_mut_ptr(),
    };
    // SAFETY: VERSION's argument is a `struct drm_version` (`Version`, size
    // checked above). Its three pointers point into `name`, `date` and
    // `desc`, which live until the end of this function, and each length is
    // that buffer's size: the kernel writes at most `*_len` bytes to each.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<VERSION, Version>::new(&mut v)) };
    r.map_err(err)?;
    let text = |b: &[u8], len: usize| {
        let b = &b[..len.min(b.len())];
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    Ok((v.major, v.minor, text(&name, v.name_len), text(&desc, v.desc_len)))
}

/// `DRM_IOCTL_GET_CAP`.
pub(crate) fn get_cap(fd: BorrowedFd<'_>, capability: u64) -> io::Result<u64> {
    let mut c = GetCap { capability, value: 0 };
    // SAFETY: GET_CAP's argument is a `struct drm_get_cap` (`GetCap`): two
    // integers, no pointers; `c` is a live exclusive borrow.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<GET_CAP, GetCap>::new(&mut c)) };
    r.map_err(err)?;
    Ok(c.value)
}

/// `DRM_IOCTL_SET_MASTER` (`on`) / `DRM_IOCTL_DROP_MASTER`.
pub(crate) fn set_master(fd: BorrowedFd<'_>, on: bool) -> io::Result<()> {
    // SAFETY: SET_MASTER and DROP_MASTER are `_IO` ioctls: they take no
    // argument, and `NoArg` passes none.
    #[allow(unsafe_code)]
    let r = unsafe { if on { ioctl(fd, NoArg::<SET_MASTER>::new()) } else { ioctl(fd, NoArg::<DROP_MASTER>::new()) } };
    r.map_err(err)
}

/// Object ids of the card (`MODE_GETRESOURCES`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Resources {
    pub crtcs: Vec<u32>,
    pub connectors: Vec<u32>,
    pub encoders: Vec<u32>,
    pub min: (u32, u32),
    pub max: (u32, u32),
}

/// `DRM_IOCTL_MODE_GETRESOURCES`: ask for the counts, then for the arrays
/// (retried if the counts grew in between, as libdrm does).
pub(crate) fn resources(fd: BorrowedFd<'_>) -> io::Result<Resources> {
    for _ in 0..8 {
        let mut r = CardRes::default();
        // SAFETY: GETRESOURCES's argument is a `struct drm_mode_card_res`
        // (`CardRes`). All four array pointers are 0 with counts 0, so the
        // kernel only writes the counts and limits into `r`.
        #[allow(unsafe_code)]
        let res = unsafe { ioctl(fd, Updater::<GETRESOURCES, CardRes>::new(&mut r)) };
        res.map_err(err)?;
        let counts = (r.count_fbs, r.count_crtcs, r.count_connectors, r.count_encoders);
        let mut fbs = vec![0u32; r.count_fbs as usize];
        let mut crtcs = vec![0u32; r.count_crtcs as usize];
        let mut connectors = vec![0u32; r.count_connectors as usize];
        let mut encoders = vec![0u32; r.count_encoders as usize];
        let mut q = CardRes {
            fb_ptr: fbs.as_mut_ptr() as u64,
            crtc_ptr: crtcs.as_mut_ptr() as u64,
            connector_ptr: connectors.as_mut_ptr() as u64,
            encoder_ptr: encoders.as_mut_ptr() as u64,
            count_fbs: fbs.len() as u32,
            count_crtcs: crtcs.len() as u32,
            count_connectors: connectors.len() as u32,
            count_encoders: encoders.len() as u32,
            ..CardRes::default()
        };
        // SAFETY: as above; each array pointer points to a `Vec<u32>` of
        // exactly the count passed with it, alive until the end of this loop
        // iteration, and the kernel writes at most `count` ids to each
        // (nothing if the array no longer fits).
        #[allow(unsafe_code)]
        let res = unsafe { ioctl(fd, Updater::<GETRESOURCES, CardRes>::new(&mut q)) };
        res.map_err(err)?;
        if (q.count_fbs, q.count_crtcs, q.count_connectors, q.count_encoders) == counts {
            return Ok(Resources {
                crtcs,
                connectors,
                encoders,
                min: (q.min_width, q.min_height),
                max: (q.max_width, q.max_height),
            });
        }
    }
    Err(io::Error::other("DRM resources kept changing"))
}

/// A connector (`MODE_GETCONNECTOR`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Connector {
    pub id: u32,
    pub kind: u32,
    pub kind_id: u32,
    pub connection: u32,
    pub encoder: u32,
    pub encoders: Vec<u32>,
    pub modes: Vec<ModeInfo>,
    pub mm: (u32, u32),
}

/// `DRM_IOCTL_MODE_GETCONNECTOR` (two calls; properties are not read).
pub(crate) fn connector(fd: BorrowedFd<'_>, id: u32) -> io::Result<Connector> {
    for _ in 0..8 {
        let mut c = GetConnector { connector_id: id, ..GetConnector::default() };
        // SAFETY: GETCONNECTOR's argument is a `struct drm_mode_get_connector`
        // (`GetConnector`). Every array pointer is 0 with count 0, so the
        // kernel only writes counts and scalar fields into `c`.
        #[allow(unsafe_code)]
        let res = unsafe { ioctl(fd, Updater::<GETCONNECTOR, GetConnector>::new(&mut c)) };
        res.map_err(err)?;
        let (n_modes, n_enc) = (c.count_modes, c.count_encoders);
        let mut modes = vec![ModeInfo::default(); n_modes as usize];
        let mut encoders = vec![0u32; n_enc as usize];
        let mut q = GetConnector {
            encoders_ptr: encoders.as_mut_ptr() as u64,
            modes_ptr: modes.as_mut_ptr() as u64,
            count_modes: n_modes,
            count_encoders: n_enc,
            connector_id: id,
            ..GetConnector::default()
        };
        // SAFETY: as above; `modes_ptr` points to `count_modes` `ModeInfo`s
        // (68-byte `struct drm_mode_modeinfo`, layout checked) and
        // `encoders_ptr` to `count_encoders` `u32`s, both `Vec`s alive until
        // the end of this iteration. Properties stay 0/0. The kernel writes
        // at most the counts passed.
        #[allow(unsafe_code)]
        let res = unsafe { ioctl(fd, Updater::<GETCONNECTOR, GetConnector>::new(&mut q)) };
        res.map_err(err)?;
        if q.count_modes == n_modes && q.count_encoders == n_enc {
            return Ok(Connector {
                id,
                kind: q.connector_type,
                kind_id: q.connector_type_id,
                connection: q.connection,
                encoder: q.encoder_id,
                encoders,
                modes,
                mm: (q.mm_width, q.mm_height),
            });
        }
    }
    Err(io::Error::other("DRM connector kept changing"))
}

/// `DRM_IOCTL_MODE_GETENCODER`: (crtc id, possible crtcs bit mask).
pub(crate) fn encoder(fd: BorrowedFd<'_>, id: u32) -> io::Result<(u32, u32)> {
    let mut e = GetEncoder { encoder_id: id, ..GetEncoder::default() };
    // SAFETY: GETENCODER's argument is a `struct drm_mode_get_encoder`
    // (`GetEncoder`): integers only.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<GETENCODER, GetEncoder>::new(&mut e)) };
    r.map_err(err)?;
    Ok((e.crtc_id, e.possible_crtcs))
}

/// `DRM_IOCTL_MODE_SETCRTC`: show `fb` at (`x`, `y`) on `crtc` driving
/// `connectors` in `mode`.
pub(crate) fn set_crtc(
    fd: BorrowedFd<'_>,
    crtc: u32,
    fb: u32,
    pos: (u32, u32),
    connectors: &[u32],
    mode: &ModeInfo,
) -> io::Result<()> {
    let count = u32::try_from(connectors.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut c = ModeCrtc {
        set_connectors_ptr: connectors.as_ptr() as u64,
        count_connectors: count,
        crtc_id: crtc,
        fb_id: fb,
        x: pos.0,
        y: pos.1,
        gamma_size: 0,
        mode_valid: 1,
        mode: *mode,
    };
    // SAFETY: SETCRTC's argument is a `struct drm_mode_crtc` (`ModeCrtc`).
    // `set_connectors_ptr` points to `connectors`, borrowed for this whole
    // call, with its exact length as `count_connectors`; the kernel only
    // reads that array.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<SETCRTC, ModeCrtc>::new(&mut c)) };
    r.map_err(err)
}

/// `DRM_IOCTL_MODE_CREATE_DUMB`: (handle, pitch, size).
pub(crate) fn create_dumb(fd: BorrowedFd<'_>, width: u32, height: u32, bpp: u32) -> io::Result<(u32, u32, u64)> {
    let mut d = CreateDumb { height, width, bpp, ..CreateDumb::default() };
    // SAFETY: CREATE_DUMB's argument is a `struct drm_mode_create_dumb`
    // (`CreateDumb`): integers only.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<CREATE_DUMB, CreateDumb>::new(&mut d)) };
    r.map_err(err)?;
    Ok((d.handle, d.pitch, d.size))
}

/// `DRM_IOCTL_MODE_MAP_DUMB`: the `mmap` offset of a dumb buffer.
pub(crate) fn map_dumb(fd: BorrowedFd<'_>, handle: u32) -> io::Result<u64> {
    let mut m = MapDumb { handle, ..MapDumb::default() };
    // SAFETY: MAP_DUMB's argument is a `struct drm_mode_map_dumb`
    // (`MapDumb`): integers only.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<MAP_DUMB, MapDumb>::new(&mut m)) };
    r.map_err(err)?;
    Ok(m.offset)
}

/// `DRM_IOCTL_MODE_DESTROY_DUMB`.
pub(crate) fn destroy_dumb(fd: BorrowedFd<'_>, handle: u32) -> io::Result<()> {
    let mut d = DestroyDumb { handle };
    // SAFETY: DESTROY_DUMB's argument is a `struct drm_mode_destroy_dumb`
    // (`DestroyDumb`): one integer. Destroying a handle never invalidates an
    // existing mapping: the buffer lives until its last mapping is gone.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<DESTROY_DUMB, DestroyDumb>::new(&mut d)) };
    r.map_err(err)
}

/// `DRM_IOCTL_MODE_ADDFB2` (one plane, no modifier): the framebuffer id.
pub(crate) fn add_fb2(fd: BorrowedFd<'_>, size: (u32, u32), fourcc: u32, handle: u32, pitch: u32) -> io::Result<u32> {
    let mut f = FbCmd2 {
        width: size.0,
        height: size.1,
        pixel_format: fourcc,
        handles: [handle, 0, 0, 0],
        pitches: [pitch, 0, 0, 0],
        ..FbCmd2::default()
    };
    // SAFETY: ADDFB2's argument is a `struct drm_mode_fb_cmd2` (`FbCmd2`):
    // integers and integer arrays only.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<ADDFB2, FbCmd2>::new(&mut f)) };
    r.map_err(err)?;
    Ok(f.fb_id)
}

/// `DRM_IOCTL_MODE_RMFB`.
pub(crate) fn rm_fb(fd: BorrowedFd<'_>, fb: u32) -> io::Result<()> {
    let mut id = fb;
    // SAFETY: RMFB's argument is an `unsigned int` framebuffer id.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<RMFB, u32>::new(&mut id)) };
    r.map_err(err)
}

/// `DRM_IOCTL_MODE_DIRTYFB` with at most [`MAX_CLIPS`] rectangles.
pub(crate) fn dirty_fb(fd: BorrowedFd<'_>, fb: u32, clips: &[ClipRect]) -> io::Result<()> {
    if clips.len() > MAX_CLIPS {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut d =
        FbDirty { fb_id: fb, num_clips: clips.len() as u32, clips_ptr: clips.as_ptr() as u64, ..FbDirty::default() };
    // SAFETY: DIRTYFB's argument is a `struct drm_mode_fb_dirty_cmd`
    // (`FbDirty`). `clips_ptr` points to `clips`, borrowed for the whole call,
    // with its exact length as `num_clips`; `ClipRect` is
    // `struct drm_clip_rect` (8 bytes, checked). The kernel only reads it.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<DIRTYFB, FbDirty>::new(&mut d)) };
    r.map_err(err)
}

/// `DRM_IOCTL_MODE_PAGE_FLIP` with `DRM_MODE_PAGE_FLIP_EVENT`.
pub(crate) fn page_flip(fd: BorrowedFd<'_>, crtc: u32, fb: u32, user_data: u64) -> io::Result<()> {
    const FLIP_EVENT: u32 = 1;
    let mut p = PageFlip { crtc_id: crtc, fb_id: fb, flags: FLIP_EVENT, reserved: 0, user_data };
    // SAFETY: PAGE_FLIP's argument is a `struct drm_mode_crtc_page_flip`
    // (`PageFlip`): integers only; `user_data` is an opaque cookie the kernel
    // copies into the completion event and never dereferences.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<PAGE_FLIP, PageFlip>::new(&mut p)) };
    r.map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_match_the_uapi() {
        // _IOWR('d', nr, size) = 0xc0000000 | size << 16 | 'd' << 8 | nr.
        assert_eq!(VERSION as u64, 0xc040_6400);
        assert_eq!(GET_CAP as u64, 0xc010_640c);
        assert_eq!(SET_MASTER as u64, 0x641e);
        assert_eq!(GETRESOURCES as u64, 0xc040_64a0);
        assert_eq!(SETCRTC as u64, 0xc068_64a2);
        assert_eq!(GETCONNECTOR as u64, 0xc050_64a7);
        assert_eq!(RMFB as u64, 0xc004_64af);
        assert_eq!(PAGE_FLIP as u64, 0xc018_64b0);
        assert_eq!(DIRTYFB as u64, 0xc018_64b1);
        assert_eq!(CREATE_DUMB as u64, 0xc020_64b2);
        assert_eq!(MAP_DUMB as u64, 0xc010_64b3);
        assert_eq!(DESTROY_DUMB as u64, 0xc004_64b4);
        assert_eq!(ADDFB2 as u64, 0xc068_64b8);
    }
}
