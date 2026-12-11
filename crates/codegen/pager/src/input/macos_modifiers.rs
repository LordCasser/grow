//! Native macOS modifier key detection via CoreGraphics.
//!
//! Side-channels around the PTY directly accessing CoreGraphics.

// CoreGraphics CGEventSourceFlagsState — returns the current global
// modifier flags without requiring any special permissions.
#[cfg(not(any(test, feature = "test-support")))]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(stateID: i32) -> u64;
}

#[cfg(not(any(test, feature = "test-support")))]
const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: i32 = 1;

// CGEventFlags bitmask constants from <CoreGraphics/CGEventTypes.h>
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000; // Option key
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

#[cfg(not(any(test, feature = "test-support")))]
fn should_poll_local_hid() -> bool {
    static ALLOW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOW.get_or_init(|| {
        // Over SSH into a macOS host, the Mac's local physical HID keyboard is not the
        // remote client's keyboard, and headless macOS sessions without WindowServer can
        // block inside `CGSInitialize` on the first CoreGraphics HID query.
        std::env::var_os("SSH_CONNECTION").is_none()
            && std::env::var_os("SSH_TTY").is_none()
            && std::env::var_os("SSH_CLIENT").is_none()
    })
}

fn flags() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    {
        // Keep unit and harness tests hermetic: never leak live physical keyboard modifiers
        // or block on `WindowServer` IPC in headless/sandboxed macOS test runners.
        0
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        if !should_poll_local_hid() {
            return 0;
        }
        // SAFETY: CGEventSourceFlagsState is a stable, public CoreGraphics API
        // available since macOS 10.4. Integer in, integer out, no pointers
        // cross the boundary.
        unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE) }
    }
}

/// One CG syscall, all modifier bits decoded.
pub fn snapshot() -> super::ModifierState {
    let f = flags();
    super::ModifierState {
        command: f & K_CG_EVENT_FLAG_MASK_COMMAND != 0,
        option: f & K_CG_EVENT_FLAG_MASK_ALTERNATE != 0,
        shift: f & K_CG_EVENT_FLAG_MASK_SHIFT != 0,
        control: f & K_CG_EVENT_FLAG_MASK_CONTROL != 0,
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn smoke_test_modifier_detection() {
        let s = snapshot();
        let _ = s.command;
        let _ = s.option;
        let _ = s.shift;
        let _ = s.control;
    }
}
