//! macOS 15+ screen frame capture via `ScreenCaptureKit` (`SCShareableContent` +
//! `SCScreenshotManager`).
//!
//! Performance & image-quality invariants:
//! - Caches `SCShareableContent` keyed by active display IDs & physical sizes
//!   so repeated captures skip the 30–80ms XPC enumeration round-trip.
//! - Extracts native 32-bit BGRA8 pixels directly from `CGImage`'s
//!   `CGDataProvider` and swizzles to tightly packed RGBA8 in a single pass
//!   (parallelized across row chunks for buffers >= 4 MiB; zero colorspace
//!   redraw, zero intermediate duplicate buffer), falling back cleanly to a
//!   `CGBitmapContext` render for exotic pixel formats (e.g. 10-bit/HDR).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use apus_core::coords::{DisplayInfo, LogicalRect, PhysicalRect, PhysicalSize};
use apus_core::image::{RgbaImageData, swap_red_blue_in_place};
use apus_core::settings::CaptureColorProfile;
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGDirectDisplayID,
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsMain, CGDisplayMode,
    CGGetActiveDisplayList, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    kCGColorSpaceDisplayP3, kCGColorSpaceSRGB,
};
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCRunningApplication, SCScreenshotManager,
    SCShareableContent, SCStreamConfiguration, SCWindow,
};

use crate::error::PlatformError;
use crate::macos::stream::MacRegionStream;
use crate::traits::{CapturedFrame, RegionFrameStream, ScreenCapturer};

const MAX_DISPLAYS: u32 = 16;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const PARALLEL_SWIZZLE_THRESHOLD_BYTES: usize = 4 * 1024 * 1024;

type DisplaySignature = Vec<(CGDirectDisplayID, u32, u32)>;

/// Wrapper allowing retained `SCShareableContent` to live inside a `Mutex`
/// across capture background threads.
struct CachedShareableContent {
    signature: DisplaySignature,
    content: Retained<SCShareableContent>,
}

// SAFETY: `SCShareableContent` is an immutable snapshot returned by
// ScreenCaptureKit's background completion handler; we only access its
// read-only `displays()` array while holding `MacScreenCapturer::cache`.
unsafe impl Send for CachedShareableContent {}

/// Returns the cached macOS Display P3 ICC profile bytes (`CGColorSpaceCopyICCData`).
pub(crate) fn display_p3_icc_profile() -> Option<&'static [u8]> {
    static ICC: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    ICC.get_or_init(|| {
        // SAFETY: `kCGColorSpaceDisplayP3` is an immutable CoreGraphics global string constant.
        let cs = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 }))?;
        let cf_data = CGColorSpace::icc_data(Some(&cs))?;
        // SAFETY: `cf_data` is an immutable `CFData` returned by `CGColorSpaceCopyICCData`.
        let bytes = unsafe { cf_data.as_bytes_unchecked() };
        (!bytes.is_empty()).then(|| bytes.to_vec())
    })
    .as_deref()
}

/// macOS 15+ [`ScreenCapturer`] backed by `ScreenCaptureKit` with
/// display-signature caching and lossless native BGRA8 extraction.
#[derive(Default)]
pub struct MacScreenCapturer {
    cache: Mutex<Option<CachedShareableContent>>,
    use_display_p3: AtomicBool,
}

impl std::fmt::Debug for MacScreenCapturer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacScreenCapturer").finish_non_exhaustive()
    }
}

impl MacScreenCapturer {
    /// Creates a new [`MacScreenCapturer`] with an empty `SCShareableContent` cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get_or_fetch_shareable(
        &self,
        signature: &[(CGDirectDisplayID, u32, u32)],
        force_refresh: bool,
    ) -> Result<(Retained<SCShareableContent>, bool), PlatformError> {
        if !force_refresh
            && let Ok(guard) = self.cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.signature.as_slice() == signature
        {
            return Ok((cached.content.clone(), true));
        }

        let fresh = fetch_shareable_content()?;
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(CachedShareableContent {
                signature: signature.to_vec(),
                content: fresh.clone(),
            });
        }
        Ok((fresh, false))
    }

    fn invalidate_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            *guard = None;
        }
    }

    fn capture_with_shareable(
        display_infos: &[DisplayInfo],
        shareable: &SCShareableContent,
        use_display_p3: bool,
    ) -> Result<Vec<(DisplayInfo, PhysicalSize, CFRetained<CGImage>)>, PlatformError> {
        // SAFETY: `SCShareableContent::displays` returns a retained `NSArray<SCDisplay>`.
        let sc_displays = unsafe { shareable.displays() };
        let empty_windows: Retained<NSArray<SCWindow>> = NSArray::new();

        let mut pending = Vec::with_capacity(display_infos.len());
        for info in display_infos {
            let Some(sc_display) = find_sc_display(&sc_displays, info.id) else {
                tracing::warn!(
                    display_id = info.id,
                    "SCDisplay not found in shareable content"
                );
                continue;
            };
            let physical = info
                .physical_size()
                .map_err(|err| PlatformError::Backend(err.to_string()))?;

            // Dispatch all ScreenCaptureKit screenshot requests concurrently so
            // multi-monitor freeze latency is max(t_i) instead of sum(t_i).
            let rx =
                dispatch_display_capture(&sc_display, &empty_windows, physical, use_display_p3);
            pending.push((*info, physical, rx));
        }

        let deadline = Instant::now() + CAPTURE_TIMEOUT;
        let mut captured_images = Vec::with_capacity(pending.len());
        for (info, physical, rx) in pending {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let cg_image = rx.recv_timeout(remaining).map_err(|_| {
                PlatformError::Backend("timed out waiting for SCScreenshotManager".to_string())
            })??;
            captured_images.push((info, physical, cg_image));
        }
        Ok(captured_images)
    }
}

