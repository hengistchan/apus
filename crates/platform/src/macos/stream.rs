//! Push-based macOS 15+ `SCStream` region streaming for smooth Scroll Capture.
//!
//! Delivers frames on a background `DispatchQueue` only when screen content
//! inside `sourceRect` actually changes, eliminating per-shot
//! `SCScreenshotManager` XPC setup overhead and idle polling CPU usage.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use apus_core::coords::{PhysicalRect, PhysicalSize};
use apus_core::image::{RgbaImageData, swap_red_blue_in_place};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamOutput, SCStreamOutputType,
};

use crate::error::PlatformError;
use crate::traits::RegionFrameStream;

struct RawBgraSample {
    size: PhysicalSize,
    bgra: Vec<u8>,
}

struct StreamOutputIvars {
    tx: Mutex<mpsc::SyncSender<RawBgraSample>>,
    stopped: Arc<AtomicBool>,
}

define_class!(
    // SAFETY: `StreamOutputDelegate` subclasses `NSObject` cleanly and only
    // accesses thread-safe Rust ivars (`Mutex` / `AtomicBool`) from the serial
    // `SCStreamOutput` dispatch queue.
    #[unsafe(super(NSObject))]
    #[ivars = StreamOutputIvars]
    struct StreamOutputDelegate;

    // SAFETY: Standard `NSObjectProtocol` conformance for `NSObject` subclass.
    unsafe impl NSObjectProtocol for StreamOutputDelegate {}

    // SAFETY: `SCStreamOutput` callback runs on our dedicated serial dispatch
    // queue; `CMSampleBuffer` is valid for the duration of the callback.
    unsafe impl SCStreamOutput for StreamOutputDelegate {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            output_type: SCStreamOutputType,
        ) {
            if output_type != SCStreamOutputType::Screen {
                return;
            }
            if self.ivars().stopped.load(Ordering::Relaxed) {
                return;
            }
            objc2::rc::autoreleasepool(|_| {
                if let Some(frame) = extract_bgra_from_sample_buffer(sample_buffer)
                    && let Ok(tx) = self.ivars().tx.lock()
                {
                    let _ = tx.try_send(frame);
                }
            });
        }
    }

    // SAFETY: `SCStreamDelegate::stream:didStopWithError:` may fire on an
    // arbitrary ScreenCaptureKit queue; only touches `AtomicBool` and logs.
    unsafe impl SCStreamDelegate for StreamOutputDelegate {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            objc2::rc::autoreleasepool(|_| {
                let msg = error.localizedDescription().to_string();
                tracing::error!(
                    target: "apus::scroll",
                    error = %msg,
                    "scroll SCStream stopped unexpectedly with error"
                );
                self.ivars().stopped.store(true, Ordering::SeqCst);
            });
        }
    }
);

