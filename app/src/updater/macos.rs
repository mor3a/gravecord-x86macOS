//! The packaged macOS app uses Sparkle's native updater and standard dialogs.
//! Loading the embedded framework at runtime keeps source and capture builds usable without it.

use super::Channel;
use anyhow::{Context, Result, bail};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{DefinedClass, MainThreadOnly, class, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSString};
use std::cell::OnceCell;
use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::ptr;

struct FeedUrls {
    stable: Retained<NSString>,
    nightly: Retained<NSString>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FeedUrls]
    struct UpdateDelegate;

    impl UpdateDelegate {
        // SPUUpdaterDelegate's optional dynamic appcast selector.
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed_url(&self, _updater: &AnyObject) -> Retained<NSString> {
            match super::channel() {
                Channel::Stable => self.ivars().stable.clone(),
                Channel::Nightly => self.ivars().nightly.clone(),
            }
        }
    }
);

struct Sparkle {
    _controller: Retained<AnyObject>,
    _delegate: Retained<UpdateDelegate>,
    updater: Retained<AnyObject>,
}

thread_local! {
    static SPARKLE: OnceCell<Sparkle> = const { OnceCell::new() };
}

impl Sparkle {
    fn load(mtm: MainThreadMarker) -> Result<Option<Self>> {
        let exe = std::env::current_exe().context("locating the Gravecord executable")?;
        let Some(contents) = exe.parent().and_then(|path| path.parent()) else {
            return Ok(None);
        };
        let framework = contents.join("Frameworks/Sparkle.framework/Sparkle");
        if !framework.is_file() {
            return Ok(None);
        }

        let bundle: *mut AnyObject = unsafe { msg_send![class!(NSBundle), mainBundle] };
        let read_setting = |key: &str| -> Result<Retained<NSString>> {
            let name = NSString::from_str(key);
            let value: Option<Retained<NSString>> =
                unsafe { msg_send![bundle, objectForInfoDictionaryKey: &*name] };
            let value = value.with_context(|| format!("missing {key} in Info.plist"))?;
            super::Policy::STRICT.feed_url(&value.to_string())?;
            Ok(value)
        };
        let urls = FeedUrls {
            stable: read_setting("GravecordStableAppcastURL")?,
            nightly: read_setting("GravecordNightlyAppcastURL")?,
        };

        let path = CString::new(framework.as_os_str().as_bytes())?;
        // Keep the image loaded for the process lifetime once Objective-C has registered its classes.
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let error = unsafe { libc::dlerror() };
            let error = if error.is_null() {
                "unknown loader error".into()
            } else {
                unsafe { CStr::from_ptr(error) }.to_string_lossy()
            };
            bail!("loading Sparkle: {error}");
        }
        let controller_class = AnyClass::get(c"SPUStandardUpdaterController")
            .context("Sparkle did not register SPUStandardUpdaterController")?;
        let delegate: Retained<UpdateDelegate> =
            unsafe { msg_send![super(mtm.alloc::<UpdateDelegate>().set_ivars(urls)), init] };
        let controller: Option<Retained<AnyObject>> = unsafe {
            let allocated: Allocated<AnyObject> = msg_send![controller_class, alloc];
            msg_send![
                allocated,
                initWithStartingUpdater: Bool::NO,
                updaterDelegate: &*delegate,
                userDriverDelegate: ptr::null::<AnyObject>()
            ]
        };
        let controller = controller.context("creating the Sparkle updater controller")?;
        let updater: Retained<AnyObject> = unsafe { msg_send![&*controller, updater] };
        let mut error: *mut AnyObject = ptr::null_mut();
        let started: Bool = unsafe { msg_send![&*updater, startUpdater: &mut error as *mut _] };
        if !started.as_bool() {
            let description: Option<Retained<NSString>> =
                unsafe { msg_send![error, localizedDescription] };
            bail!(
                "starting Sparkle: {}",
                description.map_or_else(|| "unknown error".to_owned(), |text| text.to_string())
            );
        }
        let interval = super::CHECK_INTERVAL.as_secs_f64();
        unsafe { msg_send![&*updater, setUpdateCheckInterval: interval] }
        Ok(Some(Self {
            _controller: controller,
            _delegate: delegate,
            updater,
        }))
    }

    fn background_check(&self) {
        let automatic: Bool = unsafe { msg_send![&*self.updater, automaticallyChecksForUpdates] };
        let busy: Bool = unsafe { msg_send![&*self.updater, sessionInProgress] };
        if automatic.as_bool() && !busy.as_bool() {
            unsafe { msg_send![&*self.updater, checkForUpdatesInBackground] }
        }
    }
}

/// Initializes Sparkle after AppKit has launched and before presenting updater controls.
pub fn start(cx: &mut gpui::App) {
    if crate::storage::is_capture_run() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let sparkle = match Sparkle::load(mtm) {
        Ok(Some(sparkle)) => sparkle,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, "macOS updater unavailable");
            return;
        }
    };
    SPARKLE.with(|slot| {
        let first = slot.set(sparkle).is_ok();
        if first {
            slot.get().expect("Sparkle was set").background_check();
        }
    });
    // Sparkle's release scheduler has a minimum interval of one hour. Supplement it for Nightly.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(super::NIGHTLY_CHECK_INTERVAL)
                .await;
            if super::channel() == Channel::Nightly {
                SPARKLE.with(|slot| {
                    if let Some(sparkle) = slot.get() {
                        sparkle.background_check();
                    }
                });
            }
        }
    })
    .detach();
}

pub fn available() -> bool {
    SPARKLE.with(|slot| slot.get().is_some())
}

/// The installed build number Sparkle compares against appcast versions.
pub fn build_number() -> Option<String> {
    MainThreadMarker::new()?;
    let bundle: *mut AnyObject = unsafe { msg_send![class!(NSBundle), mainBundle] };
    let key = NSString::from_str("CFBundleVersion");
    let value: Option<Retained<NSString>> =
        unsafe { msg_send![bundle, objectForInfoDictionaryKey: &*key] };
    value
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty())
}

/// Reports Sparkle's check timestamp, including checks started outside Settings.
pub fn last_check() -> Option<chrono::DateTime<chrono::Local>> {
    SPARKLE.with(|slot| {
        let sparkle = slot.get()?;
        let date: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*sparkle.updater, lastUpdateCheckDate] };
        let seconds: f64 = unsafe { msg_send![&*date?, timeIntervalSince1970] };
        chrono::DateTime::from_timestamp(seconds as i64, 0)
            .map(|date| date.with_timezone(&chrono::Local))
    })
}

pub fn request_check() -> bool {
    SPARKLE.with(|slot| {
        let Some(sparkle) = slot.get() else {
            return false;
        };
        let allowed: Bool = unsafe { msg_send![&*sparkle.updater, canCheckForUpdates] };
        if allowed.as_bool() {
            unsafe { msg_send![&*sparkle.updater, checkForUpdates] }
        }
        allowed.as_bool()
    })
}

pub fn channel_changed() {
    SPARKLE.with(|slot| {
        if let Some(sparkle) = slot.get() {
            unsafe { msg_send![&*sparkle.updater, resetUpdateCycle] }
        }
    });
}
