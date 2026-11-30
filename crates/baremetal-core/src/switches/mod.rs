//! The registry of every `BAREMETAL_*` environment switch.
//!
//! Each switch is one entry in [`list`]: its name, the kind of value it takes, what unset means,
//! the part of the program it changes, its status and a one-line purpose. `cargo xtask switches`
//! writes `docs/switches.md` from this table, and `cargo xtask switches --check` lists names that
//! code reads but the table lacks.
//!
//! Every on/off switch ([`Kind::Bool`]) follows one rule, [`Switch::on`] (#513): `1`, `true` or `on`
//! turns it on; `0`, `false` or `off` turns it off; unset or empty leaves its default; any other
//! value warns once and leaves the default. Case and surrounding spaces do not matter. Switches of
//! the other kinds take a value, which the code that reads them parses.
//!
//! Names that are not switches are not here: build-time values that `build.rs` passes to `env!`
//! (`BAREMETAL_GIT_COMMIT`, `BAREMETAL_SHADER_SOURCE_HASH`) and names that unit tests invent to
//! exercise environment functions. `xtask/src/switches.rs` lists them.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::sync::{Mutex, OnceLock};

mod list;
pub mod profile;

pub use list::*;

/// The kind of value a switch takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// On or off, by the one rule of [`Switch::on`].
    Bool,
    /// A whole number (a count, a size, seconds).
    Int,
    /// A number with a fraction (a rate, a share).
    Float,
    /// One of a fixed set of words or numbers, each with its own meaning.
    Enum,
    /// Free text: a path, a file, a filter.
    String,
    /// A comma-separated list (hashes, addresses, times).
    List,
}

/// The part of the program a switch changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The process: paths, configuration, logging, threads.
    Host,
    /// `baremetal-gpu`: the title's Direct3D objects and the native host.
    Gpu,
    /// `baremetal-metal`: the Metal backend.
    Metal,
    /// `baremetal-shader`: the shader translator.
    Shader,
    /// `baremetal-hle`: the system calls.
    Hle,
    /// `baremetal-loader`: the image loader, threads and exceptions.
    Loader,
    /// `apps/baremetal`: the command-line front end.
    App,
    /// Only a test, an example or a tool reads it; the shipped program never does.
    Diag,
}

/// How settled a switch is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// A supported setting.
    Stable,
    /// An opt-in feature or a tuning knob.
    Experimental,
    /// A trace, a dump, a bisection aid, or a test or tool input.
    Diagnostic,
    /// Read only by retired code (the Windows D3D12 host).
    Deprecated,
    /// On by default; turning it off brings back the path a landed change replaced.
    KillSwitch,
}

/// One `BAREMETAL_*` switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// The full variable name, `BAREMETAL_` included.
    pub name: &'static str,
    pub kind: Kind,
    /// What unset means, in words (`off`, `on`, `unset`, `8192`). A [`Kind::Bool`] switch says
    /// `on` or `off`.
    pub default: &'static str,
    pub scope: Scope,
    pub status: Status,
    /// What the switch does, in one line.
    pub purpose: &'static str,
    /// A switch this one has no effect without.
    pub requires: Option<&'static str>,
    /// It changes what the shader translator makes, so the translation cache keys on it
    /// (`baremetal_shader::emit::translation_switches`).
    pub translation: bool,
}

/// What an on/off switch's value says ([`Switch::on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnOff {
    /// Unset or empty: the switch keeps its default.
    Unset,
    /// `1`, `true` or `on`.
    On,
    /// `0`, `false` or `off`.
    Off,
    /// Anything else: the switch keeps its default, with a warning.
    Unknown,
}

/// Reads an on/off value: surrounding spaces and case do not matter.
pub fn parse(raw: Option<&OsStr>) -> OnOff {
    let Some(raw) = raw else { return OnOff::Unset };
    let Some(text) = raw.to_str() else {
        return OnOff::Unknown;
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "" => OnOff::Unset,
        "1" | "true" | "on" => OnOff::On,
        "0" | "false" | "off" => OnOff::Off,
        _ => OnOff::Unknown,
    }
}

impl Switch {
    /// [`std::env::var`] of this switch.
    pub fn var(&self) -> Result<String, std::env::VarError> {
        std::env::var(self.name)
    }

    /// [`std::env::var_os`] of this switch: the raw value, or `None` when it is unset.
    pub fn var_os(&self) -> Option<OsString> {
        std::env::var_os(self.name)
    }

    /// Whether the variable is set, to any value.
    pub fn is_set(&self) -> bool {
        std::env::var_os(self.name).is_some()
    }

