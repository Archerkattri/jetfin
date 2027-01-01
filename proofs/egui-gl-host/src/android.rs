//! NativeActivity bootstrap and Android TV remote input.

use std::{
    error::Error,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use jni::{JavaVM, objects::JObject};
use winit::{
    event::WindowEvent,
    event_loop::{EventLoop, EventLoopProxy},
    keyboard::{Key, KeyCode, NamedKey, PhysicalKey},
    platform::android::{EventLoopBuilderExtAndroid, activity::AndroidApp},
};

static LIFECYCLE: OnceLock<EventLoopProxy<super::HostEvent>> = OnceLock::new();
static DESTROYING: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_jetfin_tv_JetfinActivity_requestNativeShutdown(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) {
    DESTROYING.store(true, Ordering::Release);
    if let Some(proxy) = LIFECYCLE.get() {
        let _ = proxy.send_event(super::HostEvent::AndroidDestroy);
    }
}

#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    // Do not call `MpvSession::ensure_loopback_proxy_bypass` here: NativeActivity runs
    // inside a JVM that already has runtime threads, so mutating the process environment
    // would violate the single-threaded startup precondition (PB-13). Android app
    // processes do not carry libcurl's process-wide proxy environment; the relay stays on
    // loopback and is reached directly.
    if let Err(error) = run(app) {
        super::report_error(format!("Jetfin TV could not start: {error}"));
    }
}

fn run(app: AndroidApp) -> Result<(), Box<dyn Error>> {
    let files_dir = app
        .internal_data_path()
        .ok_or("Android app storage unavailable")?;
    kattri_platform::app_dirs::initialize_android(files_dir);

    // SAFETY: NativeActivity supplies the live process JVM and global activity reference.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    #[cfg(any(target_arch = "arm", target_arch = "x86_64"))]
    // SAFETY: NativeActivity's JavaVM lives for the entire app process.
    unsafe {
        super::MpvLibrary::set_android_vm(app.vm_as_ptr().cast());
    }
    vm.attach_current_thread(|env| {
        let raw_activity = app.activity_as_ptr().cast();
        // SAFETY: NativeActivity keeps the global reference alive while this thread runs.
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw_activity) }?;
        let activity = env.new_local_ref(&*activity)?;
        rustls_platform_verifier::android::init_with_env(env, activity)
    })?;
    let event_loop = EventLoop::with_user_event().with_android_app(app).build()?;
    let _ = LIFECYCLE.set(event_loop.create_proxy());
    if DESTROYING.load(Ordering::Acquire) {
        return Ok(());
    }
    super::run_host(event_loop)
}

pub(super) fn set_screen_awake(
    event_loop: &winit::event_loop::ActiveEventLoop,
    current: &mut bool,
    awake: bool,
) {
    use jni::{JValue, jni_sig, jni_str};
    use winit::platform::android::ActiveEventLoopExtAndroid;
    if *current == awake {
        return;
    }
    // poll_events holds AndroidApp's read lock across callbacks. Calling
    // set_window_flags here would wait forever for the corresponding write lock.
    let app = event_loop.android_app();
    // SAFETY: the JVM and global activity reference live through this event callback.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let raw = app.activity_as_ptr().cast();
        // SAFETY: borrow NativeActivity's global reference only for this call.
        let activity = unsafe { env.as_cast_raw::<JObject>(&raw) }?;
        env.call_method(
            &*activity,
            jni_str!("setPlaybackAwake"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(awake)],
        )?;
        Ok(())
    });
    if result.is_err() {
        super::report_warning("Could not update the Android display timeout".to_owned());
    }
    *current = awake;
}

pub fn map_remote_keys(mut event: WindowEvent, browsing: bool) -> WindowEvent {
    if let WindowEvent::KeyboardInput { event, .. } = &mut event {
        let mapped = match event.logical_key {
            Key::Named(NamedKey::BrowserBack | NamedKey::GoBack) => Some((NamedKey::Escape, KeyCode::Escape)),
            Key::Named(NamedKey::MediaRewind) if browsing => Some((NamedKey::PageUp, KeyCode::PageUp)),
            Key::Named(NamedKey::MediaFastForward) if browsing => Some((NamedKey::PageDown, KeyCode::PageDown)),
            _ => None,
        };
        if let Some((logical, physical)) = mapped {
            event.logical_key = Key::Named(logical);
            event.physical_key = PhysicalKey::Code(physical);
        }
    }
    event
}

/// Winit's Window follows the activity, but the native handle changes on resume.
/// Keep the EGL context, egui textures, API worker and navigation together.
pub(super) fn restore_surface(host: &mut super::GlHost<'_>) -> Result<(), Box<dyn Error>> {
    use glutin::{
        config::GetGlConfig,
        context::PossiblyCurrentGlContext,
        display::GlDisplay,
        surface::{SurfaceAttributesBuilder, WindowSurface},
    };
    use winit::raw_window_handle::HasWindowHandle;

    let size = host.window.inner_size();
    let (width, height) = super::nonzero_size(size);
    let attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
        host.window.window_handle()?.as_raw(),
        width,
        height,
    );
    let parts = &host.parts;
    // SAFETY: resumed supplies a fresh native window, released again on suspend.
    let surface = unsafe {
        parts
            .display
            .create_window_surface(&parts.context.config(), &attrs)?
    };
    parts.context.make_current(&surface)?;
    parts.surface.replace(Some(surface));
    host.resize(size);
    Ok(())
}