impl ScreenCapturer for MacScreenCapturer {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        let mut display_ids = [0u32; MAX_DISPLAYS as usize];
        let mut count: u32 = 0;

        // SAFETY: `display_ids` has capacity `MAX_DISPLAYS` and `count` is a valid out-pointer.
        let err =
            unsafe { CGGetActiveDisplayList(MAX_DISPLAYS, display_ids.as_mut_ptr(), &mut count) };
        if err != objc2_core_graphics::CGError::Success {
            return Err(PlatformError::Backend(format!(
                "CGGetActiveDisplayList failed with code {err:?}"
            )));
        }

        let mut displays = Vec::with_capacity(count as usize);
        for &display_id in &display_ids[..count as usize] {
            let bounds = CGDisplayBounds(display_id);
            let scale_factor = query_display_scale_factor(display_id, bounds.size.width);
            displays.push(DisplayInfo {
                id: display_id,
                bounds: LogicalRect::new(
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ),
                scale_factor,
                is_primary: CGDisplayIsMain(display_id),
            });
        }
        Ok(displays)
    }

    fn prewarm(&self) {
        objc2::rc::autoreleasepool(|_| {
            let started = Instant::now();
            let Ok(display_infos) = self.list_displays() else {
                return;
            };
            let Ok(signature) = compute_display_signature(&display_infos) else {
                return;
            };
            match self.get_or_fetch_shareable(&signature, true) {
                Ok(_) => {
                    tracing::info!(
                        displays = display_infos.len(),
                        prewarm_ms = started.elapsed().as_millis(),
                        "prewarmed ScreenCaptureKit display cache"
                    );
                }
                Err(err) => {
                    tracing::debug!(error = %err, "ScreenCaptureKit prewarm skipped");
                }
            }
        });
    }

    fn set_color_profile(&self, profile: CaptureColorProfile) {
        self.use_display_p3
            .store(profile == CaptureColorProfile::DisplayP3, Ordering::Relaxed);
    }

    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        objc2::rc::autoreleasepool(|_| self.capture_all_displays_inner())
    }

    fn capture_display_region(
        &self,
        display_id: u32,
        phys_rect: PhysicalRect,
    ) -> Result<RgbaImageData, PlatformError> {
        objc2::rc::autoreleasepool(|_| self.capture_display_region_inner(display_id, phys_rect))
    }

    fn start_region_stream(
        &self,
        display_id: u32,
        phys_rect: PhysicalRect,
        exclude_pid: Option<i32>,
    ) -> Result<Box<dyn RegionFrameStream>, PlatformError> {
        objc2::rc::autoreleasepool(|_| {
            self.start_region_stream_inner(display_id, phys_rect, exclude_pid)
        })
    }
}

impl MacScreenCapturer {
    fn capture_all_displays_inner(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        let total_started = Instant::now();
        let display_infos = self.list_displays()?;
        let signature = compute_display_signature(&display_infos)?;
        let list_ms = total_started.elapsed().as_millis();

        let shareable_started = Instant::now();
        let (shareable, mut cache_hit) = self.get_or_fetch_shareable(&signature, false)?;
        let mut shareable_ms = shareable_started.elapsed().as_millis();

        let use_display_p3 = self.use_display_p3.load(Ordering::Relaxed);
        let profile = if use_display_p3 {
            CaptureColorProfile::DisplayP3
        } else {
            CaptureColorProfile::Srgb
        };
        let sc_started = Instant::now();
        let captured_images =
            match Self::capture_with_shareable(&display_infos, &shareable, use_display_p3) {
                Ok(images) if !images.is_empty() => images,
                Err(PlatformError::PermissionDenied(perm)) => {
                    self.invalidate_cache();
                    return Err(PlatformError::PermissionDenied(perm));
                }
                Ok(_) | Err(_) if cache_hit => {
                    // Self-heal if cached `SCDisplay` became stale (e.g. sleep/wake
                    // or monitor hot-plug between captures).
                    self.invalidate_cache();
                    let refresh_started = Instant::now();
                    let (fresh, _) = self.get_or_fetch_shareable(&signature, true)?;
                    shareable_ms += refresh_started.elapsed().as_millis();
                    cache_hit = false;
                    Self::capture_with_shareable(&display_infos, &fresh, use_display_p3)?
                }
                Err(err) => return Err(err),
                Ok(empty) => empty,
            };
        let sc_capture_ms = sc_started.elapsed().as_millis();

        // Extract lossless RGBA8 pixel buffers in parallel across cores.
        let extract_started = Instant::now();
        let (frames, all_fast_path): (Vec<CapturedFrame>, bool) = std::thread::scope(|scope| {
            let handles: Vec<_> = captured_images
                .into_iter()
                .map(|(info, physical, cg_image)| {
                    scope.spawn(move || {
                        let (rgba, fast_path) = cg_image_to_opaque_rgba(&cg_image, physical)?;
                        Ok::<(CapturedFrame, bool), PlatformError>((
                            CapturedFrame::from_rgba(info, physical, rgba)
                                .with_color_profile(profile),
                            fast_path,
                        ))
                    })
                })
                .collect();

            let mut out = Vec::with_capacity(handles.len());
            let mut fast = true;
            for handle in handles {
                match handle.join() {
                    Ok(Ok((frame, used_fast))) => {
                        fast &= used_fast;
                        out.push(frame);
                    }
                    Ok(Err(err)) => return Err(err),
                    Err(_) => {
                        return Err(PlatformError::Backend(
                            "display RGBA extraction thread panicked".to_string(),
                        ));
                    }
                }
            }
            Ok((out, fast))
        })?;
        let extract_ms = extract_started.elapsed().as_millis();

        if frames.is_empty() {
            return Err(PlatformError::Backend(
                "no displays were captured by ScreenCaptureKit".to_string(),
            ));
        }

        tracing::info!(
            displays = frames.len(),
            list_ms,
            shareable_ms,
            cache_hit,
            sc_capture_ms,
            extract_ms,
            fast_path = all_fast_path,
            total_ms = total_started.elapsed().as_millis(),
            "ScreenCaptureKit capture breakdown"
        );

        Ok(frames)
    }

