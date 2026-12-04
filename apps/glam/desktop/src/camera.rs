//! Camera Live View: the Mac's cameras as replaceable Rune Pixels, at most
//! 640x480 RGBA.
//!
//! Nothing here starts on its own. devices only lists what AVFoundation offers;
//! Camera::start is the single place a capture session is opened, and it is
//! meant for an explicit "open camera" action. The first such call in a fresh
//! install asks macOS for camera access; listing devices never prompts.
//! Capture keeps only the latest frame: AVFoundation discards late frames and
//! the sample delegate writes each delivered frame straight into the shared
//! Pixels, so a slow interface can never build a queue of stale frames.
//!
//! The interface should redraw while a camera is running. Camera::status
//! reports the frame counter and any failure the session hit (a runtime error
//! or the device being unplugged), so a UI timer can skip redraws when frames
//! did not change and show the error when it did.

/// A camera the system offers to this app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraDevice {
    /// Stable AVFoundation unique ID, safe to keep between launches.
    pub id: String,
    /// The name a person recognises, such as "FaceTime HD Camera".
    pub name: String,
}

/// What a running camera is doing, for the interface to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraStatus {
    /// Whether the capture session is running. False after stop, a runtime
    /// error, or the device being disconnected.
    pub running: bool,
    /// Frames published through Pixels since start. A UI timer can compare it
    /// with the last value it drew.
    pub frames: u64,
    /// The size of the latest published frame, zero before the first one.
    pub width: u32,
    pub height: u32,
    /// The last fatal problem, if any. Human-readable and already phrased for
    /// the interface; it stays set after the camera stops.
    pub error: Option<String>,
}

/// A running camera. Dropping it stops capture.
pub struct Camera {
    inner: platform::CameraInner,
}

impl Camera {
    /// Opens device_id (from devices) and publishes its latest frame into
    /// pixels at no more than 640x480.
    ///
    /// Call this only from an explicit user action: opening a camera turns on
    /// the camera indicator and may show the system permission prompt.
    pub fn start(device_id: &str, pixels: rune::Pixels) -> Result<Camera, String> {
        platform::start(device_id, pixels).map(|inner| Camera { inner })
    }

    /// Stops capture and releases the camera. Safe to call more than once.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// The current state, including the frame counter and any error.
    pub fn status(&self) -> CameraStatus {
        self.inner.status()
    }