    /// Whether an on/off switch is on: `1`, `true` or `on` is on, `0`, `false` or `off` is off,
    /// unset or empty is the default, and any other value warns once and is the default. A switch
    /// of another kind is on when it is set. Reads the environment at each call;
    /// [`switch_on!`](crate::switch_on) reads it once per call site.
    pub fn on(&self) -> bool {
        let raw = self.var_os();
        if self.kind == Kind::Bool && parse(raw.as_deref()) == OnOff::Unknown {
            warn_once(self.name, || {
                format!(
                    "baremetal: {}={:?} is not an on/off value (use 1, true or on; 0, false or off); \
                     keeping it {}",
                    self.name,
                    raw.as_deref().unwrap_or_default(),
                    self.default,
                )
            });
        }
        self.on_for(raw.as_deref())
    }

    /// What [`Switch::on`] answers when the variable holds `raw` (`None`: unset), without reading
    /// the environment and without a warning. Tests use it to try several values in one process.
    pub fn on_for(&self, raw: Option<&OsStr>) -> bool {
        if self.kind != Kind::Bool {
            return raw.is_some();
        }
        match parse(raw) {
            OnOff::On => true,
            OnOff::Off => false,
            OnOff::Unset | OnOff::Unknown => self.default == "on",
        }
    }
}

/// [`Switch::on`] read once per call site, for code that asks per draw or per dispatch.
#[macro_export]
macro_rules! switch_on {
    ($switch:expr) => {{
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| $switch.on())
    }};
}

/// Prints `message()` on stderr the first time `key` warns.
fn warn_once(key: &str, message: impl FnOnce() -> String) {
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_owned());
    if first {
        eprintln!("{}", message());
    }
}

/// The switch called `name` (with or without the `BAREMETAL_` prefix).
pub fn find(name: &str) -> Option<&'static Switch> {
    let full = name.strip_prefix("BAREMETAL_").unwrap_or(name);
    ALL.iter().find(|s| &s.name["BAREMETAL_".len()..] == full)
}

/// The `BAREMETAL_*` names among `names` that are not switches: typos, retired switches.
pub fn unknown<'a>(names: impl IntoIterator<Item = &'a OsStr>) -> Vec<String> {
    let mut out: Vec<String> = names
        .into_iter()
        .filter_map(OsStr::to_str)
        .filter(|n| n.starts_with("BAREMETAL_") && find(n).is_none())
        .map(str::to_owned)
        .collect();
    out.sort();
    out
}

/// Warns once on stderr about each `BAREMETAL_*` variable in the environment that is not a
/// switch, so a typo or a retired name is not silently ignored. Called at startup.
pub fn warn_unknown() {
    let vars: Vec<OsString> = std::env::vars_os().map(|(k, _)| k).collect();
    for name in unknown(vars.iter().map(OsString::as_os_str)) {
        warn_once(&name, || {
            format!(
                "baremetal: {name} is not a switch and does nothing (docs/switches.md lists them)"
            )
        });
    }
}

