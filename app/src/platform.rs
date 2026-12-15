//! Android platform bridges: data directory, intents, clipboard, Wi-Fi state,
//! system dark mode, device model, in-app video player launch and basic local
//! notifications.
//!
//! # Wiring
//!
//! `android_main` must call [`init`] with the `slint::android::AndroidApp`
//! **before** `slint::android::init(app)` consumes it:
//!
//! ```ignore
//! fn android_main(app: slint::android::AndroidApp) {
//!     if let Err(error) = fokus::platform::init(&app) {
//!         eprintln!("Fokus: platform bridge init failed: {error}");
//!     }
//!     slint::android::init(app).expect("failed to initialise the Slint Android backend");
//!     if let Err(error) = app_ui::run_app() {
//!         eprintln!("Fokus: event loop failed: {error}");
//!     }
//! }
//! ```
//!
//! If `AndroidApp` has already been moved (for example, after
//! `slint::android::init(app)`), either clone it beforehand with
//! [`init_with_app`], or capture `vm_as_ptr()`/`activity_as_ptr()` first and call
//! the unsafe [`init_with_ptrs`]. [`init`] copies the Activity into an owned JNI
//! global reference, so it stays valid after `AndroidApp` is consumed.
//!
//! [`shutdown`] releases the saved references (for example when the Activity is
//! destroyed). Calling [`init`] again on Activity recreation replaces the saved
//! state. If [`shutdown`] is not called, the old global reference is released on
//! the next [`init`] or when the process exits.
//!
//! # Android manifest requirements (not declared by this file)
//!
//! Add these `[[package.metadata.android.uses_permission]]` entries to
//! `app/Cargo.toml`:
//!
//! * `android.permission.ACCESS_NETWORK_STATE` — needed by
//!   [`is_wifi_connected`]/[`wifi_connected`]. Without it the connectivity query
//!   throws `SecurityException`; [`wifi_connected`] then returns `None` and
//!   [`is_wifi_connected`] conservatively returns `false`.
//! * `android.permission.POST_NOTIFICATIONS` — needed on Android 13+ for
//!   [`request_notification_permission`] and for notifications to be shown at
//!   all. Without it the permission request cannot grant notifications and
//!   [`show_notification`] returns [`PlatformError::NotificationsDisabled`].
//!
//! `INTERNET` is already declared in `app/Cargo.toml`.
//!
//! # Threading
//!
//! Every call attaches the calling thread to the process JavaVM through
//! `jni` 0.22 and works only with the saved Activity global reference and
//! framework classes. No blocking hop to the Java main thread is performed:
//! `startActivity`, `ClipboardManager`, `ConnectivityManager` and
//! `NotificationManager` are binder/context calls that Android permits off the
//! main thread. This keeps the Slint event loop responsive. Re-check
//! `notifications_enabled()` after `request_notification_permission()` returns
//! to the foreground, because the system permission dialog delivers its result
//! asynchronously through the Activity callback (which this bridge does not
//! observe).
//!
//! # Privacy
//!
//! This module never reads or attaches tokens, server addresses, feed contents
//! or credentials. Callers must keep tokens out of `share_text`, `send_email`
//! and notification text.
//!
//! # Verification status
//!
//! Compile-checked only for `x86_64-linux-android`; not run on an emulator or a
//! real device. See the hand-off notes for the unverified runtime items.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use jni::errors::Error as JniError;
use jni::objects::{JObject, JObjectArray, JString};
use jni::refs::Global;
use jni::{Env, JavaVM, JValue, jni_sig, jni_str};
use slint::android::AndroidApp;

/// Notification channel used for new-article notifications.
///
/// The channel is created lazily on the first successful
/// [`show_notification`] call. Importance is the Android default; the system
/// (and the user's channel settings) still controls sound, vibration and Do Not
/// Disturb. App-level "汇总 / 每篇" and quiet-hours policy live in the UI layer.
pub const NEW_ARTICLES_CHANNEL_ID: &str = "fokus_new_articles";
/// User-visible name of [`NEW_ARTICLES_CHANNEL_ID`].
pub const NEW_ARTICLES_CHANNEL_NAME: &str = "新文章";

const NEW_ARTICLES_CHANNEL_DESCRIPTION: &str = "Fokus 发现新文章时的提醒";
/// Optional monochrome status-bar icon expected at `android-res/drawable/ic_stat_fokus`.
/// When absent, a system info icon is used so notifications never crash.
const NOTIFICATION_SMALL_ICON_NAME: &str = "ic_stat_fokus";

const ACTION_VIEW: &str = "android.intent.action.VIEW";
const ACTION_SEND: &str = "android.intent.action.SEND";
const ACTION_SENDTO: &str = "android.intent.action.SENDTO";
const EXTRA_TEXT: &str = "android.intent.extra.TEXT";
const EXTRA_SUBJECT: &str = "android.intent.extra.SUBJECT";

/// Explicit component of the in-app Java `VideoView` player.
///
/// Keep these in sync with `app/Cargo.toml` (`[package.metadata.android] package`)
/// and `app/java/com/fokus/reader/PlayerActivity.java`. No application class is
/// looked up with `FindClass`; the explicit component is passed to
/// `Intent.setClassName` so the framework resolves it in the app's own package.
const PLAYER_PACKAGE: &str = "com.fokus.reader";
const PLAYER_ACTIVITY_CLASS: &str = "com.fokus.reader.PlayerActivity";
const EXTRA_VIDEO_URL: &str = "video_url";
const EXTRA_FALLBACK_URL: &str = "fallback_url";
const EXTRA_TITLE: &str = "title";

/// `Intent.FLAG_ACTIVITY_NEW_TASK`.
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
/// `NetworkCapabilities.TRANSPORT_WIFI`.
const TRANSPORT_WIFI: i32 = 1;
/// `NotificationManager.IMPORTANCE_DEFAULT`.
const IMPORTANCE_DEFAULT: i32 = 3;
/// `NotificationManager.IMPORTANCE_NONE` (channel blocked by the user).
const IMPORTANCE_NONE: i32 = 0;
/// `PendingIntent.FLAG_UPDATE_CURRENT`.
const PENDING_INTENT_FLAG_UPDATE_CURRENT: i32 = 0x0800_0000;
/// `PendingIntent.FLAG_IMMUTABLE` (API 23+, safe for targetSdk 35).
const PENDING_INTENT_FLAG_IMMUTABLE: i32 = 0x0400_0000;

const SETTINGS_ACTION_APP_NOTIFICATION_SETTINGS: &str =
    "android.settings.APP_NOTIFICATION_SETTINGS";
const SETTINGS_ACTION_APPLICATION_DETAILS: &str =
    "android.settings.APPLICATION_DETAILS_SETTINGS";