    fn capture_display_region_inner(
        &self,
        display_id: u32,
        phys_rect: PhysicalRect,
    ) -> Result<RgbaImageData, PlatformError> {
        if phys_rect.width == 0 || phys_rect.height == 0 {
            return Err(PlatformError::Backend(
                "scroll capture region was empty".to_string(),
            ));
        }
        let displays = self.list_displays()?;
        let info = displays
            .iter()
            .find(|d| d.id == display_id)
            .copied()
            .ok_or_else(|| PlatformError::Backend(format!("display {display_id} not found")))?;
        let signature = compute_display_signature(&displays)?;
        let (shareable, cache_hit) = self.get_or_fetch_shareable(&signature, false)?;

        let scale = info.scale_factor.max(1.0);
        let source_rect = CGRect::new(
            CGPoint::new(
                f64::from(phys_rect.x) / scale,
                f64::from(phys_rect.y) / scale,
            ),
            CGSize::new(
                f64::from(phys_rect.width) / scale,
                f64::from(phys_rect.height) / scale,
            ),
        );
        let region_size = PhysicalSize::new(phys_rect.width, phys_rect.height);

        let capture_once =
            |content: &SCShareableContent| -> Result<CFRetained<CGImage>, PlatformError> {
                // SAFETY: `SCShareableContent::displays` returns a valid `NSArray<SCDisplay>`.
                let sc_displays = unsafe { content.displays() };
                let sc_display = sc_displays
                    .iter()
                    // SAFETY: `SCDisplay::displayID` is a read-only getter.
                    .find(|d| unsafe { d.displayID() } == display_id)
                    .ok_or_else(|| {
                        PlatformError::Backend(format!("SCDisplay {display_id} not found"))
                    })?;
                let filter = build_display_content_filter(
                    &sc_display,
                    content,
                    Some(std::process::id() as i32),
                    false,
                );
                let rx = dispatch_region_capture(
                    &filter,
                    source_rect,
                    region_size,
                    self.use_display_p3.load(Ordering::Relaxed),
                );
                rx.recv_timeout(CAPTURE_TIMEOUT)
                    .map_err(|_| PlatformError::Backend("region capture timed out".to_string()))?
            };

        let cg_image = match capture_once(&shareable) {
            Ok(img) => img,
            Err(PlatformError::PermissionDenied(perm)) => {
                self.invalidate_cache();
                return Err(PlatformError::PermissionDenied(perm));
            }
            Err(_) if cache_hit => {
                self.invalidate_cache();
                let (fresh, _) = self.get_or_fetch_shareable(&signature, true)?;
                capture_once(&fresh)?
            }
            Err(err) => return Err(err),
        };
        let (pixels, _) = cg_image_to_opaque_rgba(&cg_image, region_size)?;
        Ok(RgbaImageData {
            size: region_size,
            rgba: pixels,
        })
    }

    fn start_region_stream_inner(
        &self,
        display_id: u32,
        phys_rect: PhysicalRect,
        exclude_pid: Option<i32>,
    ) -> Result<Box<dyn RegionFrameStream>, PlatformError> {
        let displays = self.list_displays()?;
        let info = displays
            .iter()
            .find(|d| d.id == display_id)
            .copied()
            .ok_or_else(|| PlatformError::Backend(format!("display {display_id} not found")))?;
        // Force a fresh shareable snapshot so newly spawned Scroll HUD / guide
        // windows owned by `exclude_pid` are present in `shareable.windows()`.
        let signature = compute_display_signature(&displays)?;
        let (shareable, _) = self.get_or_fetch_shareable(&signature, true)?;

        // SAFETY: `SCShareableContent::displays` returns a valid `NSArray<SCDisplay>`.
        let sc_displays = unsafe { shareable.displays() };
        let sc_display = sc_displays
            .iter()
            // SAFETY: `SCDisplay::displayID` is a read-only getter.
            .find(|d| unsafe { d.displayID() } == display_id)
            .ok_or_else(|| PlatformError::Backend(format!("SCDisplay {display_id} not found")))?;

        let filter = build_display_content_filter(&sc_display, &shareable, exclude_pid, false);
        let stream = MacRegionStream::start(&filter, phys_rect, info.scale_factor)?;
        Ok(Box::new(stream))
    }
}

