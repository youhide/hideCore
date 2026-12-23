//! `hidecored` as the app's launch agent, through ServiceManagement's
//! `SMAppService` (ADR 0013): the agent's file is in the bundle
//! (`Contents/Library/LaunchAgents`), launchd runs the bundle's daemon, and
//! macOS asks for permissions, such as reading other disks, in hideCore's
//! name and remembers the answer.
//!
//! The helper that runs as root (ADR 0034) is registered the same way, from
//! `Contents/Library/LaunchDaemons`, and only when the user asks for what it does.
//!
//! The calling process must be in the bundle: the service is looked up in
//! the main bundle.

use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// The agent's file name in `Contents/Library/LaunchAgents`.
pub const AGENT_PLIST: &str = "io.github.youhide.hidecore.daemon.plist";

/// The helper's, in `Contents/Library/LaunchDaemons`.
pub const HELPER_PLIST: &str = "io.github.youhide.hidecore.helper.plist";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    NotRegistered,
    Enabled,
    /// Registered, but the user turned it off in System Settings, Login
    /// Items, or has not allowed it yet.
    RequiresApproval,
    /// The bundle has no such agent: not running from the app.
    NotFound,
}

fn agent() -> Retained<SMAppService> {
    unsafe { SMAppService::agentServiceWithPlistName(&NSString::from_str(AGENT_PLIST)) }
}

fn helper() -> Retained<SMAppService> {
    unsafe { SMAppService::daemonServiceWithPlistName(&NSString::from_str(HELPER_PLIST)) }
}

pub fn status() -> AgentStatus {
    status_of(&agent())
}

pub fn helper_status() -> AgentStatus {
    status_of(&helper())
}

fn status_of(service: &SMAppService) -> AgentStatus {
    match unsafe { service.status() } {
        SMAppServiceStatus::Enabled => AgentStatus::Enabled,
        SMAppServiceStatus::RequiresApproval => AgentStatus::RequiresApproval,
        SMAppServiceStatus::NotFound => AgentStatus::NotFound,
        _ => AgentStatus::NotRegistered,
    }
}

/// Registers the agent: launchd starts it now and at every login.
pub fn register() -> Result<(), String> {
    register_one(&agent())
}

/// Registers the helper. It fails, with the status `RequiresApproval`, until the user
/// allows it in System Settings.
pub fn register_helper() -> Result<(), String> {
    register_one(&helper())
}

fn register_one(service: &SMAppService) -> Result<(), String> {
    unsafe { service.registerAndReturnError() }
        .map_err(|error| error.localizedDescription().to_string())
}

/// Unregisters the agent: launchd stops it and no longer starts it.
pub fn unregister() -> Result<(), String> {
    unregister_one(&agent())
}

pub fn unregister_helper() -> Result<(), String> {
    unregister_one(&helper())
}

fn unregister_one(service: &SMAppService) -> Result<(), String> {
    unsafe { service.unregisterAndReturnError() }
        .map_err(|error| error.localizedDescription().to_string())
}

/// Opens System Settings at Login Items, where the user allows the agent.
pub fn open_login_items() {
    unsafe { SMAppService::openSystemSettingsLoginItems() }
}