const SETTINGS_EXTRA_APP_PACKAGE: &str = "android.provider.extra.APP_PACKAGE";

/// `Build.VERSION_CODES.TIRAMISU` (Android 13, first runtime notification permission).
const SDK_INT_TIRAMISU: i32 = 33;
const PERMISSION_POST_NOTIFICATIONS: &str = "android.permission.POST_NOTIFICATIONS";
/// `PackageManager.PERMISSION_GRANTED`.
const PERMISSION_GRANTED: i32 = 0;
/// Arbitrary request code for the notification runtime-permission dialog.
/// The result is not observed by this module; re-check [`notifications_enabled`].
const NOTIFICATION_PERMISSION_REQUEST_CODE: i32 = 1001;

type JniResult<T> = jni::errors::Result<T>;

/// Errors returned by the platform bridge.
///
/// Messages never contain Miniflux tokens or other credentials: this module
/// never receives them. [`PlatformError::NoEmailApp`] is the signal for the UI
/// to keep the feedback text and offer the copy fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformError {
    /// [`init`] has not been called (or [`shutdown`] cleared the state).
    NotInitialized,
    /// The URL could not be parsed or has no host.
    InvalidUrl(String),
    /// [`open_url`] only accepts `http` and `https` URLs.
    UnsupportedScheme(String),
    /// A required argument was empty or otherwise unusable.
    InvalidArgument(&'static str),
    /// No Activity can handle the intent (for example no browser / no settings screen).
    NoHandler(&'static str),
    /// No mail application handles `mailto:`; the UI should offer the copy fallback.
    NoEmailApp,
    /// Notifications are disabled or the `POST_NOTIFICATIONS` permission is not granted.
    NotificationsDisabled,
    /// Android rejected the operation with a `SecurityException` (usually a missing permission).
    PermissionDenied(&'static str),
    /// A JNI call failed before/without a Java exception (for example a missing class).
    Jni {
        operation: &'static str,
        message: String,
    },
    /// A Java exception was caught and cleared; no pending exception is left behind.
    JavaException {
        operation: &'static str,
        class: String,
        message: String,
    },
}

impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInitialized => write!(f, "平台桥接尚未初始化"),
            Self::InvalidUrl(reason) => write!(f, "链接无效：{reason}"),
            Self::UnsupportedScheme(scheme) => {
                write!(f, "不支持的链接协议：{scheme}（仅支持 http/https）")
            }
            Self::InvalidArgument(reason) => write!(f, "参数无效：{reason}"),
            Self::NoHandler(operation) => {
                write!(f, "没有可处理该操作的应用（{}）", operation_label(operation))
            }
            Self::NoEmailApp => write!(f, "未找到可用的邮件应用，请复制内容后手动发送"),
            Self::NotificationsDisabled => write!(f, "系统通知未开启或未授权"),
            Self::PermissionDenied(operation) => {
                write!(f, "缺少执行该操作所需的权限（{}）", operation_label(operation))
            }
            Self::Jni {
                operation,
                message,
            } => write!(
                f,
                "Android 平台调用失败（{}）：{message}",
                operation_label(operation)
            ),
            Self::JavaException {
                operation,
                class,
                message,
            } => {
                if message.is_empty() {
                    write!(f, "Android 平台异常（{}）：{class}", operation_label(operation))
                } else {
                    write!(
                        f,
                        "Android 平台异常（{}）：{class}: {message}",
                        operation_label(operation)
                    )
                }
            }
        }
    }
}

impl std::error::Error for PlatformError {}

fn operation_label(operation: &str) -> &'static str {
    match operation {
        "init" => "初始化平台桥接",
        "open_url" => "打开链接",
        "play_video" => "启动应用内播放器",
        "share_text" => "调用系统分享",
        "send_email" => "打开邮件应用",
        "copy_to_clipboard" => "复制到剪贴板",
        "wifi" => "检测 Wi-Fi 连接",
        "system_dark_mode" => "查询系统深浅色",
        "device_model" => "读取设备型号",
        "notifications_enabled" => "检查通知状态",
        "request_notification_permission" => "请求通知权限",
        "open_notification_settings" => "打开通知设置",
        "show_notification" => "发送通知",
        _ => "平台调用",
    }
}

/// Saved process/Activity state.
///
/// `activity` is an owned JNI global reference created in [`init`], so it is not
/// tied to the lifetime of the `AndroidApp` value that Slint consumes.
struct PlatformState {
    vm: JavaVM,
    activity: Global<JObject<'static>>,
    data_dir: Option<PathBuf>,
}

static STATE: RwLock<Option<Arc<PlatformState>>> = RwLock::new(None);

/// Saves the JavaVM, an owned Activity global reference and the app's internal
/// data directory.
///
/// Call this from `android_main` **before** `slint::android::init(app)` consumes
/// `app`. `AndroidApp` is cheaply cloneable, so calling this after Slint init is
/// also possible if the app was cloned first ([`init_with_app`]). Calling it
/// again replaces the previous state (Activity recreation).
///
/// This function only needs the current thread to be attached (or attachable)
/// to the JVM; it does not require Slint to be initialized yet.
pub fn init(app: &AndroidApp) -> Result<(), PlatformError> {
    // SAFETY: both pointers come from the live AndroidApp. `init_with_ptrs`
    // copies the unowned Activity global reference into an owned `Global`
    // before returning, so it outlives the `AndroidApp` value.
    unsafe {
        init_with_ptrs(
            app.vm_as_ptr(),
            app.activity_as_ptr(),
            app.internal_data_path(),
        )
    }
}

/// Alias for [`init`]; useful when the `AndroidApp` was cloned before being
/// moved into `slint::android::init`.
pub fn init_with_app(app: &AndroidApp) -> Result<(), PlatformError> {
    init(app)
}

/// Initializes from raw pointers captured from `AndroidApp`.
///
/// Prefer [`init`]. This entry point exists for the case where `AndroidApp` has
/// already been consumed and only its pointers were kept.
///
/// # Safety
///
/// * `vm_ptr` must be the live process JavaVM pointer returned by
///   `AndroidApp::vm_as_ptr()`.
/// * `activity_ptr` must be an unowned JNI global reference to the current
///   Activity returned by `AndroidApp::activity_as_ptr()`, valid for the
///   duration of this call. This function creates an owned JNI global reference
///   from it, so the caller's reference may be released afterwards.
///
/// Passing dangling or unrelated pointers is undefined behaviour.
pub unsafe fn init_with_ptrs(
    vm_ptr: *mut c_void,
    activity_ptr: *mut c_void,
    data_dir: Option<PathBuf>,
) -> Result<(), PlatformError> {
    if vm_ptr.is_null() {
        return Err(PlatformError::InvalidArgument("JavaVM 指针为空"));
    }
    if activity_ptr.is_null() {
        return Err(PlatformError::InvalidArgument("Activity 指针为空"));
    }

    // SAFETY: the caller guarantees `vm_ptr` is the live process JavaVM.
    let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    let raw_activity = activity_ptr as jni::sys::jobject;

    let activity = vm
        .attach_current_thread(|env| -> JniResult<Global<JObject<'static>>> {
            // SAFETY: `raw_activity` is an unowned global reference valid for
            // this call; we only borrow it to create an owned global reference.
            let activity =
                unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity)? };
            env.new_global_ref(&*activity)
        })
        .map_err(|error| map_jni_error("init", error))?;

    if activity.is_null() {
        return Err(PlatformError::InvalidArgument("Activity 全局引用为空"));
    }

    let new_state = Arc::new(PlatformState {
        vm,
        activity,
        data_dir,
    });
    let old_state = {
        let mut guard = STATE
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.replace(new_state)
    };
    // Drop any previous Activity global reference outside the lock.
    drop(old_state);
    Ok(())
}