/// Builds a display `SCContentFilter` excluding all windows owned by
/// `exclude_pid` at the application level (so windows mounted *after* the
/// stream starts, such as the Scroll Capture guide border and HUD, are also
/// excluded by ScreenCaptureKit).
pub(crate) fn build_display_content_filter(
    display: &SCDisplay,
    shareable: &SCShareableContent,
    exclude_pid: Option<i32>,
    keep_recording_effects: bool,
) -> Retained<SCContentFilter> {
    // SAFETY: `SCShareableContent` getters and `SCContentFilter` initializers
    // operate on retained Objective-C objects from the shareable snapshot.
    unsafe {
        let Some(pid) = exclude_pid else {
            let empty: Retained<NSArray<SCWindow>> = NSArray::new();
            return SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &empty,
            );
        };

        let apps = shareable.applications();
        let mut excluded_apps: Vec<Retained<SCRunningApplication>> = Vec::new();
        for app in apps.iter() {
            if app.processID() == pid {
                excluded_apps.push(app);
            }
        }

        if !excluded_apps.is_empty() {
            let mut excepting: Vec<Retained<SCWindow>> = Vec::new();
            if keep_recording_effects {
                let windows = shareable.windows();
                for win in windows.iter() {
                    if let Some(app) = win.owningApplication()
                        && app.processID() == pid
                        && win
                            .title()
                            .is_some_and(|t| t.to_string() == crate::RECORDING_EFFECTS_WINDOW_TITLE)
                    {
                        excepting.push(win);
                    }
                }
            }
            let app_refs: Vec<&SCRunningApplication> =
                excluded_apps.iter().map(Retained::as_ref).collect();
            let exc_refs: Vec<&SCWindow> = excepting.iter().map(Retained::as_ref).collect();
            let ns_apps = NSArray::from_slice(&app_refs);
            let ns_exc = NSArray::from_slice(&exc_refs);
            return SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                display,
                &ns_apps,
                &ns_exc,
            );
        }

        let excluding = excluding_windows_for_pid(shareable, Some(pid));
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &excluding,
        )
    }
}

fn excluding_windows_for_pid(
    shareable: &SCShareableContent,
    exclude_pid: Option<i32>,
) -> Retained<NSArray<SCWindow>> {
    let Some(pid) = exclude_pid else {
        return NSArray::new();
    };
    // SAFETY: `SCShareableContent::windows` and `SCWindow::owningApplication`
    // are read-only Objective-C getters on the retained shareable snapshot.
    unsafe {
        let windows = shareable.windows();
        let mut excluded: Vec<Retained<SCWindow>> = Vec::new();
        for win in windows.iter() {
            if let Some(app) = win.owningApplication()
                && app.processID() == pid
            {
                let is_recording_effects = win
                    .title()
                    .is_some_and(|t| t.to_string() == crate::RECORDING_EFFECTS_WINDOW_TITLE);
                if !is_recording_effects {
                    excluded.push(win);
                }
            }
        }
        let refs: Vec<&SCWindow> = excluded.iter().map(Retained::as_ref).collect();
        NSArray::from_slice(&refs)
    }
}

/// `SCStreamErrorUserDeclined` (-3801): macOS ScreenCaptureKit TCC denial.
const SC_STREAM_ERROR_USER_DECLINED: isize = -3801;

fn classify_sck_error(err: &NSError) -> PlatformError {
    if err.code() == SC_STREAM_ERROR_USER_DECLINED {
        return PlatformError::PermissionDenied("Screen Recording");
    }
    PlatformError::Backend(err.localizedDescription().to_string())
}

fn dispatch_region_capture(
    filter: &SCContentFilter,
    source_rect: CGRect,
    physical: PhysicalSize,
    use_display_p3: bool,
) -> mpsc::Receiver<Result<CFRetained<CGImage>, PlatformError>> {
    // SAFETY: `SCStreamConfiguration` is initialized with positive pixel dimensions.
    let config = unsafe {
        let config = SCStreamConfiguration::new();
        config.setSourceRect(source_rect);
        config.setWidth(physical.width as usize);
        config.setHeight(physical.height as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setScalesToFit(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        config.setShowsCursor(false);
        config.setColorSpaceName(if use_display_p3 {
            kCGColorSpaceDisplayP3
        } else {
            kCGColorSpaceSRGB
        });
        config
    };

    let (tx, rx) = mpsc::channel::<Result<CFRetained<CGImage>, PlatformError>>();
    let block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if !error.is_null() {
            // SAFETY: `error` is non-null and valid for this completion callback.
            let err_ref = unsafe { &*error };
            Err(classify_sck_error(err_ref))
        } else if !image.is_null() {
            // SAFETY: `image` is a valid non-null `CGImageRef`; retain it.
            let non_null = std::ptr::NonNull::new(image);
            match non_null.map(|ptr| unsafe { CFRetained::retain(ptr) }) {
                Some(retained) => Ok(retained),
                None => Err(PlatformError::Backend(
                    "CGImage pointer was null".to_string(),
                )),
            }
        } else {
            Err(PlatformError::Backend(
                "SCScreenshotManager returned neither CGImage nor error".to_string(),
            ))
        };
        let _ = tx.send(result);
    });

    // SAFETY: `filter`, `config`, and `block` are valid for the async call.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            &config,
            Some(&block),
        );
    }

    rx
}

