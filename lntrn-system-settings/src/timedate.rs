//! Setting the system's time zone: systemd-timedated's `SetTimezone` on
//! the system bus, as `timedatectl set-timezone` does it. timedated
//! relinks `/etc/localtime` as root, so it needs polkit's leave. Lantern
//! has no password prompt of its own yet, so the call never asks for one
//! (with nothing to ask, an asking call would wait on nobody); a refusal
//! comes back as [`SetError::NeedsPermission`], and `system/polkit/` in
//! the Lantern DE repo holds the rule that lets the person at the seat do
//! it with none.

use lntrn_dbus::{BodyReader, Connection, align_to, encode_string, encode_u32};

const DEST: &str = "org.freedesktop.timedate1";
const PATH: &str = "/org/freedesktop/timedate1";

/// Why a zone wasn't set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    /// polkit wants a password, and there is nothing to ask for one.
    NeedsPermission,
    /// No timedated here (a system without systemd, say).
    NoService,
    /// Anything else, in timedated's or the bus's words.
    Failed(String),
}

impl SetError {
    /// What to tell the person who picked `zone`.
    pub fn message(&self, zone: &str) -> String {
        match self {
            SetError::NeedsPermission => "Your system wants an admin password to change the time zone, and Lantern can't ask for one yet. Install Lantern's polkit rule once (system/polkit/50-lantern-timezone.rules in the Lantern DE repo, copied into /etc/polkit-1/rules.d/), then pick the zone again.".to_owned(),
            SetError::NoService => format!("This system has no systemd-timedated to set the zone with. As root, point /etc/localtime at /usr/share/zoneinfo/{zone} instead."),
            SetError::Failed(why) => format!("The time zone wasn't changed: {why}"),
        }
    }
}

/// Set the system's zone to `zone` (`America/Denver`). Blocks until
/// timedated answers, at most a few seconds: call it off the UI thread.
pub fn set_timezone(zone: &str) -> Result<(), SetError> {
    let mut bus = Connection::connect_system().map_err(|e| SetError::Failed(format!("no system bus ({e})")))?;
    let mut body = Vec::new();
    encode_string(&mut body, zone);
    align_to(&mut body, 4);
    // `interactive`: false, see the top of this file.
    encode_u32(&mut body, 0);
    let serial = bus.method_call(DEST, PATH, DEST, "SetTimezone", "sb", &body);
    let reply = bus.read_reply(serial).map_err(|e| SetError::Failed(format!("timedated didn't answer ({e})")))?;
    if !reply.is_error() {
        return Ok(());
    }
    let words = BodyReader::new(&reply.body, &reply.signature).read_value("s").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    Err(classify(&reply.error_name, words))
}

/// An error reply as a [`SetError`].
fn classify(name: &str, words: String) -> SetError {
    match name {
        "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired" | "org.freedesktop.DBus.Error.AccessDenied" => SetError::NeedsPermission,
        n if n.ends_with(".NotAuthorized") => SetError::NeedsPermission,
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => SetError::NoService,
        _ if words.is_empty() => SetError::Failed(name.to_owned()),
        _ => SetError::Failed(words),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_read_as_what_to_do() {
        assert_eq!(classify("org.freedesktop.DBus.Error.InteractiveAuthorizationRequired", "Interactive authentication required.".into()), SetError::NeedsPermission);
        assert_eq!(classify("org.freedesktop.PolicyKit1.Error.NotAuthorized", String::new()), SetError::NeedsPermission);
        assert_eq!(classify("org.freedesktop.DBus.Error.ServiceUnknown", "nope".into()), SetError::NoService);
        assert_eq!(classify("org.freedesktop.DBus.Error.InvalidArgs", "Invalid or not installed time zone 'Mars/Olympus'".into()), SetError::Failed("Invalid or not installed time zone 'Mars/Olympus'".into()));
        assert!(SetError::NoService.message("America/Denver").contains("/usr/share/zoneinfo/America/Denver"));
    }
}