    /// A cheap shortcut for status().frames while a UI polls for new frames.
    pub fn frames(&self) -> u64 {
        self.inner.frames()
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

/// Cameras currently available, in the order AVFoundation lists them.
///
/// This does not open a camera or ask for permission.
pub fn devices() -> Result<Vec<CameraDevice>, String> {
    platform::devices()
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::thread;
    use std::time::Duration;

    use block2::RcBlock;
    use dispatch2::{DispatchQueue, DispatchRetained};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject};
    use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
        AVCaptureDeviceWasDisconnectedNotification, AVCaptureOutput, AVCaptureSession,
        AVCaptureSessionErrorKey, AVCaptureSessionPreset640x480,
        AVCaptureSessionRuntimeErrorNotification, AVCaptureVideoDataOutput,
        AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType, AVMediaTypeVideo,
    };
    use objc2_core_media::CMSampleBuffer;
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
        CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
    };
    use objc2_foundation::{
        NSDictionary, NSError, NSNotification, NSNotificationCenter, NSNumber, NSObject,
        NSObjectProtocol, NSString,
    };
    use rune::Pixels;

    use super::{CameraDevice, CameraStatus};

    /// The largest frame a camera publishes. Frames are scaled down to fit.
    const MAX_WIDTH: u32 = 640;
    const MAX_HEIGHT: u32 = 480;

    /// How long startRunning gets before the camera is declared stuck.
    const START_TIMEOUT: Duration = Duration::from_secs(10);

    /// How long a first-use permission request waits for its answer. Only the
    /// camera worker blocks here, never the interface, and the bound keeps a
    /// Stop or quit from waiting on a prompt nobody answered.
    const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(15);

    /// The message for a camera permission macOS reports as denied.
    fn access_off() -> String {
        "Camera access is off. Enable it for this app in System Settings, Privacy & \
         Security, Camera, then open the camera again."
            .into()
    }

    /// The state the capture queue and the interface share.
    struct Shared {
        status: Mutex<CameraStatus>,
    }

    impl Shared {
        fn new() -> Arc<Shared> {
            Arc::new(Shared {
                status: Mutex::new(CameraStatus::default()),
            })
        }

        fn lock(&self) -> MutexGuard<'_, CameraStatus> {
            // A panic elsewhere must not take the camera state with it.
            self.status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        fn running(&self) {
            let mut status = self.lock();
            status.running = true;
            status.error = None;
        }

        fn failed(&self, message: impl Into<String>) {
            let mut status = self.lock();
            status.running = false;
            if status.error.is_none() {
                status.error = Some(message.into());
            }
        }

        fn stopped(&self) {
            self.lock().running = false;
        }

        fn status(&self) -> CameraStatus {
            self.lock().clone()
        }
    }

    pub(super) struct CameraInner {
        // Taken by stop, so the session, delegate and observers are dropped
        // exactly once.
        capture: Mutex<Option<Capture>>,
        shared: Arc<Shared>,
    }

    pub(super) fn devices() -> Result<Vec<CameraDevice>, String> {
        Ok(video_devices()?
            .iter()
            .map(|device| CameraDevice {
                id: unsafe { device.uniqueID() }.to_string(),
                name: unsafe { device.localizedName() }.to_string(),
            })
            .collect())
    }

    /// Every device AVFoundation offers as a video source. The deprecated call
    /// is deliberate: it is the one that works on every macOS this app
    /// supports and still lists Continuity and USB cameras.
    #[allow(deprecated)]
    fn video_devices() -> Result<Retained<objc2_foundation::NSArray<AVCaptureDevice>>, String> {
        let media = unsafe { AVMediaTypeVideo }
            .ok_or_else(|| "AVFoundation did not provide its video media type.".to_string())?;
        Ok(unsafe { AVCaptureDevice::devicesWithMediaType(media) })
    }

    /// The permission gate before any capture session is built. Only an
    /// explicit start reaches this, so listing cameras cannot prompt.
    fn authorize(media: &AVMediaType) -> Result<(), String> {
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) } {
            AVAuthorizationStatus::Authorized => Ok(()),
            AVAuthorizationStatus::NotDetermined => request_access(media),
            AVAuthorizationStatus::Restricted => Err(
                "Camera access is restricted on this Mac. Ask the person who manages it to \
                 allow this app to use the camera."
                    .into(),
            ),
            _ => Err(access_off()),
        }
    }

    /// Asks macOS for camera access the first time this app needs it.
    ///
    /// requestAccessForMediaType returns at once and calls its block on an
    /// arbitrary queue, so this camera worker thread waits for the answer. A
    /// late answer after the wait is harmless: the receiver is gone and the
    /// block's send fails quietly.
    fn request_access(media: &AVMediaType) -> Result<(), String> {
        let (answer_tx, answer_rx) = mpsc::channel();
        let handler = RcBlock::new(move |granted: Bool| {
            let _sent = answer_tx.send(granted.as_bool());
        });
        // SAFETY: the block matches the method's completion signature and only
        // sends the granted flag to the waiting thread.
        unsafe {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &handler);
        }
        match answer_rx.recv_timeout(AUTHORIZATION_TIMEOUT) {
            Ok(true) => Ok(()),
            Ok(false) => Err(access_off()),
            Err(_) => Err(
                "Camera access is still waiting for an answer. Choose Allow for this app in \
                 the system request, then open the camera again."
                    .into(),
            ),
        }
    }

    pub(super) fn start(device_id: &str, pixels: Pixels) -> Result<CameraInner, String> {
        let media = unsafe { AVMediaTypeVideo }
            .ok_or_else(|| "AVFoundation did not provide its video media type.".to_string())?;
        authorize(media)?;

        let device = find_device(device_id)?;
        let name = unsafe { device.localizedName() }.to_string();
        let input = unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) }.map_err(
            |error| {
                format!(
                    "Could not open {name:?}: {}. Check camera access in System Settings.",
                    error.localizedDescription()
                )
            },
        )?;
        let session = unsafe { AVCaptureSession::new() };
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        let shared = Shared::new();

        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        // SAFETY: CFString is toll-free bridged with NSString.
        let key: &NSString =
            unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString) };
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[&*format]);
        unsafe {
            output.setVideoSettings(Some(&settings));
            // The interface only ever needs the newest frame; let AVFoundation
            // discard anything the delegate has not picked up yet.
            output.setAlwaysDiscardsLateVideoFrames(true);
        }

        let delegate = VideoDelegate::new(pixels, shared.clone());
        let queue = DispatchQueue::new("rune.camera", None);
        unsafe {
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&queue),
            );
        }

        unsafe {
            session.beginConfiguration();
            if session.canSetSessionPreset(AVCaptureSessionPreset640x480) {
                session.setSessionPreset(AVCaptureSessionPreset640x480);
            }
        }
        let added = unsafe { session.canAddInput(&input) && session.canAddOutput(&output) };
        if added {
            unsafe {
                session.addInput(&input);
                session.addOutput(&output);
            }
        }
        unsafe { session.commitConfiguration() };
        if !added {
            return Err(format!("{name:?} cannot be added to a capture session."));
        }

        let observers = watch(&session, &device, &shared);
        if let Err(error) = start_session(&session) {
            unwatch(&observers);
            return Err(shared.status().error.unwrap_or(error));
        }
        if !unsafe { session.isRunning() } {
            let error = shared
                .status()
                .error
                .unwrap_or_else(|| format!("{name:?} did not start."));
            unsafe { session.stopRunning() };
            unwatch(&observers);
            return Err(error);
        }
        shared.running();
        Ok(CameraInner {
            capture: Mutex::new(Some(Capture {
                session,
                _delegate: delegate,
                _queue: queue,
                observers,
                shared: shared.clone(),
            })),
            shared,
        })
    }

    impl CameraInner {
        pub(super) fn stop(&self) {
            let capture = self
                .capture
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(capture) = capture {
                capture.stop();
            } else {
                self.shared.stopped();
            }
        }

        pub(super) fn status(&self) -> CameraStatus {
            self.shared.status()
        }

        pub(super) fn frames(&self) -> u64 {
            self.shared.lock().frames
        }
    }

    fn find_device(device_id: &str) -> Result<Retained<AVCaptureDevice>, String> {
        let found = video_devices()?;
        found
            .iter()
            .find(|device| unsafe { device.uniqueID() }.to_string() == device_id)
            .ok_or_else(|| {
                let mut names: Vec<String> = found
                    .iter()
                    .map(|device| unsafe { device.localizedName() }.to_string())
                    .collect();
                names.dedup();
                if names.is_empty() {
                    "No camera is available.".to_string()
                } else {
                    format!(
                        "The selected camera is not available. Cameras: {}.",
                        names.join(", ")
                    )
                }
            })
    }

    /// startRunning blocks while the camera starts, so it runs on its own
    /// thread; the thread is joined here, even when it is slow.
    fn start_session(session: &Retained<AVCaptureSession>) -> Result<(), String> {
        let (done_tx, done_rx) = mpsc::channel();
        let starter = SendSession(session.clone());
        let spawned = thread::Builder::new()
            .name("rune-camera-start".into())
            .spawn(move || {
                starter.start();
                let _sent = done_tx.send(());
            })
            .map_err(|error| format!("Could not start the camera thread: {error}"))?;

        let finished = done_rx.recv_timeout(START_TIMEOUT).is_ok();
        if !finished {
            // Unblocks startRunning, so the thread can be joined instead of
            // left behind.
            unsafe { session.stopRunning() };
        }
        let joined = spawned.join();
        if !finished {
            return Err(format!(
                "The camera did not start within {} seconds.",
                START_TIMEOUT.as_secs()
            ));
        }
        if joined.is_err() {
            return Err("The camera start thread failed.".into());
        }
        Ok(())
    }

    /// Carries the session to the startup thread. AVCaptureSession is
    /// documented as usable from any thread, but objc2 leaves it non-Send.
    struct SendSession(Retained<AVCaptureSession>);

    // SAFETY: AVFoundation synchronizes a session internally and supports
    // starting and stopping it from any thread; this wrapper owns the only
    // handle used during startup.
    unsafe impl Send for SendSession {}

    impl SendSession {
        fn start(self) {
            unsafe { self.0.startRunning() };
        }
    }

    struct Capture {
        session: Retained<AVCaptureSession>,
        // The capture output holds its delegate weakly, so keep both alive
        // until the session has stopped.
        _delegate: Retained<VideoDelegate>,
        _queue: DispatchRetained<DispatchQueue>,
        observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
        shared: Arc<Shared>,
    }

    // SAFETY: AVCaptureSession, its output and the dispatch queue are usable
    // from any thread (AVFoundation synchronizes internally). The delegate
    // only runs on queue, and its ivars are a thread-safe Pixels and the
    // shared status behind a Mutex. Every Retained handle stays owned here.
    unsafe impl Send for Capture {}

    impl Capture {
        fn stop(self) {
            unwatch(&self.observers);
            unsafe { self.session.stopRunning() };
            self.shared.stopped();
        }
    }

    type Observer = Retained<ProtocolObject<dyn NSObjectProtocol>>;

    /// Report a session runtime error or the device disconnecting to shared.
    fn watch(
        session: &AVCaptureSession,
        device: &AVCaptureDevice,
        shared: &Arc<Shared>,
    ) -> Vec<Observer> {
        let center = NSNotificationCenter::defaultCenter();
        let on_error = RcBlock::new({
            let shared = shared.clone();
            move |note: NonNull<NSNotification>| {
                let note = unsafe { note.as_ref() };
                let reason = note
                    .userInfo()
                    .and_then(|info| info.objectForKey(unsafe { AVCaptureSessionErrorKey }))
                    .and_then(|error| error.downcast::<NSError>().ok())
                    .map(|error| error.localizedDescription().to_string())
                    .unwrap_or_else(|| "The camera session failed.".into());
                shared.failed(reason);
            }
        });
        let on_disconnect = RcBlock::new({
            let shared = shared.clone();
            move |_note: NonNull<NSNotification>| {
                shared.failed("The camera was disconnected.");
            }
        });
        unsafe {
            vec![
                center.addObserverForName_object_queue_usingBlock(
                    Some(AVCaptureSessionRuntimeErrorNotification),
                    Some(session),
                    None,
                    &on_error,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(AVCaptureDeviceWasDisconnectedNotification),
                    Some(device),
                    None,
                    &on_disconnect,
                ),
            ]
        }
    }

    fn unwatch(observers: &[Observer]) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in observers {
            let observer: &AnyObject = observer.as_ref();
            unsafe { center.removeObserver(observer) };
        }
    }

    struct DelegateIvars {
        pixels: Pixels,
        shared: Arc<Shared>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and VideoDelegate
        // implements no Drop.
        #[unsafe(super(NSObject))]
        #[name = "AmaranRuneCameraOutput"]
        #[ivars = DelegateIvars]
        struct VideoDelegate;

        unsafe impl NSObjectProtocol for VideoDelegate {}

        unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for VideoDelegate {
            #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
            fn did_output(
                &self,
                _output: &AVCaptureOutput,
                sample: &CMSampleBuffer,
                _connection: &AVCaptureConnection,
            ) {
                let Some(image) = (unsafe { sample.image_buffer() }) else {
                    return;
                };
                publish(&self.ivars().pixels, &self.ivars().shared, &image);
            }
        }
    );

    impl VideoDelegate {
        fn new(pixels: Pixels, shared: Arc<Shared>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(DelegateIvars { pixels, shared });
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Unlocks the pixel buffer's base address even on an early return.
    struct Locked<'a>(&'a CVPixelBuffer);

    impl Drop for Locked<'_> {
        fn drop(&mut self) {
            unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::empty()) };
        }
    }

    /// Copies the newest frame into pixels as opaque RGBA, scaled to fit
    /// 640x480. Runs on the camera queue with one frame at a time.
    fn publish(pixels: &Pixels, shared: &Shared, image: &CVPixelBuffer) {
        if CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA {
            shared.failed("The camera does not deliver the expected BGRA frames.");
            return;
        }
        let (source_width, source_height) =
            (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
        if source_width == 0 || source_height == 0 {
            return;
        }
        let row_bytes = CVPixelBufferGetBytesPerRow(image);
        if row_bytes < source_width * 4 {
            return;
        }
        if unsafe { CVPixelBufferLockBaseAddress(image, CVPixelBufferLockFlags::empty()) }
            != kCVReturnSuccess
        {
            return;
        }
        let _locked = Locked(image);
        let base = CVPixelBufferGetBaseAddress(image).cast::<u8>();
        if base.is_null() {
            return;
        }
        // SAFETY: the lock above keeps the buffer's memory valid and stable
        // for the whole copy, and CoreVideo guarantees row_bytes * height
        // bytes from the base address of a locked image buffer.
        let source = unsafe { std::slice::from_raw_parts(base, row_bytes * source_height) };

        let (width, height) = fit(source_width, source_height);
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height as usize {
            let source_row = (y * source_height) / height as usize * row_bytes;
            for x in 0..width as usize {
                let source_x = (x * source_width) / width as usize;
                let at = source_row + source_x * 4;
                // BGRA in, RGBA out. Camera frames are opaque; ignore the
                // device's alpha channel.
                rgba.extend_from_slice(&[source[at + 2], source[at + 1], source[at], 255]);
            }
        }
        pixels.set(width, height, rgba);
        let mut status = shared.lock();
        status.frames = status.frames.wrapping_add(1);
        status.width = width;
        status.height = height;
    }

    fn fit(source_width: usize, source_height: usize) -> (u32, u32) {
        let scale = (MAX_WIDTH as f64 / source_width as f64)
            .min(MAX_HEIGHT as f64 / source_height as f64)
            .min(1.0);
        (
            ((source_width as f64 * scale) as u32).max(1),
            ((source_height as f64 * scale) as u32).max(1),
        )
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::sync::{Arc, Mutex};

    use rune::Pixels;

    use super::{CameraDevice, CameraStatus};

    const UNAVAILABLE: &str = "Camera capture is only available on macOS.";

    pub(super) struct CameraInner {
        status: Arc<Mutex<CameraStatus>>,
    }

    pub(super) fn devices() -> Result<Vec<CameraDevice>, String> {
        Err(UNAVAILABLE.into())
    }

    pub(super) fn start(_device_id: &str, _pixels: Pixels) -> Result<CameraInner, String> {
        Err(UNAVAILABLE.into())
    }

    impl CameraInner {
        pub(super) fn stop(&self) {
            self.status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .running = false;
        }

        pub(super) fn status(&self) -> CameraStatus {
            self.status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }

        pub(super) fn frames(&self) -> u64 {
            self.status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .frames
        }
    }
}