impl StreamOutputDelegate {
    fn new(tx: mpsc::SyncSender<RawBgraSample>, stopped: Arc<AtomicBool>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(StreamOutputIvars {
            tx: Mutex::new(tx),
            stopped,
        });
        // SAFETY: `NSObject::init` on a freshly allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// Active macOS `SCStream` handle delivering cropped RGBA8 frames.
pub struct MacRegionStream {
    stream: Retained<SCStream>,
    output: Retained<StreamOutputDelegate>,
    rx: Mutex<mpsc::Receiver<RawBgraSample>>,
    stopped: Arc<AtomicBool>,
}

// SAFETY: `SCStream` and `StreamOutputDelegate` are retained Objective-C objects
// whose stop/remove methods are thread-safe, and `rx` is protected by a `Mutex`.
unsafe impl Send for MacRegionStream {}

/// Maximum bytes buffered in the sequential `SCStream` FIFO queue.
/// Keeps short scroll regions from dropping intermediate frames during fast
/// flicks while bounding worst-case memory on 5K displays.
const MAX_STREAM_QUEUE_BYTES: usize = 16 * 1024 * 1024;
const MIN_STREAM_QUEUE_FRAMES: usize = 2;
const MAX_STREAM_QUEUE_FRAMES: usize = 6;

fn stream_queue_capacity(output_size: PhysicalSize) -> usize {
    let frame_bytes = (output_size.width as usize)
        .saturating_mul(output_size.height as usize)
        .saturating_mul(4)
        .max(1);
    (MAX_STREAM_QUEUE_BYTES / frame_bytes).clamp(MIN_STREAM_QUEUE_FRAMES, MAX_STREAM_QUEUE_FRAMES)
}

impl MacRegionStream {
    /// Starts a scroll-capture stream in the same color space as screenshots.
    ///
    /// Runs up to 60 fps (push-based — only fires when pixels inside
    /// `sourceRect` actually change) so fast trackpad flicks keep higher
    /// overlap between consecutive frames.
    pub(crate) fn start_with_color_profile(
        filter: &SCContentFilter,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        use_display_p3: bool,
    ) -> Result<Self, PlatformError> {
        Self::start_configured(
            filter,
            phys_rect,
            scale_factor,
            PhysicalSize::new(phys_rect.width, phys_rect.height),
            60,
            false,
            use_display_p3,
        )
    }

    /// Starts a live `SCStream` with explicit hardware output dimensions
    /// (`setScalesToFit` when downscaling), frame rate, and cursor visibility.
    ///
    /// Offloads Retina-to-GIF downscaling directly to Apple Silicon's GPU /
    /// IOSurface compositor instead of running software scaling on the CPU.
    pub(crate) fn start_configured(
        filter: &SCContentFilter,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        output_size: PhysicalSize,
        fps: u32,
        shows_cursor: bool,
        use_display_p3: bool,
    ) -> Result<Self, PlatformError> {
        if phys_rect.width == 0
            || phys_rect.height == 0
            || output_size.width == 0
            || output_size.height == 0
        {
            return Err(PlatformError::Backend(
                "stream capture region was empty".to_string(),
            ));
        }
        let scale = scale_factor.max(1.0);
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
        let needs_scale =
            output_size.width != phys_rect.width || output_size.height != phys_rect.height;

        let queue_cap = stream_queue_capacity(output_size);
        let (tx, rx) = mpsc::sync_channel::<RawBgraSample>(queue_cap);
        let stopped = Arc::new(AtomicBool::new(false));
        let output = StreamOutputDelegate::new(tx, Arc::clone(&stopped));

        // SAFETY: `SCContentFilter`, `SCStreamConfiguration`, and `SCStream` are
        // initialized with valid Objective-C objects and positive dimensions.
        let stream = unsafe {
            let config = SCStreamConfiguration::new();
            config.setSourceRect(source_rect);
            config.setWidth(output_size.width as usize);
            config.setHeight(output_size.height as usize);
            config.setScalesToFit(needs_scale);
            config.setCaptureResolution(SCCaptureResolutionType::Best);
            config.setPixelFormat(kCVPixelFormatType_32BGRA);
            config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: fps.clamp(5, 60) as i32,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            config.setQueueDepth(3);
            config.setShowsCursor(shows_cursor);
            config.setColorSpaceName(if use_display_p3 {
                objc2_core_graphics::kCGColorSpaceDisplayP3
            } else {
                kCGColorSpaceSRGB
            });

            let delegate_proto: &ProtocolObject<dyn SCStreamDelegate> =
                ProtocolObject::from_ref(&*output);
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                filter,
                &config,
                Some(delegate_proto),
            );
            let queue = DispatchQueue::new("com.apus.scroll-stream", DispatchQueueAttr::SERIAL);
            let proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|err| {
                    PlatformError::Backend(format!(
                        "SCStream addStreamOutput failed: {}",
                        err.localizedDescription()
                    ))
                })?;
            stream
        };

        let (start_tx, start_rx) = mpsc::channel::<Result<(), String>>();
        let start_block = RcBlock::new(move |error: *mut NSError| {
            let res = if error.is_null() {
                Ok(())
            } else {
                // SAFETY: `error` is non-null and valid for this completion callback.
                let err_ref = unsafe { &*error };
                Err(err_ref.localizedDescription().to_string())
            };
            let _ = start_tx.send(res);
        });

        // SAFETY: `stream` and `start_block` are valid for the async start call.
        unsafe {
            stream.startCaptureWithCompletionHandler(Some(&start_block));
        }

        let start_res = start_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| {
                PlatformError::Backend("SCStream startCapture timed out after 3s".to_string())
            })
            .and_then(|res| {
                res.map_err(|msg| {
                    PlatformError::Backend(format!("SCStream startCapture failed: {msg}"))
                })
            });
        if let Err(err) = start_res {
            stopped.store(true, Ordering::Relaxed);
            // Tear down any late-starting `SCStream` so it cannot stay active
            // in the background after timeout or failure.
            // SAFETY: `stream` and `output` are valid objects on this error path.
            unsafe {
                let output_proto: &ProtocolObject<dyn SCStreamOutput> =
                    ProtocolObject::from_ref(&*output);
                let _ =
                    stream.removeStreamOutput_type_error(output_proto, SCStreamOutputType::Screen);
                stream.stopCaptureWithCompletionHandler(None);
            }
            return Err(err);
        }