pub(crate) fn compute_display_signature(
    displays: &[DisplayInfo],
) -> Result<DisplaySignature, PlatformError> {
    let mut sig = Vec::with_capacity(displays.len());
    for info in displays {
        let physical = info
            .physical_size()
            .map_err(|err| PlatformError::Backend(err.to_string()))?;
        sig.push((info.id, physical.width, physical.height));
    }
    Ok(sig)
}

fn query_display_scale_factor(display_id: CGDirectDisplayID, logical_width: f64) -> f64 {
    if logical_width <= 0.0 {
        return 1.0;
    }
    let Some(mode) = CGDisplayCopyDisplayMode(display_id) else {
        return 1.0;
    };
    let pixel_w = CGDisplayMode::pixel_width(Some(&mode)) as f64;
    let scale = (pixel_w / logical_width).max(1.0);
    // Snap common integer scales cleanly to avoid float drift (e.g. 1.9999 -> 2.0).
    if (scale - scale.round()).abs() < 0.01 {
        scale.round()
    } else {
        scale
    }
}

fn find_sc_display(
    sc_displays: &NSArray<SCDisplay>,
    target_id: CGDirectDisplayID,
) -> Option<Retained<SCDisplay>> {
    for display in sc_displays.iter() {
        // SAFETY: `SCDisplay::displayID` is a read-only getter returning `CGDirectDisplayID`.
        let id = unsafe { display.displayID() };
        if id == target_id {
            return Some(display);
        }
    }
    None
}

fn fetch_shareable_content() -> Result<Retained<SCShareableContent>, PlatformError> {
    let (tx, rx) = mpsc::channel::<Result<Retained<SCShareableContent>, PlatformError>>();

    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = if !error.is_null() {
                // SAFETY: `error` is non-null and valid for the duration of this completion callback.
                let err_ref = unsafe { &*error };
                Err(classify_sck_error(err_ref))
            } else if !content.is_null() {
                // SAFETY: `content` is a valid Objective-C object pointer; `retain` increments its refcount.
                match unsafe { Retained::retain(content) } {
                    Some(retained) => Ok(retained),
                    None => Err(PlatformError::Backend(
                        "failed to retain SCShareableContent".to_string(),
                    )),
                }
            } else {
                Err(PlatformError::Backend(
                    "SCShareableContent callback returned neither content nor error".to_string(),
                ))
            };
            let _ = tx.send(result);
        },
    );

    // SAFETY: `block` is a valid Objective-C completion block matching the method signature.
    unsafe {
        SCShareableContent::getShareableContentWithCompletionHandler(&block);
    }

    rx.recv_timeout(CAPTURE_TIMEOUT).map_err(|_| {
        PlatformError::Backend("timed out waiting for SCShareableContent".to_string())
    })?
}

fn dispatch_display_capture(
    display: &SCDisplay,
    excluding_windows: &NSArray<SCWindow>,
    physical: PhysicalSize,
    use_display_p3: bool,
) -> mpsc::Receiver<Result<CFRetained<CGImage>, PlatformError>> {
    // SAFETY: `SCContentFilter` and `SCStreamConfiguration` are initialized with
    // valid Objective-C objects and positive pixel dimensions.
    let (filter, config) = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            excluding_windows,
        );
        let config = SCStreamConfiguration::new();
        config.setWidth(physical.width as usize);
        config.setHeight(physical.height as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setScalesToFit(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        config.setShowsCursor(false);
        // Request sRGB or Display P3 pixels matching the user's color profile
        // preference so exported PNGs render accurately across displays.
        config.setColorSpaceName(if use_display_p3 {
            kCGColorSpaceDisplayP3
        } else {
            kCGColorSpaceSRGB
        });
        (filter, config)
    };

    let (tx, rx) = mpsc::channel::<Result<CFRetained<CGImage>, PlatformError>>();

    let block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if !error.is_null() {
            // SAFETY: `error` is non-null and valid for the duration of this completion callback.
            let err_ref = unsafe { &*error };
            Err(classify_sck_error(err_ref))
        } else if !image.is_null() {
            // SAFETY: `image` is a valid non-null `CGImageRef` owned by the caller;
            // we retain it so it outlives the completion handler.
            let non_null = std::ptr::NonNull::new(image);
            match non_null.map(|ptr| unsafe { CFRetained::retain(ptr) }) {
                Some(retained) => Ok(retained),
                None => Err(PlatformError::Backend(
                    "CGImage pointer was null".to_string(),
                )),
            }
        } else {
            Err(PlatformError::Backend(
                "SCScreenshotManager returned neither CGImage nor error".to_string(),
            ))
        };
        let _ = tx.send(result);
    });

    // SAFETY: `filter`, `config`, and `block` are valid for the async ScreenCaptureKit call.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&block),
        );
    }

    rx
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlphaMode {
    /// Set alpha to `255` (opaque desktop/region captures, zero-copy `CGImage` eligible).
    ForceOpaque,
    /// Preserve straight alpha channel as-is.
    CopyStraight,
    /// Convert premultiplied RGB (`PremultipliedFirst`) to straight RGBA8.
    Unpremultiply,
}