/// Declares the registry: one `const` per switch and [`ALL`].
///
/// `NAME: Kind = "default", Scope, Status, "purpose"`, then optionally `, requires OTHER` and
/// `, translation = true` before the `;`.
macro_rules! switches {
    ($( $name:ident: $kind:ident = $default:literal, $scope:ident, $status:ident, $purpose:literal
        $(, requires $req:ident)? $(, translation = $tr:literal)? ; )*) => {
        $(
            #[doc = $purpose]
            pub const $name: $crate::switches::Switch = $crate::switches::Switch {
                name: concat!("BAREMETAL_", stringify!($name)),
                kind: $crate::switches::Kind::$kind,
                default: $default,
                scope: $crate::switches::Scope::$scope,
                status: $crate::switches::Status::$status,
                purpose: $purpose,
                requires: $crate::switches::switches!(@requires $($req)?),
                translation: $crate::switches::switches!(@flag $($tr)?),
            };
        )*
        /// Every switch, in the order of the table.
        pub const ALL: &[$crate::switches::Switch] = &[$($name),*];
    };
    (@requires) => { None };
    (@requires $req:ident) => { Some(concat!("BAREMETAL_", stringify!($req))) };
    (@flag) => { false };
    (@flag $tr:literal) => { $tr };
}
pub(crate) use switches;

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> Option<&OsStr> {
        Some(OsStr::new(s))
    }

    fn switch_for_tests() -> Switch {
        Switch {
            name: "BAREMETAL_TEST_REGISTRY",
            kind: Kind::Bool,
            default: "off",
            scope: Scope::Diag,
            status: Status::Diagnostic,
            purpose: "Test input",
            requires: None,
            translation: false,
        }
    }

    #[test]
    fn names_are_unique_and_prefixed() {
        let mut seen = HashSet::new();
        for s in ALL {
            assert!(s.name.starts_with("BAREMETAL_"), "{}", s.name);
            assert!(seen.insert(s.name), "{} is declared twice", s.name);
        }
    }

    #[test]
    fn every_requirement_is_a_switch() {
        for s in ALL {
            if let Some(req) = s.requires {
                assert!(
                    find(req).is_some(),
                    "{} requires {req}, which is not a switch",
                    s.name
                );
                assert_ne!(req, s.name, "{} requires itself", s.name);
            }
        }
    }

    #[test]
    fn entries_are_consistent() {
        for s in ALL {
            assert!(
                !s.purpose.is_empty() && s.purpose.len() <= 120,
                "{}: purpose length {}",
                s.name,
                s.purpose.len()
            );
            assert!(
                !s.purpose.ends_with('.'),
                "{}: purpose ends with a full stop",
                s.name
            );
            if s.kind == Kind::Bool {
                assert!(
                    matches!(s.default, "on" | "off"),
                    "{}: default {}",
                    s.name,
                    s.default
                );
            }
            if s.status == Status::KillSwitch {
                assert_eq!(s.kind, Kind::Bool, "{}: a kill switch is on or off", s.name);
            }
        }
    }

    /// The one rule, pinned for the values testers type.
    #[test]
    fn on_off_values() {
        for v in ["1", "true", "on", "TRUE", "On", " 1 ", "\ton\n"] {
            assert_eq!(parse(os(v)), OnOff::On, "{v:?}");
        }
        for v in ["0", "false", "off", "FALSE", "Off", " 0 "] {
            assert_eq!(parse(os(v)), OnOff::Off, "{v:?}");
        }
        assert_eq!(parse(None), OnOff::Unset);
        assert_eq!(parse(os("")), OnOff::Unset);
        assert_eq!(parse(os("  ")), OnOff::Unset);
        for v in ["2", "00", "yes", "no", "enable", "1x", "-1"] {
            assert_eq!(parse(os(v)), OnOff::Unknown, "{v:?}");
        }
    }

    #[test]
    fn defaults_hold_for_unset_empty_and_unknown_values() {
        let off = switch_for_tests();
        let on = Switch {
            default: "on",
            ..off
        };
        for (s, default) in [(off, false), (on, true)] {
            assert_eq!(s.on_for(None), default);
            assert_eq!(s.on_for(os("")), default);
            assert_eq!(s.on_for(os("yes")), default);
            assert!(s.on_for(os("1")) && s.on_for(os("true")) && s.on_for(os("on")));
            assert!(!s.on_for(os("0")) && !s.on_for(os("false")) && !s.on_for(os("off")));
        }
        let path = Switch {
            kind: Kind::String,
            default: "unset",
            ..off
        };
        assert!(
            path.on_for(os("0")) && path.on_for(os("")) && !path.on_for(None),
            "a value switch is on when set"
        );
    }

    #[test]
    fn on_reads_the_environment() {
        // One test owns this name, so setting it cannot race another test.
        let s = Switch {
            name: "BAREMETAL_TEST_REGISTRY_ON",
            default: "on",
            ..switch_for_tests()
        };
        // SAFETY: no other test or thread reads this variable.
        unsafe {
            std::env::remove_var(s.name);
            assert!(s.on() && !s.is_set());
            std::env::set_var(s.name, "off");
            assert!(!s.on() && s.is_set());
            assert_eq!(s.var().as_deref(), Ok("off"));
            assert_eq!(s.var_os().as_deref(), os("off"));
            std::env::set_var(s.name, "maybe");
            assert!(s.on(), "an unknown value keeps the default");
            std::env::remove_var(s.name);
        }
    }

    #[test]
    fn switch_on_reads_once_per_site() {
        let once = Switch {
            name: "BAREMETAL_TEST_REGISTRY_ONCE",
            ..switch_for_tests()
        };
        let read = || crate::switch_on!(once);
        // SAFETY: no other test or thread reads this variable.
        unsafe { std::env::set_var(once.name, "1") };
        assert!(read());
        // SAFETY: as above.
        unsafe { std::env::remove_var(once.name) };
        assert!(read(), "the first answer stays");
        assert!(!once.on(), "on() reads again");
    }

    #[test]
    fn unknown_names_are_found() {
        let names = [
            "BAREMETAL_GAME_DIR",
            "BAREMETAL_GAME_DIRR",
            "HOME",
            "BAREMETAL_PRESENT_TOP",
        ]
        .map(OsStr::new);
        assert_eq!(
            unknown(names),
            ["BAREMETAL_GAME_DIRR", "BAREMETAL_PRESENT_TOP"]
        );
    }

    #[test]
    fn find_takes_either_spelling() {
        assert_eq!(
            find("BAREMETAL_GAME_DIR").map(|s| s.name),
            Some("BAREMETAL_GAME_DIR")
        );
        assert_eq!(find("GAME_DIR").map(|s| s.name), Some("BAREMETAL_GAME_DIR"));
        assert!(find("BAREMETAL_NOT_A_SWITCH").is_none());
    }
}