        Ok(Self {
            stream,
            output,
            rx: Mutex::new(rx),
            stopped,
        })
    }
}

impl RegionFrameStream for MacRegionStream {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<RgbaImageData> {
        if self.stopped.load(Ordering::Relaxed) {
            return None;
        }
        let rx = self.rx.lock().ok()?;
        // Consume frames sequentially in FIFO order so fast scrolls on short
        // viewports are stitched as small overlapping steps instead of being
        // collapsed into a single huge jump.
        let mut frame = rx.recv_timeout(timeout).ok()?;
        swap_red_blue_in_place(&mut frame.bgra);
        Some(RgbaImageData {
            size: frame.size,
            rgba: frame.bgra,
        })
    }

    fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let stop_block = RcBlock::new(move |_error: *mut NSError| {
            let _ = done_tx.send(());
        });
        // SAFETY: `stream` and `output` remain retained for the lifetime of `self`.
        unsafe {
            let proto: &ProtocolObject<dyn SCStreamOutput> =
                ProtocolObject::from_ref(&*self.output);
            let _ = self
                .stream
                .removeStreamOutput_type_error(proto, SCStreamOutputType::Screen);
            self.stream
                .stopCaptureWithCompletionHandler(Some(&stop_block));
        }
        let _ = done_rx.recv_timeout(Duration::from_secs(1));
    }
}

impl Drop for MacRegionStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn extract_bgra_from_sample_buffer(sample_buffer: &CMSampleBuffer) -> Option<RawBgraSample> {
    // SAFETY: `CMSampleBuffer::image_buffer` returns a retained `CVImageBuffer`
    // (`CVPixelBuffer`) when the sample contains a video frame.
    let pixel_buffer = unsafe { sample_buffer.image_buffer()? };
    // SAFETY: Lock pixel buffer base address for read-only CPU access and
    // unlock unconditionally before returning.
    unsafe {
        if CVPixelBufferLockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        let width = CVPixelBufferGetWidth(&pixel_buffer);
        let height = CVPixelBufferGetHeight(&pixel_buffer);
        let stride = CVPixelBufferGetBytesPerRow(&pixel_buffer);
        let base = CVPixelBufferGetBaseAddress(&pixel_buffer).cast::<u8>();

        let result = if !base.is_null() && width > 0 && height > 0 && stride >= width * 4 {
            let row_bytes = width * 4;
            let total_bytes = row_bytes * height;
            let mut bgra = Vec::with_capacity(total_bytes);
            if stride == row_bytes {
                let src = std::slice::from_raw_parts(base, total_bytes);
                bgra.extend_from_slice(src);
            } else {
                for y in 0..height {
                    let src_row = std::slice::from_raw_parts(base.add(y * stride), row_bytes);
                    bgra.extend_from_slice(src_row);
                }
            }
            Some(RawBgraSample {
                size: PhysicalSize::new(width as u32, height as u32),
                bgra,
            })
        } else {
            None
        };

        let _ = CVPixelBufferUnlockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_queue_capacity_scales_with_frame_size_within_budget() {
        // Small scroll strip (~1.5 MB/frame) buffers up to 6 sequential frames.
        assert_eq!(stream_queue_capacity(PhysicalSize::new(1184, 320)), 6);
        // Medium viewport (~8.3 MB/frame) stays at minimum 2 frames.
        assert_eq!(stream_queue_capacity(PhysicalSize::new(1216, 1710)), 2);
        // Huge 5K frame still clamps to minimum 2 frames.
        assert_eq!(stream_queue_capacity(PhysicalSize::new(5120, 2880)), 2);
    }
}
