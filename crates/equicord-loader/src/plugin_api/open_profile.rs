// Opens a user's full profile for a plugin. Phoenix's opener needs the window, which only code Phoenix runs with it has,
// so a request waits for the next input event of the main window, the mouse move or release after the click that asked.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use super::extensions::is_snowflake;
use crate::components::gpui::Gpui;
use crate::patches::{always_expand_profiles, open_channel};
use crate::plugins::natives;

static WAITING: AtomicBool = AtomicBool::new(false);
static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Request {
    user: u64,
    guild: u64,
}

struct Opening {
    request: Request,
    window: *mut c_void,
}

unsafe extern "C-unwind" fn in_workspace(
    opening: *const Opening,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    // SAFETY: the opening outlives the update that runs this.
    let Opening { request, window } = unsafe { opening.read() };
    let mut context = open_channel::workspace_context(app);
    always_expand_profiles::open_profile(
        workspace,
        request.user,
        [u64::from(request.guild != 0), request.guild],
        window,
        (&raw mut context).cast(),
    );
}

#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn run_pending(window: *mut c_void, app: *mut c_void) {
    if !WAITING.load(Ordering::Acquire) || window as usize != Gpui::main_window() {
        return;
    }
    WAITING.store(false, Ordering::Release);
    let request = REQUEST.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(request) = request
        && !open_channel::in_workspace_with(app, &Opening { request, window }, in_workspace)
    {
        crate::log("open_profile: Phoenix has no workspace yet");
    }
}

fn parse(args: &Value) -> Result<Request, String> {
    let id = |index: usize| {
        args[index]
            .as_str()
            .and_then(|id| id.parse().ok())
            .filter(|&id| is_snowflake(id))
            .ok_or_else(|| format!("openUserProfile: argument {} is not a Discord id", index + 1))
    };
    Ok(Request {
        user: id(0)?,
        guild: if args[1].is_null() { 0 } else { id(1)? },
    })
}

pub fn install() -> String {
    if !always_expand_profiles::can_open_profile() || open_channel::update_entity().is_none() {
        return "open_profile: off, the profile opener or the workspace update was not found".to_owned();
    }
    natives::register("openUserProfile", |args| {
        let request = parse(args)?;
        *REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = Some(request);
        WAITING.store(true, Ordering::Release);
        Ok(Value::Bool(true))
    });
    "open_profile: ready".to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Request, parse};

    #[test]
    fn a_profile_needs_a_user_and_takes_a_server() {
        assert_eq!(
            parse(&json!(["848339671629299742", null])),
            Ok(Request {
                user: 848339671629299742,
                guild: 0
            })
        );
        assert_eq!(
            parse(&json!(["848339671629299742", "848339671629299743"])).map(|request| request.guild),
            Ok(848339671629299743)
        );
        assert!(parse(&json!(["nobody"])).is_err());
        assert!(parse(&json!(["848339671629299742", "general"])).is_err());
    }
}