/// Releases the saved Activity global reference and clears the data directory.
///
/// Optional: call this when the Activity is destroyed if the process can keep
/// running. Calling [`init`] again also replaces the previous state. Safe to
/// call when not initialized.
pub fn shutdown() {
    let old_state = {
        let mut guard = STATE
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.take()
    };
    drop(old_state);
}

/// Whether [`init`] has completed and has not been cleared by [`shutdown`].
pub fn is_initialized() -> bool {
    let guard = STATE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.is_some()
}

/// Internal data directory captured from `AndroidApp::internal_data_path()`.
///
/// Returns `None` before initialization or if Android did not provide a path.
pub fn data_dir() -> Option<PathBuf> {
    current_state().ok().and_then(|state| state.data_dir.clone())
}

fn current_state() -> Result<Arc<PlatformState>, PlatformError> {
    let guard = STATE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.clone().ok_or(PlatformError::NotInitialized)
}

/// Opens an `http`/`https` URL in the system default browser.
///
/// The URL is validated first (scheme must be `http` or `https`, and a host is
/// required); other schemes such as `file:`, `content:`, `javascript:` or
/// `intent:` are rejected. The URL is launched with `ACTION_VIEW` and
/// `FLAG_ACTIVITY_NEW_TASK`.
///
/// Returns [`PlatformError::NoHandler`] if no browser can handle the intent.
/// Browser-side failures (for example an unreachable page) are shown by the
/// browser, not by this bridge.
pub fn open_url(url: &str) -> Result<(), PlatformError> {
    let parsed = validate_http_url(url)?;
    let started = with_env("open_url", |env, state| -> JniResult<bool> {
        let uri = parse_uri(env, parsed.as_str())?;
        let intent = new_intent_with_uri(env, ACTION_VIEW, &uri)?;
        intent_add_flags(env, &intent, FLAG_ACTIVITY_NEW_TASK)?;
        try_start_activity(env, state, &intent)
    })?;

    if started {
        Ok(())
    } else {
        Err(PlatformError::NoHandler("open_url"))
    }
}

/// Launches the in-app full-screen Java `VideoView` player for `video_url`.
///
/// This starts `com.fokus.reader.PlayerActivity` through an **explicit** Intent
/// (`Intent().setClassName("com.fokus.reader", "com.fokus.reader.PlayerActivity")`),
/// with `FLAG_ACTIVITY_NEW_TASK` and the extras:
///
/// * `video_url` — the trimmed `video_url`;
/// * `fallback_url` — the trimmed `fallback_url` (may be an empty string);
/// * `title` — the trimmed article title, when non-empty.
///
/// The player Activity is responsible for in-app playback. Its "open original"
/// button opens `fallback_url` in the system browser; if playback fails it
/// shows a short message and returns to the detail page (where the original
/// link remains available), matching D02/T05. This bridge only hands over the
/// URLs and title.
///
/// `video_url` is validated with the same rules/error classification as
/// [`open_url`]: only `http`/`https` with a host; other schemes return
/// [`PlatformError::UnsupportedScheme`] and malformed/empty URLs return
/// [`PlatformError::InvalidUrl`]. `fallback_url` is optional and forwarded
/// trimmed but unvalidated (empty allowed); opening it in the browser is owned
/// by PlayerActivity, so callers should pass an `http`/`https` page or an empty
/// string.
///
/// Returns [`PlatformError::NoHandler`] with operation `"play_video"` if
/// `PlayerActivity` is not declared/available (`ActivityNotFoundException`).
/// Other Java exceptions are cleared and classified like the other intents; to
/// avoid echoing URL query strings or credentials, unexpected Java exception
/// messages are not included in the returned error (the class name is kept).
/// No URL or credential is logged or embedded in any error message.
pub fn play_video(
    video_url: &str,
    fallback_url: &str,
    title: &str,
) -> Result<(), PlatformError> {
    let video = video_url.trim();
    // Reuse open_url's validation/classification. Its errors never echo the URL.
    validate_http_url(video)?;
    // `fallback_url` is optional (empty when the article has no usable page) and
    // is used by PlayerActivity's "open original" button, so it is forwarded
    // as-is. `title` is only shown in the player's top bar.
    let fallback = fallback_url.trim();
    let title = title.trim();

    let started = with_env("play_video", |env, state| -> JniResult<bool> {
        let intent = env.new_object(
            jni_str!("android/content/Intent"),
            jni_sig!("()V"),
            &[],
        )?;

        let package = JString::new(env, PLAYER_PACKAGE)?;
        let class_name = JString::new(env, PLAYER_ACTIVITY_CLASS)?;
        env.call_method(
            &intent,
            jni_str!("setClassName"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&package), JValue::Object(&class_name)],
        )?;

        let extra_video = JString::new(env, EXTRA_VIDEO_URL)?;
        let video_j = JString::new(env, video)?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&extra_video), JValue::Object(&video_j)],
        )?;

        let extra_fallback = JString::new(env, EXTRA_FALLBACK_URL)?;
        let fallback_j = JString::new(env, fallback)?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&extra_fallback), JValue::Object(&fallback_j)],
        )?;

        if !title.is_empty() {
            let extra_title = JString::new(env, EXTRA_TITLE)?;
            let title_j = JString::new(env, title)?;
            env.call_method(
                &intent,
                jni_str!("putExtra"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&extra_title), JValue::Object(&title_j)],
            )?;
        }

        intent_add_flags(env, &intent, FLAG_ACTIVITY_NEW_TASK)?;
        try_start_activity(env, state, &intent)
    })
    // Expected failures already carry no URL; redact unexpected Java messages so
    // an Activity/intent error string can never echo the video or fallback URL.
    .map_err(redact_player_error)?;

    if started {
        Ok(())
    } else {
        Err(PlatformError::NoHandler("play_video"))
    }
}

