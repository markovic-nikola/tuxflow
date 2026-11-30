//! The desktop's light/dark preference, for Settings → Appearance →
//! Color Scheme = System. libadwaita reads it for the GTK shell through
//! the same door: the settings portal's `org.freedesktop.appearance`
//! `color-scheme` key (1 = prefer dark, 2 = prefer light, 0 = no
//! preference), which GNOME, KDE, Cinnamon and the rest all serve. One
//! read at launch, then the portal's `SettingChanged` signal for the rest
//! of the session — a daytime/nighttime switch on the desktop should flip
//! the shell without a restart, as it flips every GTK app.
//!
//! Nothing here may sit between launch and the window. The portal is
//! D-Bus activated, so the first app to ask after a boot waits for it to
//! START: 11 s on Cinnamon (2026-12-01, `systemd-analyze --user blame` —
//! xdg-desktop-portal-xapp alone 8.5 s), which is how long the first
//! launch of the day showed no window while every later one took two. So
//! the read happens on the watcher's thread, and the launch paints with
//! the preference remembered from last time (`LocalState::system_light`).

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

fn portal(conn: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
}

/// The portal's value → "prefers light". 0 (no preference) and unknown
/// values read as dark, the shell's native scheme.
fn prefers_light(value: &Value<'_>) -> Option<bool> {
    let inner = match value {
        Value::Value(v) => v.as_ref(),
        other => other,
    };
    match inner {
        Value::U32(n) => Some(*n == 2),
        _ => None,
    }
}

/// Report the desktop's preference to `on_change` from a dedicated
/// thread: once as soon as the portal answers, then on every
/// `SettingChanged` for the color-scheme key. Quietly does nothing when
/// the portal is not there (no session bus, no xdg-desktop-portal).
pub fn watch(on_change: impl Fn(bool) + Send + 'static) {
    std::thread::spawn(move || {
        let Ok(conn) = Connection::session() else {
            return;
        };
        let Ok(proxy) = portal(&conn) else {
            return;
        };
        // Subscribed BEFORE the read, so a flip between the two is heard.
        let Ok(signals) = proxy.receive_signal("SettingChanged") else {
            return;
        };
        // May block for as long as the portal takes to start.
        let read: zbus::Result<OwnedValue> = proxy.call("ReadOne", &(NAMESPACE, KEY));
        if let Some(light) = read.ok().as_deref().and_then(prefers_light) {
            on_change(light);
        }
        for message in signals {
            let body = message.body();
            let Ok((namespace, key, value)) = body.deserialize::<(String, String, OwnedValue)>()
            else {
                continue;
            };
            if namespace == NAMESPACE
                && key == KEY
                && let Some(light) = prefers_light(&value)
            {
                on_change(light);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_values_map_to_light_or_dark() {
        assert_eq!(prefers_light(&Value::U32(2)), Some(true));
        assert_eq!(prefers_light(&Value::U32(1)), Some(false));
        assert_eq!(prefers_light(&Value::U32(0)), Some(false));
        // ReadOne wraps the setting in a variant.
        assert_eq!(
            prefers_light(&Value::Value(Box::new(Value::U32(2)))),
            Some(true)
        );
        assert_eq!(prefers_light(&Value::Str("light".into())), None);
    }
}
