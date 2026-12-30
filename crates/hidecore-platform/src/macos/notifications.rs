//! Notifications through macOS's own center, under the app's name and icon (ADR 0049).

use block2::{DynBlock, RcBlock};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

struct Ivars {
    clicked: Box<dyn Fn(String) + Send + Sync>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does not implement
    // `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "HideCoreNotificationDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // The user clicked one.
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let tag = response.notification().request().identifier().to_string();
            (self.ivars().clicked)(tag);
            done.call(());
        }

        // With no answer, macOS shows none while the app is in front: it may be about what
        // another page shows, or a test.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            present: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            present.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);

/// The center, which ends a program that asks for it from outside an app's bundle, as
/// `cargo run` does.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

/// Has `clicked` told the tag of each notification that the user clicks. For when the app
/// starts: a click can be what started it. `false` where there are none, outside a bundle.
pub fn listen(clicked: impl Fn(String) + Send + Sync + 'static) -> bool {
    let Some(center) = center() else {
        return false;
    };
    let delegate = Delegate::alloc().set_ivars(Ivars {
        clicked: Box::new(clicked),
    });
    // SAFETY: NSObject's designated initializer.
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center does not keep it alive, and it is needed until the end.
    std::mem::forget(delegate);
    true
}

/// Shows a notification. macOS asks the user first if it never did. `failed` is told why it
/// could not.
pub fn notify(tag: String, title: String, body: String, sound: bool, failed: fn(String)) {
    /// # Safety
    ///
    /// `error` is null, or an error that lives through the call.
    unsafe fn text(error: *mut NSError) -> Option<String> {
        // SAFETY: as the caller says.
        let error = unsafe { error.as_ref() }?;
        Some(error.localizedDescription().to_string())
    }

    autoreleasepool(|_| {
        let Some(center) = center() else { return };
        // Answered at once when the user has already decided.
        let allowed = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            // SAFETY: the framework's, for as long as this runs.
            if let Some(error) = unsafe { text(error) } {
                return failed(error);
            }
            if !granted.as_bool() {
                return;
            }
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&title));
            content.setBody(&NSString::from_str(&body));
            if sound {
                content.setSound(Some(&UNNotificationSound::defaultSound()));
            }
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                &NSString::from_str(&tag),
                &content,
                None,
            );
            let sent = RcBlock::new(move |error: *mut NSError| {
                // SAFETY: the framework's, for as long as this runs.
                if let Some(error) = unsafe { text(error) } {
                    failed(error);
                }
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .addNotificationRequest_withCompletionHandler(&request, Some(&sent));
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &allowed,
        );
    });
}