/// Opens the Android system share sheet with `title` and `text`.
///
/// The target intent is `ACTION_SEND` with MIME type `text/plain`;
/// `EXTRA_SUBJECT` is set when `title` is non-empty and `EXTRA_TEXT` is `text`
/// (or `title` if `text` is empty). The share sheet is created with
/// `Intent.createChooser`; if chooser creation fails, the bridge falls back to
/// starting the `ACTION_SEND` intent directly, as required. No tokens, full
/// article bodies, subscriptions or reading history are added here.
///
/// Returns [`PlatformError::NoHandler`] if launching the chooser throws
/// `ActivityNotFoundException`. Note: on modern Android the system chooser
/// itself usually handles the "no share targets" case with its own message and
/// does not throw, because `queryIntentActivities` is filtered by package
/// visibility on Android 11+. The UI may therefore always keep a copy fallback
/// available.
pub fn share_text(title: &str, text: &str) -> Result<(), PlatformError> {
    let title = title.trim();
    let text = text.trim();
    if title.is_empty() && text.is_empty() {
        return Err(PlatformError::InvalidArgument("分享内容为空"));
    }
    let body = if text.is_empty() { title } else { text };

    let started = with_env("share_text", |env, state| -> JniResult<bool> {
        let send_intent = new_intent(env, ACTION_SEND)?;

        let mime = JString::new(env, "text/plain")?;
        env.call_method(
            &send_intent,
            jni_str!("setType"),
            jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&mime)],
        )?;

        let extra_text = JString::new(env, EXTRA_TEXT)?;
        let body_j = JString::new(env, body)?;
        env.call_method(
            &send_intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&extra_text), JValue::Object(&body_j)],
        )?;

        if !title.is_empty() {
            let extra_subject = JString::new(env, EXTRA_SUBJECT)?;
            let title_j = JString::new(env, title)?;
            env.call_method(
                &send_intent,
                jni_str!("putExtra"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
                &[
                    JValue::Object(&extra_subject),
                    JValue::Object(&title_j),
                ],
            )?;
        }

        intent_add_flags(env, &send_intent, FLAG_ACTIVITY_NEW_TASK)?;

        let chooser_title = JString::new(env, "分享")?;
        let chooser = env.call_static_method(
            jni_str!("android/content/Intent"),
            jni_str!("createChooser"),
            jni_sig!(
                "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;"
            ),
            &[
                JValue::Object(&send_intent),
                JValue::Object(&chooser_title),
            ],
        );

        let launch_intent = match chooser {
            Ok(value) => match value.l() {
                Ok(intent) if !intent.is_null() => intent,
                _ => send_intent,
            },
            Err(_) => {
                // Chooser unavailable: clear any exception from the failed call
                // and fall back to starting the SEND intent directly.
                if env.exception_check() {
                    env.exception_clear();
                }
                send_intent
            }
        };

        // Idempotent for the fallback intent; ensures the chooser also carries
        // NEW_TASK when launched outside an Activity task.
        intent_add_flags(env, &launch_intent, FLAG_ACTIVITY_NEW_TASK)?;
        try_start_activity(env, state, &launch_intent)
    })?;

    if started {
        Ok(())
    } else {
        Err(PlatformError::NoHandler("share_text"))
    }
}

/// Opens the system email app with a prefilled `mailto:` compose screen.
///
/// Builds `mailto:<encoded to>?subject=<encoded subject>&body=<encoded body>`
/// using `android.net.Uri.encode`, and launches it with `ACTION_SENDTO`.
/// Recipients (`@`, `,`, `+`) keep their literal characters; everything else
/// that is unsafe in a URI is percent-encoded. This only opens a compose
/// screen; nothing is sent automatically and no backend is contacted.
///
/// Returns [`PlatformError::NoEmailApp`] when no application handles the
/// `mailto:` intent, so the UI can keep the user's input and offer to copy the
/// feedback text. No tokens must be placed in `subject` or `body` by callers.
pub fn send_email(to: &str, subject: &str, body: &str) -> Result<(), PlatformError> {
    let to = to.trim();
    if to.is_empty() {
        return Err(PlatformError::InvalidArgument("收件人不能为空"));
    }

    let started = with_env("send_email", |env, state| -> JniResult<bool> {
        let encoded_to = uri_encode(env, to, "@,+")?;
        let encoded_subject = uri_encode(env, subject, "")?;
        let encoded_body = uri_encode(env, body, "")?;
        let mailto = format!("mailto:{encoded_to}?subject={encoded_subject}&body={encoded_body}");

        let uri = parse_uri(env, &mailto)?;
        let intent = new_intent_with_uri(env, ACTION_SENDTO, &uri)?;
        intent_add_flags(env, &intent, FLAG_ACTIVITY_NEW_TASK)?;
        try_start_activity(env, state, &intent)
    })?;

    if started {
        Ok(())
    } else {
        Err(PlatformError::NoEmailApp)
    }
}

/// Copies plain text to the system clipboard with a user-visible label.
///
/// Uses `ClipData.newPlainText` and `ClipboardManager.setPrimaryClip`. No
/// clipboard read is performed. On Android 13+ the system shows its own
/// confirmation overlay. Empty `text` is rejected because it would only clear
/// the clipboard.
pub fn copy_to_clipboard(label: &str, text: &str) -> Result<(), PlatformError> {
    if text.is_empty() {
        return Err(PlatformError::InvalidArgument("要复制的内容为空"));
    }

    with_env("copy_to_clipboard", |env, state| -> JniResult<()> {
        let clipboard = get_system_service(env, state, "clipboard")?;
        let label_j = JString::new(env, label)?;
        let text_j = JString::new(env, text)?;
        let clip = env
            .call_static_method(
                jni_str!("android/content/ClipData"),
                jni_str!("newPlainText"),
                jni_sig!(
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"
                ),
                &[JValue::Object(&label_j), JValue::Object(&text_j)],
            )?
            .l()?;
        if clip.is_null() {
            return Err(JniError::NullPtr("ClipData.newPlainText"));
        }
        env.call_method(
            &clipboard,
            jni_str!("setPrimaryClip"),
            jni_sig!("(Landroid/content/ClipData;)V"),
            &[JValue::Object(&clip)],
        )?;
        Ok(())
    })
}

/// Reports whether the active network is Wi-Fi.
///
/// Uses `ConnectivityManager.getActiveNetwork()` +
/// `NetworkCapabilities.hasTransport(TRANSPORT_WIFI)`. Requires
/// `android.permission.ACCESS_NETWORK_STATE` in the manifest.
///
/// Returns `false` when not initialized, when there is no active network, when
/// the permission is missing (`SecurityException`), or on any JNI error. This
/// conservative fallback means "仅 Wi-Fi 下自动同步" will not sync on an
/// unknown network; use [`wifi_connected`] if the caller needs to distinguish
/// "not Wi-Fi" from "unknown".
pub fn is_wifi_connected() -> bool {
    wifi_connected().unwrap_or(false)
}