/// Extracts lossless tightly packed straight 32-bit **RGBA8** pixels from `image`.
///
/// Returns `(pixels, used_fast_path)`. When the `CGImage` is native 32-bit
/// little-endian BGRA at the exact physical resolution (the standard macOS
/// `SCScreenshotManager` format), copies and swizzles BGRA→RGBA directly from
/// `CGDataProvider` in a single pass (parallelized across row chunks via
/// `std::thread::scope` when `total_bytes >= 4 MiB`). Otherwise falls back to
/// a BGRA8 `CGBitmapContext` render plus in-place R/B swap.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cg_image_to_rgba(
    image: &CGImage,
    size: PhysicalSize,
) -> Result<(Vec<u8>, bool), PlatformError> {
    cg_image_to_rgba_with_mode(image, size, false)
}

/// Extracts opaque (`alpha = 255`) tightly packed 32-bit **RGBA8** pixels from
/// a desktop or screen-region `CGImage`.
///
/// Stripping corner-mask `alpha = 0` pixels returned by `SCScreenshotManager`
/// ensures NSH takes the zero-copy `CGImage` path (`is_opaque == true`) instead
/// of copying and re-premultiplying into an `IOSurface`, and prevents transparent
/// holes in exported PNGs.
pub(crate) fn cg_image_to_opaque_rgba(
    image: &CGImage,
    size: PhysicalSize,
) -> Result<(Vec<u8>, bool), PlatformError> {
    cg_image_to_rgba_with_mode(image, size, true)
}

fn cg_image_to_rgba_with_mode(
    image: &CGImage,
    size: PhysicalSize,
    force_opaque: bool,
) -> Result<(Vec<u8>, bool), PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("image row stride overflow".to_string()))?;
    let total_bytes = row_bytes
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("image buffer size overflow".to_string()))?;

    if let Some(rgba) =
        try_extract_native_rgba_direct(image, width, height, row_bytes, total_bytes, force_opaque)
    {
        return Ok((rgba, true));
    }

    // Fallback for non-BGRA8 / 10-bit / mismatched-size images: render into
    // a native BGRA8 CGBitmapContext and swap R/B in-place.
    let mut pixels = vec![0u8; total_bytes];
    // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global string constant.
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .ok_or_else(|| PlatformError::Backend("failed to create sRGB CGColorSpace".to_string()))?;
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;

    // SAFETY: `pixels` has exact capacity `row_bytes * height` and lives for the
    // entire lifetime of `ctx`, which is dropped before swizzling `pixels`.
    let ctx = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            row_bytes,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreate returned null".to_string()))?;

    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(size.width as f64, size.height as f64),
    );
    CGContext::draw_image(Some(&ctx), rect, Some(image));
    drop(ctx);

    swap_red_blue_in_place(&mut pixels);
    if force_opaque {
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    } else {
        for px in pixels.as_chunks_mut::<4>().0 {
            unpremultiply_rgba_pixel(px);
        }
    }
    Ok((pixels, false))
}

fn try_extract_native_rgba_direct(
    image: &CGImage,
    width: usize,
    height: usize,
    row_bytes: usize,
    total_bytes: usize,
    force_opaque: bool,
) -> Option<Vec<u8>> {
    if total_bytes == 0 {
        return Some(Vec::new());
    }
    if CGImage::width(Some(image)) != width
        || CGImage::height(Some(image)) != height
        || CGImage::bits_per_component(Some(image)) != 8
        || CGImage::bits_per_pixel(Some(image)) != 32
    {
        return None;
    }

    let byte_order = CGImage::byte_order_info(Some(image));
    if byte_order != CGImageByteOrderInfo::Order32Little {
        return None;
    }

    let alpha_info = CGImage::alpha_info(Some(image));
    let alpha_mode = if force_opaque {
        match alpha_info {
            CGImageAlphaInfo::PremultipliedFirst
            | CGImageAlphaInfo::First
            | CGImageAlphaInfo::NoneSkipFirst => AlphaMode::ForceOpaque,
            _ => return None,
        }
    } else {
        match alpha_info {
            CGImageAlphaInfo::PremultipliedFirst => AlphaMode::Unpremultiply,
            CGImageAlphaInfo::First => AlphaMode::CopyStraight,
            CGImageAlphaInfo::NoneSkipFirst => AlphaMode::ForceOpaque,
            _ => return None,
        }
    };

    let src_stride = CGImage::bytes_per_row(Some(image));
    if src_stride < row_bytes {
        return None;
    }

    let provider = CGImage::data_provider(Some(image))?;
    let cf_data = CGDataProvider::data(Some(&provider))?;
    let required_src_bytes = src_stride.checked_mul(height)?;

    // Pre-allocate destination BEFORE borrowing `cf_data` bytes.
    let mut rgba = vec![0u8; total_bytes];

    // SAFETY: `cf_data` is an immutable `CFData` returned by `CGDataProviderCopyData`
    // and is not mutated while `src` is borrowed.
    let src = unsafe { cf_data.as_bytes_unchecked() };
    if src.len() < required_src_bytes {
        return None;
    }

    if total_bytes >= PARALLEL_SWIZZLE_THRESHOLD_BYTES && height > 1 {
        let workers = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(2, 8);
        let rows_per_chunk = height.div_ceil(workers).max(1);
        let chunk_bytes = rows_per_chunk * row_bytes;
        std::thread::scope(|scope| {
            for (chunk_idx, dst_chunk) in rgba.chunks_mut(chunk_bytes).enumerate() {
                let start_row = chunk_idx * rows_per_chunk;
                scope.spawn(move || {
                    copy_bgra_chunk_to_rgba(
                        src, src_stride, start_row, row_bytes, alpha_mode, dst_chunk,
                    );
                });
            }
        });
    } else {
        copy_bgra_chunk_to_rgba(src, src_stride, 0, row_bytes, alpha_mode, &mut rgba);
    }

    Some(rgba)
}

