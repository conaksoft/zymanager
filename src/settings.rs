//! Saved settings. Keys used by the earlier Swift version keep their names, so its choices carry over.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSString, NSUserDefaults, ns_string};

pub const LANGUAGE: &str = "appLanguage";
pub const PROJECT_ROOTS: &str = "projectRoots";
pub const STALE_DAYS: &str = "projectStaleDays";
pub const LAST_PAGE: &str = "lastPage";
pub const START_PAGE: &str = "startPage";
pub const THEME: &str = "theme";
pub const UPDATE_SPEED: &str = "updateSpeed";
pub const ALWAYS_ON_TOP: &str = "alwaysOnTop";
pub const CPU_PER_CORE: &str = "cpuPerCore";
pub const MENU_BAR_ITEM: &str = "menuBarItem";
pub const CONFIRM_END: &str = "confirmEndTask";
pub const LIMITED_ACCESS: &str = "continueWithLimitedAccess";
pub const DISABLED_LOGIN_ITEMS: &str = "disabledLoginItems";
pub const HIDDEN_COLUMNS: &str = "hiddenColumns";

fn defaults() -> Retained<NSUserDefaults> {
    NSUserDefaults::standardUserDefaults()
}

pub fn string(key: &str) -> Option<String> {
    defaults().stringForKey(&NSString::from_str(key)).map(|s| s.to_string())
}

pub fn set_string(key: &str, value: &str) {
    let value = NSString::from_str(value);
    unsafe { defaults().setObject_forKey(Some(&value as &AnyObject), &NSString::from_str(key)) };
}

pub fn strings(key: &str) -> Option<Vec<String>> {
    defaults().stringArrayForKey(&NSString::from_str(key)).map(|a| a.iter().map(|s| s.to_string()).collect())
}

pub fn set_strings(key: &str, values: &[String]) {
    let values: Vec<_> = values.iter().map(|v| NSString::from_str(v)).collect();
    let array = NSArray::from_retained_slice(&values);
    unsafe { defaults().setObject_forKey(Some(&array as &AnyObject), &NSString::from_str(key)) };
}

pub fn remove(key: &str) {
    defaults().removeObjectForKey(&NSString::from_str(key));
}

pub fn bool(key: &str, default: bool) -> bool {
    let key = NSString::from_str(key);
    if defaults().objectForKey(&key).is_none() { default } else { defaults().boolForKey(&key) }
}

pub fn set_bool(key: &str, value: bool) {
    defaults().setBool_forKey(value, &NSString::from_str(key));
}

pub fn int(key: &str, default: i64) -> i64 {
    let key = NSString::from_str(key);
    if defaults().objectForKey(&key).is_none() { default } else { defaults().integerForKey(&key) as i64 }
}

pub fn set_int(key: &str, value: i64) {
    defaults().setInteger_forKey(value as isize, &NSString::from_str(key));
}

/// The app's version from its Info.plist; the crate version when it runs outside the bundle.
pub fn app_version() -> String {
    objc2_foundation::NSBundle::mainBundle()
        .objectForInfoDictionaryKey(ns_string!("CFBundleShortVersionString"))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}