/// Like [`is_wifi_connected`] but distinguishes unknown state:
///
/// * `Some(true)` — the active network has `TRANSPORT_WIFI`;
/// * `Some(false)` — there is no active Wi-Fi network (mobile/ethernet/none);
/// * `None` — not initialized, missing `ACCESS_NETWORK_STATE`, or a JNI error.
pub fn wifi_connected() -> Option<bool> {
    with_env("wifi", |env, state| -> JniResult<bool> {
        let connectivity = get_system_service(env, state, "connectivity")?;
        let active = env
            .call_method(
                &connectivity,
                jni_str!("getActiveNetwork"),
                jni_sig!("()Landroid/net/Network;"),
                &[],
            )?
            .l()?;
        if active.is_null() {
            return Ok(false);
        }
        let capabilities = env
            .call_method(
                &connectivity,
                jni_str!("getNetworkCapabilities"),
                jni_sig!(
                    "(Landroid/net/Network;)Landroid/net/NetworkCapabilities;"
                ),
                &[JValue::Object(&active)],
            )?
            .l()?;
        if capabilities.is_null() {
            return Ok(false);
        }
        env.call_method(
            &capabilities,
            jni_str!("hasTransport"),
            jni_sig!("(I)Z"),
            &[JValue::Int(TRANSPORT_WIFI)],
        )?
        .z()
    })
    .ok()
}

/// Whether the system is currently in dark mode.
///
/// Reads `Activity.getResources().getConfiguration().uiMode` and tests
/// `uiMode & Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES`.
/// This backs the "跟随系统" theme option. It is a read-only query: it never
/// requests permission or shows UI, and the calling thread is attached to the
/// JVM for the duration of the call. Configuration changes may recreate or
/// update the Activity; re-query when the app resumes or the configuration
/// changes.
///
/// Returns `false` when the bridge is not initialized or the query fails, so
/// callers can safely fall back to the light theme.
pub fn system_dark_mode() -> bool {
    with_env("system_dark_mode", |env, state| -> JniResult<bool> {
        let resources = env
            .call_method(
                &*state.activity,
                jni_str!("getResources"),
                jni_sig!("()Landroid/content/res/Resources;"),
                &[],
            )?
            .l()?;
        if resources.is_null() {
            return Err(JniError::NullPtr("Context.getResources"));
        }

        let configuration = env
            .call_method(
                &resources,
                jni_str!("getConfiguration"),
                jni_sig!("()Landroid/content/res/Configuration;"),
                &[],
            )?
            .l()?;
        if configuration.is_null() {
            return Err(JniError::NullPtr("Resources.getConfiguration"));
        }

        let ui_mode = env
            .get_field(&configuration, jni_str!("uiMode"), jni_sig!("I"))?
            .i()?;
        let night_mask = env
            .get_static_field(
                jni_str!("android/content/res/Configuration"),
                jni_str!("UI_MODE_NIGHT_MASK"),
                jni_sig!("I"),
            )?
            .i()?;
        let night_yes = env
            .get_static_field(
                jni_str!("android/content/res/Configuration"),
                jni_str!("UI_MODE_NIGHT_YES"),
                jni_sig!("I"),
            )?
            .i()?;

        Ok((ui_mode & night_mask) == night_yes)
    })
    .unwrap_or(false)
}

/// Returns the device model reported by `android.os.Build.MODEL`.
///
/// Intended as the human-readable device information in the feedback email
/// body. Only the public model name is read; no serial number, IMEI, Android ID
/// or other stable identifier is accessed. Returns an empty string when the
/// bridge is not initialized or the query fails.
pub fn device_model() -> String {
    with_env("device_model", |env, _state| -> JniResult<String> {
        let model = env
            .get_static_field(
                jni_str!("android/os/Build"),
                jni_str!("MODEL"),
                jni_sig!("Ljava/lang/String;"),
            )?
            .l()?;
        if model.is_null() {
            return Ok(String::new());
        }
        let model = env.cast_local::<JString>(model)?;
        Ok(model.try_to_string(env)?.trim().to_string())
    })
    .unwrap_or_default()
}

/// Whether notifications from Fokus are currently allowed.
///
/// **Read-only:** this never calls `requestPermissions` and never shows a
/// dialog. On Android 13+ it first checks `POST_NOTIFICATIONS` with
/// `Context.checkSelfPermission`; if the permission is not granted it returns
/// `false` immediately. When granted, it also checks
/// `NotificationManager.areNotificationsEnabled()` (API 24+; minSdk is 26),
/// which reflects the user blocking notifications in system settings, and
/// (once it exists) whether the [`NEW_ARTICLES_CHANNEL_ID`] channel was set to
/// `IMPORTANCE_NONE` by the user. Returns `false` when not initialized or on
/// error.
///
/// Use [`request_notification_permission`] to show the Android 13+ permission
/// dialog, and [`open_notification_settings`] to open system notification
/// settings after a denial.
pub fn notifications_enabled() -> bool {
    with_env("notifications_enabled", |env, state| -> JniResult<bool> {
        notifications_allowed(env, state)
    })
    .unwrap_or(false)
}

/// Requests the Android 13+ `POST_NOTIFICATIONS` runtime permission.
///
/// On API < 33 this is a no-op (there is no runtime notification permission).
/// If the permission is already granted this is also a no-op. Otherwise the
/// system permission dialog is requested through `Activity.requestPermissions`
/// (request code 1001).
///
/// The result is asynchronous and is **not** observed by this module; the UI
/// must re-check [`notifications_enabled`] after the app returns to the
/// foreground. The manifest must declare `android.permission.POST_NOTIFICATIONS`
/// or the system cannot grant it.
pub fn request_notification_permission() -> Result<(), PlatformError> {
    with_env(
        "request_notification_permission",
        |env, state| -> JniResult<()> {
            let sdk_int = env
                .get_static_field(
                    jni_str!("android/os/Build$VERSION"),
                    jni_str!("SDK_INT"),
                    jni_sig!("I"),
                )?
                .i()?;
            if sdk_int < SDK_INT_TIRAMISU {
                return Ok(());
            }

            let permission = JString::new(env, PERMISSION_POST_NOTIFICATIONS)?;
            let grant = env
                .call_method(
                    &*state.activity,
                    jni_str!("checkSelfPermission"),
                    jni_sig!("(Ljava/lang/String;)I"),
                    &[JValue::Object(&permission)],
                )?
                .i()?;
            if grant == PERMISSION_GRANTED {
                return Ok(());
            }

            let permissions = JObjectArray::<JString>::new(env, 1, &permission)?;
            env.call_method(
                &*state.activity,
                jni_str!("requestPermissions"),
                jni_sig!("([Ljava/lang/String;I)V"),
                &[
                    JValue::Object(&permissions),
                    JValue::Int(NOTIFICATION_PERMISSION_REQUEST_CODE),
                ],
            )?;
            Ok(())
        },
    )
}

