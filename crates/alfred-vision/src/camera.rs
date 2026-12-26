//! The camera child and its parent side. The app itself never touches the camera: a crash or a
//! hang in the camera stack costs one child process.
use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;

use alfred_core::proc::{Cmd, ProcResult};
use alfred_core::services::Capture;
use alfred_core::{AlfredError, Res, bail};

use crate::VisionService;

const NOTE: &str = "[IMAGE SOURCE: WEBCAM]";
const PARENT_LIMIT_S: f64 = 6.0;
const CHILD_LIMIT: Duration = Duration::from_secs(5);
const NO_CAMERA: i32 = 2;
const REFUSED: i32 = 3;
/// Exit code 2 covers two sentences; this line on stderr tells them apart.
const NO_FRAME: &str = "no frame";

pub fn capture(v: &VisionService) -> Res<Capture> {
    if !cfg!(target_os = "macos") {
        return Err(AlfredError::unsupported());
    }
    let index = v.config.num("camera_index").unwrap_or(0.0) as u32; // a negative number reads as 0
    let exe = std::env::current_exe()?;
    let argv = [exe.as_os_str(), "--camera-grab".as_ref(), index.to_string().as_ref()].map(ToOwned::to_owned);
    let done = v.proc.run(&Cmd::new(argv).timeout(PARENT_LIMIT_S));
    Ok(Capture { jpeg: picture(done)?, note: NOTE.into(), context: String::new() })
}

fn picture(done: ProcResult) -> Res<Vec<u8>> {
    if done.ok() && done.out.starts_with(b"\xff\xd8") {
        return Ok(done.out); // stderr chatter does not spoil a good frame
    }
    let low = done.err.to_lowercase();
    if done.code == REFUSED || ["not authorized", "permission", "denied"].iter().any(|w| low.contains(w)) {
        return Err(AlfredError::needs_user(
            "I am not allowed to use the camera. Allow camera access for me in the system privacy \
             settings.",
        ));
    }
    match done.code {
        124 => bail!("The camera did not answer in time."),
        NO_CAMERA if !low.contains(NO_FRAME) => {
            bail!("I could not open the camera. It may be in use or not connected.")
        }
        0 | NO_CAMERA => bail!("The camera gave no picture."),
        code => {
            log::warn!("camera child exit {code}");
            bail!("The camera stopped working before it gave a picture.")
        }
    }
}