fn copy_bgra_chunk_to_rgba(
    src: &[u8],
    src_stride: usize,
    start_row: usize,
    row_bytes: usize,
    alpha_mode: AlphaMode,
    dst_chunk: &mut [u8],
) {
    let chunk_rows = dst_chunk.len() / row_bytes;
    for row in 0..chunk_rows {
        let src_off = (start_row + row) * src_stride;
        let src_row = &src[src_off..src_off + row_bytes];
        let dst_row = &mut dst_chunk[row * row_bytes..(row + 1) * row_bytes];
        swizzle_bgra_row_to_rgba(src_row, dst_row, alpha_mode);
    }
}

#[inline]
fn unpremultiply_rgba_pixel(px: &mut [u8; 4]) {
    let a = u16::from(px[3]);
    if a == 255 {
        return;
    }
    if a == 0 {
        px[0] = 0;
        px[1] = 0;
        px[2] = 0;
        return;
    }
    let half = a / 2;
    px[0] = ((u16::from(px[0]) * 255 + half) / a).min(255) as u8;
    px[1] = ((u16::from(px[1]) * 255 + half) / a).min(255) as u8;
    px[2] = ((u16::from(px[2]) * 255 + half) / a).min(255) as u8;
}

#[inline]
fn swizzle_bgra_row_to_rgba(src_row: &[u8], dst_row: &mut [u8], alpha_mode: AlphaMode) {
    let (src_px, _) = src_row.as_chunks::<4>();
    let (dst_px, _) = dst_row.as_chunks_mut::<4>();
    match alpha_mode {
        AlphaMode::ForceOpaque => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        AlphaMode::CopyStraight => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        AlphaMode::Unpremultiply => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                *d = [s[2], s[1], s[0], s[3]];
                unpremultiply_rgba_pixel(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::MacPermissionChecker;
    use crate::traits::{PermissionChecker, PermissionStatus};

    fn can_capture_live_displays(capturer: &MacScreenCapturer, test_name: &str) -> bool {
        if MacPermissionChecker.screen_recording_status() != PermissionStatus::Granted {
            eprintln!("skipping {test_name} (Screen Recording not granted)");
            return false;
        }
        if let Ok(displays) = capturer.list_displays()
            && !displays.is_empty()
            && displays
                .iter()
                .all(|d| objc2_core_graphics::CGDisplayIsAsleep(d.id))
        {
            eprintln!("skipping {test_name} (all active displays are asleep)");
            return false;
        }
        if let Ok(shareable) = fetch_shareable_content() {
            // SAFETY: `SCShareableContent::displays` returns a retained `NSArray<SCDisplay>`.
            let sc_displays = unsafe { shareable.displays() };
            if sc_displays.is_empty() {
                eprintln!(
                    "skipping {test_name} (ScreenCaptureKit returned zero active displays; display may be asleep or locked)"
                );
                return false;
            }
        }
        true
    }

    #[test]
    fn screen_capture_cache_and_lossless_bgra_smoke() {
        let capturer = MacScreenCapturer::new();
        if !can_capture_live_displays(&capturer, "screen_capture_cache_and_lossless_bgra_smoke") {
            return;
        }

        let cold_start = Instant::now();
        let cold_frames = capturer
            .capture_all_displays()
            .expect("cold ScreenCaptureKit capture should succeed");
        let cold_ms = cold_start.elapsed().as_millis();

        let warm_start = Instant::now();
        let warm_frames = capturer
            .capture_all_displays()
            .expect("warm cached ScreenCaptureKit capture should succeed");
        let warm_ms = warm_start.elapsed().as_millis();

        assert!(!cold_frames.is_empty());
        assert_eq!(cold_frames.len(), warm_frames.len());
        for frame in &warm_frames {
            assert_eq!(frame.format, apus_core::image::PixelFormat::Rgba8);
            assert_eq!(
                frame.pixels.len(),
                (frame.size.width as usize) * (frame.size.height as usize) * 4
            );
            // Display captures must strip corner-mask alpha=0 so NSH uses zero-copy CGImage.
            assert!(
                frame
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[3] == 255),
                "display {} frame should be fully opaque",
                frame.display.id
            );
        }

        eprintln!(
            "LIVE_CAPTURE_BENCH: displays={} cold_ms={} warm_ms={} first_size={}x{}",
            warm_frames.len(),
            cold_ms,
            warm_ms,
            warm_frames[0].size.width,
            warm_frames[0].size.height
        );
    }

    fn make_bgra_cg_image(width: usize, height: usize, bgra: &mut [u8]) -> CFRetained<CGImage> {
        use objc2_core_graphics::CGBitmapContextCreateImage;
        // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics constant.
        let cs =
            CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("sRGB colorspace");
        let bitmap_info =
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        // SAFETY: `bgra` has exact byte length `width * 4 * height` and remains valid for `ctx`.
        let ctx = unsafe {
            CGBitmapContextCreate(
                bgra.as_mut_ptr().cast::<c_void>(),
                width,
                height,
                8,
                width * 4,
                Some(&cs),
                bitmap_info,
            )
        }
        .expect("CGBitmapContextCreate");
        CGBitmapContextCreateImage(Some(&ctx)).expect("CGBitmapContextCreateImage")
    }

    #[test]
    fn cg_image_to_rgba_swizzles_small_and_parallel_4mib_buffers() {
        // 1. Small buffer (< 4 MiB, sequential path): PremultipliedFirst un-premultiplies to straight RGBA8.
        let mut small_bgra = vec![
            10, 20, 30, 255, // B=10, G=20, R=30, A=255 -> RGBA [30, 20, 10, 255]
            40, 50, 60,
            128, // Premultiplied B=40, G=50, R=60, A=128 -> straight RGBA [120, 100, 80, 128]
            0, 0, 0, 0, // Zero alpha -> [0, 0, 0, 0]
            100, 110, 120, 200, // Premultiplied -> straight RGBA [153, 140, 128, 200]
        ];
        let small_img = make_bgra_cg_image(2, 2, &mut small_bgra);
        let (small_rgba, small_fast) =
            cg_image_to_rgba(&small_img, PhysicalSize::new(2, 2)).expect("small extract");
        assert!(small_fast);
        assert_eq!(
            small_rgba,
            vec![
                30, 20, 10, 255, 120, 100, 80, 128, 0, 0, 0, 0, 153, 140, 128, 200
            ]
        );

        // 1b. Desktop/region capture helper forces alpha=255 even on corner-mask alpha=0 pixels.
        let (opaque_rgba, opaque_fast) =
            cg_image_to_opaque_rgba(&small_img, PhysicalSize::new(2, 2)).expect("opaque extract");
        assert!(opaque_fast);
        assert_eq!(
            opaque_rgba,
            vec![
                30, 20, 10, 255, 60, 50, 40, 255, 0, 0, 0, 255, 120, 110, 100, 255
            ]
        );

        // 2. Large buffer (>= 4 MiB, parallel `std::thread::scope` path: 1600x800 = 5.12 MiB).
        let w = 1600usize;
        let h = 800usize;
        let mut large_bgra = vec![0u8; w * h * 4];
        for (i, px) in large_bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i % 251) as u8; // B
            px[1] = ((i * 3) % 251) as u8; // G
            px[2] = ((i * 7) % 251) as u8; // R
            px[3] = 255; // A
        }
        let large_img = make_bgra_cg_image(w, h, &mut large_bgra);
        let (large_rgba, large_fast) =
            cg_image_to_rgba(&large_img, PhysicalSize::new(w as u32, h as u32))
                .expect("large extract");
        assert!(large_fast);
        assert_eq!(large_rgba.len(), w * h * 4);
        for (i, px) in large_rgba.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(px[0], ((i * 7) % 251) as u8);
            assert_eq!(px[1], ((i * 3) % 251) as u8);
            assert_eq!(px[2], (i % 251) as u8);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    #[ignore = "run in --release with Screen Recording permission to benchmark live display capture"]
    fn perf_capture_all_displays_cold_warm() {
        let capturer = MacScreenCapturer::new();
        if !can_capture_live_displays(&capturer, "perf_capture_all_displays_cold_warm") {
            return;
        }
        let cold_t = Instant::now();
        let cold_frames = capturer.capture_all_displays().expect("cold capture");
        let cold_ms = cold_t.elapsed().as_secs_f64() * 1000.0;

        let mut warm_ms_samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let t = Instant::now();
            let frames = capturer.capture_all_displays().expect("warm capture");
            assert_eq!(frames.len(), cold_frames.len());
            warm_ms_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let warm_avg_ms = warm_ms_samples.iter().sum::<f64>() / warm_ms_samples.len() as f64;
        let warm_min_ms = warm_ms_samples
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let total_mp: f64 = cold_frames
            .iter()
            .map(|f| f64::from(f.size.width) * f64::from(f.size.height) / 1_000_000.0)
            .sum();

        eprintln!(
            "[Perf] MacScreenCapturer::capture_all_displays (displays={}, total_mp={total_mp:.2} MP, format={:?}): cold={cold_ms:.2} ms, warm_avg={warm_avg_ms:.2} ms, warm_min={warm_min_ms:.2} ms",
            cold_frames.len(),
            cold_frames[0].format
        );
    }
}