/// Opens the system notification settings for Fokus.
///
/// First tries `Settings.ACTION_APP_NOTIFICATION_SETTINGS` with
/// `EXTRA_APP_PACKAGE`; if that screen is unavailable, falls back to the app
/// details settings screen (`ACTION_APPLICATION_DETAILS_SETTINGS`). This is the
/// "点击进入系统通知设置" path shown when the user denied notifications.
///
/// Returns [`PlatformError::NoHandler`] only if neither settings screen can be
/// opened.
pub fn open_notification_settings() -> Result<(), PlatformError> {
    let started = with_env(
        "open_notification_settings",
        |env, state| -> JniResult<bool> {
            let package_name = get_package_name(env, state)?;

            let primary = new_intent(env, SETTINGS_ACTION_APP_NOTIFICATION_SETTINGS)?;
            let package_j = JString::new(env, &package_name)?;
            let extra_key = JString::new(env, SETTINGS_EXTRA_APP_PACKAGE)?;
            env.call_method(
                &primary,
                jni_str!("putExtra"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&extra_key), JValue::Object(&package_j)],
            )?;
            intent_add_flags(env, &primary, FLAG_ACTIVITY_NEW_TASK)?;
            if try_start_activity(env, state, &primary)? {
                return Ok(true);
            }

            // Fallback: app details screen, works on all supported API levels.
            let details_uri = parse_uri(env, &format!("package:{package_name}"))?;
            let fallback = new_intent_with_uri(
                env,
                SETTINGS_ACTION_APPLICATION_DETAILS,
                &details_uri,
            )?;
            intent_add_flags(env, &fallback, FLAG_ACTIVITY_NEW_TASK)?;
            try_start_activity(env, state, &fallback)
        },
    )?;

    if started {
        Ok(())
    } else {
        Err(PlatformError::NoHandler("open_notification_settings"))
    }
}

/// Shows a basic local notification on the [`NEW_ARTICLES_CHANNEL_ID`] channel.
///
/// `id` is the `NotificationManager` ID: use the same ID to update a summary
/// notification or distinct IDs for per-article notifications. The title and
/// text are supplied by the caller (for example "3 篇新文章" / "来源名：文章标题"
/// or per-article content); this module adds no tokens, feed URLs or bodies.
///
/// The channel is created lazily with default importance. Tapping the
/// notification launches the app through its launcher intent when Android can
/// resolve one. The caller is responsible for the app-level "汇总 / 每篇",
/// source filtering and quiet-hours policy.
///
/// Returns [`PlatformError::NotificationsDisabled`] without posting if
/// notifications are not allowed (permission missing/denied or blocked in
/// settings). Call [`notifications_enabled`] or catch this error to show
/// 「未允许」 and link to [`open_notification_settings`].
pub fn show_notification(id: i32, title: &str, text: &str) -> Result<(), PlatformError> {
    let title = title.trim();
    let text = text.trim();
    if title.is_empty() && text.is_empty() {
        return Err(PlatformError::InvalidArgument("通知标题和内容不能为空"));
    }

    let posted = with_env("show_notification", |env, state| -> JniResult<bool> {
        if !notifications_allowed(env, state)? {
            return Ok(false);
        }

        let manager = get_system_service(env, state, "notification")?;
        ensure_notification_channel(env, &manager)?;
        let package_name = get_package_name(env, state)?;

        let channel_id = JString::new(env, NEW_ARTICLES_CHANNEL_ID)?;
        let builder = env.new_object(
            jni_str!("android/app/Notification$Builder"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
            &[
                JValue::Object(&*state.activity),
                JValue::Object(&channel_id),
            ],
        )?;

        let icon_id = notification_icon_id(env, state, &package_name)?;
        env.call_method(
            &builder,
            jni_str!("setSmallIcon"),
            jni_sig!("(I)Landroid/app/Notification$Builder;"),
            &[JValue::Int(icon_id)],
        )?;

        let title_j = JString::new(env, title)?;
        env.call_method(
            &builder,
            jni_str!("setContentTitle"),
            jni_sig!(
                "(Ljava/lang/CharSequence;)Landroid/app/Notification$Builder;"
            ),
            &[JValue::Object(&title_j)],
        )?;

        let text_j = JString::new(env, text)?;
        env.call_method(
            &builder,
            jni_str!("setContentText"),
            jni_sig!(
                "(Ljava/lang/CharSequence;)Landroid/app/Notification$Builder;"
            ),
            &[JValue::Object(&text_j)],
        )?;

        env.call_method(
            &builder,
            jni_str!("setAutoCancel"),
            jni_sig!("(Z)Landroid/app/Notification$Builder;"),
            &[JValue::Bool(true)],
        )?;

        if let Some(pending_intent) = launch_pending_intent(env, state, &package_name)? {
            env.call_method(
                &builder,
                jni_str!("setContentIntent"),
                jni_sig!(
                    "(Landroid/app/PendingIntent;)Landroid/app/Notification$Builder;"
                ),
                &[JValue::Object(&pending_intent)],
            )?;
        }

        let notification = env
            .call_method(
                &builder,
                jni_str!("build"),
                jni_sig!("()Landroid/app/Notification;"),
                &[],
            )?
            .l()?;
        if notification.is_null() {
            return Err(JniError::NullPtr("Notification.Builder.build"));
        }

        env.call_method(
            &manager,
            jni_str!("notify"),
            jni_sig!("(ILandroid/app/Notification;)V"),
            &[JValue::Int(id), JValue::Object(&notification)],
        )?;
        Ok(true)
    })?;

    if posted {
        Ok(())
    } else {
        Err(PlatformError::NotificationsDisabled)
    }
}

// ---------------------------------------------------------------------------
// Internal JNI helpers
// ---------------------------------------------------------------------------

/// Runs `f` with an attached `Env` and the initialized state.
///
/// The closure runs inside a fresh local-reference frame created by
/// `attach_current_thread`. Any pending Java exception is caught and cleared
/// inside the closure (so it can never leak past the JNI boundary) and mapped to
/// a [`PlatformError`].
fn with_env<T>(
    operation: &'static str,
    f: impl FnOnce(&mut Env<'_>, &PlatformState) -> JniResult<T>,
) -> Result<T, PlatformError> {
    let state = current_state()?;
    let vm = state.vm.clone();

    let result = vm.attach_current_thread(|env| -> JniResult<Result<T, PlatformError>> {
        let outcome = f(env, state.as_ref());

        if env.exception_check() {
            // `exception_catch` clears the pending exception and returns
            // `Error::CaughtJavaException` with the class name and message.
            return match env.exception_catch() {
                Ok(()) => Ok(Ok(outcome?)),
                Err(caught) => Ok(Err(map_jni_error(operation, caught))),
            };
        }

        Ok(outcome.map_err(|error| map_jni_error(operation, error)))
    });

    match result {
        Ok(inner) => inner,
        Err(error) => Err(map_jni_error(operation, error)),
    }
}

fn map_jni_error(operation: &'static str, error: JniError) -> PlatformError {
    match error {
        JniError::CaughtJavaException { name, msg, .. } => {
            if is_activity_not_found(&name) {
                if operation == "send_email" {
                    PlatformError::NoEmailApp
                } else {
                    PlatformError::NoHandler(operation)
                }
            } else if is_security_exception(&name) {
                PlatformError::PermissionDenied(operation)
            } else {
                let message = if msg == "<NULL>" {
                    String::new()
                } else {
                    truncate_for_error(&msg)
                };
                PlatformError::JavaException {
                    operation,
                    class: short_java_class_name(&name),
                    message,
                }
            }
        }
        JniError::ClassNotFound { name } => PlatformError::JavaException {
            operation,
            class: short_java_class_name(&name),
            message: "找不到 Java 类".to_string(),
        },
        JniError::NoClassDefFound { requested, .. } => PlatformError::JavaException {
            operation,
            class: short_java_class_name(&requested),
            message: "找不到 Java 类".to_string(),
        },
        JniError::NullPtr(what) => PlatformError::Jni {
            operation,
            message: format!("Java API 返回空值（{what}）"),
        },
        other => PlatformError::Jni {
            operation,
            message: truncate_for_error(&other.to_string()),
        },
    }
}

/// Redacts URL-bearing Java exception text for [`play_video`].
///
/// `ActivityNotFoundException` and `SecurityException` are already mapped to
/// [`PlatformError::NoHandler`] / [`PlatformError::PermissionDenied`] without a
/// message. For any other Java exception, keep the classification and class
/// name but replace the message with a generic one so the video/fallback URL
/// (including query strings or credentials) is never echoed in the error.
fn redact_player_error(error: PlatformError) -> PlatformError {
    match error {
        PlatformError::JavaException {
            operation, class, ..
        } => PlatformError::JavaException {
            operation,
            class,
            message: "启动应用内播放器失败".to_string(),
        },
        other => other,
    }
}

fn is_activity_not_found(name: &str) -> bool {
    name == "android.content.ActivityNotFoundException"
        || name == "ActivityNotFoundException"
        || name.ends_with(".ActivityNotFoundException")
}

fn is_security_exception(name: &str) -> bool {
    name == "java.lang.SecurityException"
        || name == "SecurityException"
        || name.ends_with(".SecurityException")
}

fn short_java_class_name(name: &str) -> String {
    let name = name.trim();
    let after_package = name.rsplit('.').next().unwrap_or(name);
    let short = after_package.rsplit('$').next().unwrap_or(after_package);
    if short.is_empty() {
        name.to_string()
    } else {
        short.to_string()
    }
}

fn truncate_for_error(message: &str) -> String {
    const MAX_CHARS: usize = 300;
    let mut chars = message.chars();
    let mut truncated: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        truncated.push('…');
    }
    truncated
}

fn validate_http_url(url: &str) -> Result<url::Url, PlatformError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::InvalidUrl("链接为空".to_string()));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| PlatformError::InvalidUrl("链接格式无效".to_string()))?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => return Err(PlatformError::UnsupportedScheme(scheme.to_string())),
    }
    if parsed.host_str().is_none_or(|host| host.is_empty()) {
        return Err(PlatformError::InvalidUrl("链接缺少主机名".to_string()));
    }
    Ok(parsed)
}