/// Why the child has no picture: exit code and the line for stderr.
type Failure = (i32, &'static str);

/// Body of the child process `alfred --camera-grab <index>`: one JPEG on stdout, exit code 0;
/// 2 = no camera or no frame, 3 = permission refused, with one line on stderr. Main thread.
pub fn camera_child(index: u32) -> i32 {
    let (tx, rx) = mpsc::channel();
    // On a thread of its own, so that a hanging driver cannot outlive the limit.
    std::thread::spawn(move || {
        let _ = tx.send(grab(index));
    });
    let found = rx.recv_timeout(CHILD_LIMIT).unwrap_or(Err((NO_CAMERA, NO_FRAME)));
    let sent = found.and_then(|jpeg| {
        let mut out = std::io::stdout().lock();
        out.write_all(&jpeg).and_then(|()| out.flush()).map_err(|_| (NO_CAMERA, NO_FRAME))
    });
    match sent {
        Ok(()) => 0,
        Err((code, why)) => {
            let _ = writeln!(std::io::stderr(), "{why}");
            code
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn grab(_index: u32) -> Result<Vec<u8>, Failure> {
    Err((NO_CAMERA, "no camera support on this system"))
}
#[cfg(target_os = "macos")]
use mac::grab;

/// BGRA rows of `stride` bytes as an RGB image; None when the buffer is too short.
#[cfg(any(target_os = "macos", test))]
fn from_bgra(data: &[u8], width: usize, height: usize, stride: usize) -> Option<image::RgbImage> {
    let row = width.checked_mul(4).filter(|r| *r > 0 && *r <= stride)?;
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        let line = data.get(y * stride..y * stride + row)?;
        rgb.extend(line.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]));
    }
    image::RgbImage::from_raw(width as u32, height as u32, rgb)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput,
        AVCaptureSession, AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate,
        AVMediaTypeVideo,
    };
    use objc2_core_foundation::CFString;
    use objc2_core_media::CMSampleBuffer;
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
        CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString};

    use super::{Failure, NO_CAMERA, NO_FRAME, REFUSED, from_bgra};

    /// The first frames of a webcam are dark while exposure settles.
    const WARMUP_FRAMES: u32 = 5;
    /// Under the limit of the whole child, so that an unanswered question is reported as one.
    const ASK_LIMIT: Duration = Duration::from_millis(4500);

    struct Sink {
        seen: AtomicU32,
        frames: Sender<Option<image::RgbImage>>,
    }
    define_class!(
        // SAFETY: NSObject has no subclassing rules, and Sink has no Drop of its own.
        #[unsafe(super(NSObject))]
        #[name = "AlfredFrameSink"]
        #[ivars = Sink]
        struct FrameSink;

        unsafe impl NSObjectProtocol for FrameSink {}

        unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for FrameSink {
            #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
            fn got_frame(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
                if self.ivars().seen.fetch_add(1, Ordering::Relaxed) == WARMUP_FRAMES {
                    let _ = self.ivars().frames.send(copy_frame(sample));
                }
            }
        }
    );
    impl FrameSink {
        fn new(frames: Sender<Option<image::RgbImage>>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(Sink { seen: AtomicU32::new(0), frames });
            // SAFETY: NSObject's init takes nothing and returns the object.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn copy_frame(sample: &CMSampleBuffer) -> Option<image::RgbImage> {
        // SAFETY: the sample buffer is valid for the length of the callback.
        let pixels = unsafe { sample.image_buffer() }?;
        // SAFETY: a live pixel buffer; unlocked below with the same flags.
        if unsafe { CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) } != 0 {
            return None;
        }
        let (w, h) = (CVPixelBufferGetWidth(&pixels), CVPixelBufferGetHeight(&pixels));
        let (stride, base) = (CVPixelBufferGetBytesPerRow(&pixels), CVPixelBufferGetBaseAddress(&pixels));
        let frame = (!base.is_null())
            // SAFETY: while locked, `base` points at h rows of `stride` bytes that nobody writes.
            .then(|| unsafe { std::slice::from_raw_parts(base.cast::<u8>(), stride * h) })
            .and_then(|data| from_bgra(data, w, h, stride));
        // SAFETY: locked above; `data` is no longer used.
        unsafe { CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) };
        frame
    }

    /// Asks the user when nobody has answered yet.
    fn allowed(video: &NSString) -> bool {
        // SAFETY: `video` is AVMediaTypeVideo, one of the two types this accepts.
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
        if status != AVAuthorizationStatus::NotDetermined {
            return status == AVAuthorizationStatus::Authorized;
        }
        let (tx, rx) = channel();
        let answered = RcBlock::new(move |yes: Bool| {
            let _ = tx.send(yes.as_bool());
        });
        // SAFETY: as above; the block only sends on a channel, so any queue may call it.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
        rx.recv_timeout(ASK_LIMIT).unwrap_or(false)
    }

    /// camera_index was saved by OpenCV, which counts the devices sorted by their unique id.
    #[allow(deprecated)] // a discovery session needs a list of types and misses the others
    fn device(video: &NSString, index: u32) -> Option<Retained<AVCaptureDevice>> {
        // SAFETY: `video` is a valid media type; uniqueID is a plain getter.
        unsafe {
            let mut all = AVCaptureDevice::devicesWithMediaType(video).to_vec();
            all.sort_by_key(|d| d.uniqueID().to_string());
            all.into_iter().nth(index as usize)
        }
    }

    /// An output that hands BGRA frames to `sink`. Opens no device.
    fn output_to(sink: &FrameSink) -> Retained<AVCaptureVideoDataOutput> {
        let queue = DispatchQueue::new("com.alfred.camera", None);
        // SAFETY: the key is an immutable CFString, which is the same object as an NSString.
        let key = unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const CFString).cast::<NSString>() };
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let settings = NSDictionary::from_slices(&[key], &[&*format as &AnyObject]);
        // SAFETY: the settings hold the number the key asks for, and the queue is serial.
        unsafe {
            let output = AVCaptureVideoDataOutput::new();
            output.setVideoSettings(Some(&settings));
            output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(sink)), Some(&queue));
            output
        }
    }

    pub fn grab(index: u32) -> Result<Vec<u8>, Failure> {
        let closed = (NO_CAMERA, "could not open the camera");
        // SAFETY: a constant of the framework.
        let video = unsafe { AVMediaTypeVideo }.ok_or(closed)?;
        if !allowed(video) {
            return Err((REFUSED, "camera permission refused"));
        }
        let device = device(video, index).ok_or(closed)?;
        let (tx, rx) = channel();
        let sink = FrameSink::new(tx);
        let output = output_to(&sink);
        // SAFETY: the session is used on this thread only, inputs and outputs are checked before
        // they are added, and `sink` lives until the session has stopped.
        let frame = unsafe {
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|_| closed)?;
            let session = AVCaptureSession::new();
            if !session.canAddInput(&input) {
                return Err(closed);
            }
            session.addInput(&input);
            if !session.canAddOutput(&output) {
                return Err(closed);
            }
            session.addOutput(&output);
            session.startRunning();
            let frame = rx.recv_timeout(super::CHILD_LIMIT); // camera_child gives up first
            session.stopRunning();
            frame
        };
        frame.ok().flatten().and_then(|f| crate::fit_jpeg(f.into())).ok_or((NO_CAMERA, NO_FRAME))
    }

    #[cfg(test)]
    mod tests {
        /// AVFoundation raises an exception for a format or a delegate it does not take.
        #[test]
        fn the_frame_output_is_accepted_without_a_camera() {
            let sink = super::FrameSink::new(super::channel().0);
            let output = super::output_to(&sink);
            // SAFETY: a plain getter.
            assert!(unsafe { output.sampleBufferDelegate() }.is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(code: i32, out: &[u8], err: &str) -> String {
        picture(ProcResult { code, out: out.into(), err: err.into() }).unwrap_err().say
    }

    #[test]
    fn failures_become_sentences() {
        for (code, out, err, words) in [
            (2, "", "", "could not open the camera"),
            (2, "", "no frame\n", "no picture"),
            (3, "", "", "not allowed"),
            (3, "", "camera permission refused", "not allowed"),
            (124, "", "timeout", "in time"),
            (-11, "", "Segmentation fault", "stopped working"),
            (0, "", "", "no picture"),
            (0, "not a jpeg", "", "no picture"),
            (2, "", "not authorized to capture video", "not allowed"),
        ] {
            let say = said(code, out.as_bytes(), err);
            assert!(say.contains(words), "{code} {err}: {say}");
        }
    }

    #[test]
    fn a_good_frame_survives_stderr_chatter() {
        let done = ProcResult { code: 0, out: b"\xff\xd8x".into(), err: "permission".into() };
        assert_eq!(picture(done).unwrap(), b"\xff\xd8x");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_parent_runs_itself_as_the_child() {
        use crate::tests::{ProcFn, service};
        use alfred_core::services::Vision;
        use alfred_core::testkit::TestBed;
        let bed = TestBed::new();
        let proc = ProcFn(|c: &Cmd| {
            let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
            assert_eq!((c.argv.clone(), c.timeout_s), (vec![exe, "--camera-grab".into(), "2".into()], 6.0));
            ProcResult { code: 0, out: b"\xff\xd8x".into(), err: String::new() }
        });
        bed.core.config.set("camera_index", 2.into()).unwrap();
        let shot = service(&bed, std::sync::Arc::new(proc)).camera().unwrap();
        assert_eq!((shot.jpeg, shot.note.as_str()), (b"\xff\xd8x".to_vec(), NOTE));
    }

    #[test]
    fn camera_rows_lose_their_padding() {
        let data = [1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 7, 8, 9, 0, 10, 11, 12, 0, 9, 9];
        let image = from_bgra(&data, 2, 2, 10).unwrap();
        assert_eq!(image.into_raw(), [3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]);
        assert!(from_bgra(&data, 2, 3, 10).is_none() && from_bgra(&data, 3, 1, 10).is_none());
    }
}