/// Starts `intent` with the saved Activity.
///
/// Returns `Ok(true)` when `startActivity` succeeded, `Ok(false)` when Android
/// threw `ActivityNotFoundException` (the exception is cleared), and `Err` for
/// any other failure (also cleared where applicable).
fn try_start_activity(
    env: &mut Env<'_>,
    state: &PlatformState,
    intent: &JObject<'_>,
) -> JniResult<bool> {
    match env.call_method(
        &*state.activity,
        jni_str!("startActivity"),
        jni_sig!("(Landroid/content/Intent;)V"),
        &[JValue::Object(intent)],
    ) {
        Ok(_) => Ok(true),
        Err(error) => {
            if env.exception_check() {
                match env.exception_catch() {
                    Ok(()) => {}
                    Err(caught) => {
                        if let JniError::CaughtJavaException { ref name, .. } = caught {
                            if is_activity_not_found(name) {
                                return Ok(false);
                            }
                        }
                        return Err(caught);
                    }
                }
            }
            Err(error)
        }
    }
}

fn new_intent<'local>(env: &mut Env<'local>, action: &str) -> JniResult<JObject<'local>> {
    let action = JString::new(env, action)?;
    env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&action)],
    )
}

fn new_intent_with_uri<'local>(
    env: &mut Env<'local>,
    action: &str,
    uri: &JObject<'local>,
) -> JniResult<JObject<'local>> {
    let action = JString::new(env, action)?;
    env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
        &[JValue::Object(&action), JValue::Object(uri)],
    )
}

fn intent_add_flags(
    env: &mut Env<'_>,
    intent: &JObject<'_>,
    flags: i32,
) -> JniResult<()> {
    env.call_method(
        intent,
        jni_str!("addFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(flags)],
    )?;
    Ok(())
}

fn parse_uri<'local>(env: &mut Env<'local>, uri: &str) -> JniResult<JObject<'local>> {
    let uri_string = JString::new(env, uri)?;
    let parsed = env
        .call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("parse"),
            jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
            &[JValue::Object(&uri_string)],
        )?
        .l()?;
    if parsed.is_null() {
        return Err(JniError::NullPtr("Uri.parse"));
    }
    Ok(parsed)
}

/// Percent-encodes `value` with Android's `Uri.encode`.
///
/// `allow` is passed to the two-argument `Uri.encode` overload when non-empty.
fn uri_encode(env: &mut Env<'_>, value: &str, allow: &str) -> JniResult<String> {
    let input = JString::new(env, value)?;
    let encoded = if allow.is_empty() {
        env.call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("encode"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
            &[JValue::Object(&input)],
        )?
    } else {
        let allow_j = JString::new(env, allow)?;
        env.call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("encode"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
            &[JValue::Object(&input), JValue::Object(&allow_j)],
        )?
    };
    let encoded = encoded.l()?;
    if encoded.is_null() {
        return Err(JniError::NullPtr("Uri.encode"));
    }
    let encoded = env.cast_local::<JString>(encoded)?;
    encoded.try_to_string(env)
}

fn get_system_service<'local>(
    env: &mut Env<'local>,
    state: &PlatformState,
    name: &str,
) -> JniResult<JObject<'local>> {
    let service_name = JString::new(env, name)?;
    let service = env
        .call_method(
            &*state.activity,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service_name)],
        )?
        .l()?;
    if service.is_null() {
        return Err(JniError::NullPtr("Context.getSystemService"));
    }
    Ok(service)
}

fn get_package_name(env: &mut Env<'_>, state: &PlatformState) -> JniResult<String> {
    let package = env
        .call_method(
            &*state.activity,
            jni_str!("getPackageName"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    if package.is_null() {
        return Err(JniError::NullPtr("Context.getPackageName"));
    }
    let package = env.cast_local::<JString>(package)?;
    package.try_to_string(env)
}

/// Read-only check shared by [`notifications_enabled`] and
/// [`show_notification`]: Android 13+ runtime permission, the app-level
/// notification switch and (once it exists) the [`NEW_ARTICLES_CHANNEL_ID`]
/// channel importance. It never requests permission or shows UI.
/// `areNotificationsEnabled()` alone is not trusted as the permission signal
/// because some ROMs report true even when the runtime permission is denied
/// (posting would then fail silently).
fn notifications_allowed(env: &mut Env<'_>, state: &PlatformState) -> JniResult<bool> {
    let sdk_int = env
        .get_static_field(
            jni_str!("android/os/Build$VERSION"),
            jni_str!("SDK_INT"),
            jni_sig!("I"),
        )?
        .i()?;
    if sdk_int >= SDK_INT_TIRAMISU {
        let permission = JString::new(env, PERMISSION_POST_NOTIFICATIONS)?;
        let grant = env
            .call_method(
                &*state.activity,
                jni_str!("checkSelfPermission"),
                jni_sig!("(Ljava/lang/String;)I"),
                &[JValue::Object(&permission)],
            )?
            .i()?;
        if grant != PERMISSION_GRANTED {
            return Ok(false);
        }
    }

    let manager = get_system_service(env, state, "notification")?;
    let enabled = env
        .call_method(
            &manager,
            jni_str!("areNotificationsEnabled"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()?;
    if !enabled {
        return Ok(false);
    }

    // The user can also block our channel specifically from system settings.
    let channel_id = JString::new(env, NEW_ARTICLES_CHANNEL_ID)?;
    let channel = env
        .call_method(
            &manager,
            jni_str!("getNotificationChannel"),
            jni_sig!("(Ljava/lang/String;)Landroid/app/NotificationChannel;"),
            &[JValue::Object(&channel_id)],
        )?
        .l()?;
    if !channel.is_null() {
        let importance = env
            .call_method(
                &channel,
                jni_str!("getImportance"),
                jni_sig!("()I"),
                &[],
            )?
            .i()?;
        if importance == IMPORTANCE_NONE {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ensure_notification_channel(env: &mut Env<'_>, manager: &JObject<'_>) -> JniResult<()> {
    let channel_id = JString::new(env, NEW_ARTICLES_CHANNEL_ID)?;
    let channel_name = JString::new(env, NEW_ARTICLES_CHANNEL_NAME)?;
    let channel = env.new_object(
        jni_str!("android/app/NotificationChannel"),
        jni_sig!("(Ljava/lang/String;Ljava/lang/CharSequence;I)V"),
        &[
            JValue::Object(&channel_id),
            JValue::Object(&channel_name),
            JValue::Int(IMPORTANCE_DEFAULT),
        ],
    )?;
    let description = JString::new(env, NEW_ARTICLES_CHANNEL_DESCRIPTION)?;
    env.call_method(
        &channel,
        jni_str!("setDescription"),
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&description)],
    )?;
    env.call_method(
        &manager,
        jni_str!("createNotificationChannel"),
        jni_sig!("(Landroid/app/NotificationChannel;)V"),
        &[JValue::Object(&channel)],
    )?;
    Ok(())
}

/// Resolves an app-specific status-bar icon when present, otherwise falls back
/// to a framework drawable so `Notification.Builder.setSmallIcon` always gets a
/// valid resource ID.
fn notification_icon_id(
    env: &mut Env<'_>,
    state: &PlatformState,
    package_name: &str,
) -> JniResult<i32> {
    let resources = env
        .call_method(
            &*state.activity,
            jni_str!("getResources"),
            jni_sig!("()Landroid/content/res/Resources;"),
            &[],
        )?
        .l()?;
    if !resources.is_null() {
        let name = JString::new(env, NOTIFICATION_SMALL_ICON_NAME)?;
        let def_type = JString::new(env, "drawable")?;
        let package = JString::new(env, package_name)?;
        let id = env
            .call_method(
                &resources,
                jni_str!("getIdentifier"),
                jni_sig!(
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I"
                ),
                &[
                    JValue::Object(&name),
                    JValue::Object(&def_type),
                    JValue::Object(&package),
                ],
            )?
            .i()?;
        if id > 0 {
            return Ok(id);
        }
    }

    // `android.R.drawable.ic_dialog_info` — always available, safe fallback.
    env.get_static_field(
        jni_str!("android/R$drawable"),
        jni_str!("ic_dialog_info"),
        jni_sig!("I"),
    )?
    .i()
}

/// Builds a `PendingIntent` that launches the app's launcher Activity, or
/// `None` if Android cannot resolve one (the notification is still posted).
fn launch_pending_intent<'local>(
    env: &mut Env<'local>,
    state: &PlatformState,
    package_name: &str,
) -> JniResult<Option<JObject<'local>>> {
    let package = JString::new(env, package_name)?;
    let package_manager = env
        .call_method(
            &*state.activity,
            jni_str!("getPackageManager"),
            jni_sig!("()Landroid/content/pm/PackageManager;"),
            &[],
        )?
        .l()?;
    if package_manager.is_null() {
        return Ok(None);
    }

    let launch_intent = env
        .call_method(
            &package_manager,
            jni_str!("getLaunchIntentForPackage"),
            jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&package)],
        )?
        .l()?;
    if launch_intent.is_null() {
        return Ok(None);
    }

    let flags = PENDING_INTENT_FLAG_UPDATE_CURRENT | PENDING_INTENT_FLAG_IMMUTABLE;
    let pending_intent = env
        .call_static_method(
            jni_str!("android/app/PendingIntent"),
            jni_str!("getActivity"),
            jni_sig!(
                "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;"
            ),
            &[
                JValue::Object(&*state.activity),
                JValue::Int(0),
                JValue::Object(&launch_intent),
                JValue::Int(flags),
            ],
        )?
        .l()?;
    if pending_intent.is_null() {
        Ok(None)
    } else {
        Ok(Some(pending_intent))
    }
}
