//! Switch profiles: named sets of switch values in `profiles/*.toml` (#513).
//!
//! A run takes one profile: `--profile <name>` on the command line, else `BAREMETAL_PROFILE`, else
//! `default`. The profile sets each of its switches that the environment does not set, so an
//! explicit variable always wins. A profile is a shipped name (`default`, `best`, `diagnostic`,
//! built into the binary), a file `profiles/<name>.toml` under the current folder, or the path of
//! a `.toml` file.
//!
//! ```toml
//! description = "One line on what the profile is for"
//! extends = "default"            # optional: another profile, applied first
//!
//! [switches]
//! GUESS_GRAPHICS = true          # on/off: true, false, or "1" / "0"
//! OUTPUT = "1280x720"            # a value, as text (a number may be written bare)
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::{Kind, OnOff, Switch};

/// The profiles in the repository's `profiles/` folder, built into the binary.
pub const SHIPPED: &[(&str, &str)] = &[
    ("default", include_str!("../../../../profiles/default.toml")),
    ("best", include_str!("../../../../profiles/best.toml")),
    (
        "diagnostic",
        include_str!("../../../../profiles/diagnostic.toml"),
    ),
];

/// A profile with its `extends` chain resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub description: String,
    /// The switches it sets, in table order, each with its value as the environment holds it.
    pub switches: Vec<(&'static Switch, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    description: String,
    extends: Option<String>,
    #[serde(default)]
    switches: BTreeMap<String, toml::Value>,
}

/// Loads the profile `name`: a shipped one, `profiles/<name>.toml`, or a path to a `.toml` file.
pub fn load(name: &str) -> Result<Profile> {
    load_with(name, &|name| read(name), 0)
}

/// The text of profile `name`, from where [`load`] looks.
fn read(name: &str) -> Result<String> {
    if let Some((_, text)) = SHIPPED.iter().find(|(n, _)| *n == name) {
        return Ok((*text).to_owned());
    }
    let local = Path::new("profiles").join(format!("{name}.toml"));
    let path = if name.ends_with(".toml") {
        Path::new(name)
    } else {
        local.as_path()
    };
    if path.is_file() {
        return std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()));
    }
    let shipped: Vec<&str> = SHIPPED.iter().map(|(n, _)| *n).collect();
    bail!(
        "no switch profile {name:?}: use one of {shipped:?}, a file under profiles/, or a .toml path"
    )
}

/// [`load`] with `read` for the text of a profile, so tests need no files.
fn load_with(name: &str, read: &dyn Fn(&str) -> Result<String>, depth: usize) -> Result<Profile> {
    if depth > 8 {
        bail!("switch profile {name:?}: extends goes more than 8 levels deep (a loop?)");
    }
    let text = read(name)?;
    let file: File = toml::from_str(&text).with_context(|| format!("switch profile {name:?}"))?;
    let mut switches: Vec<(&'static Switch, String)> = match &file.extends {
        Some(base) => load_with(base, read, depth + 1)?.switches,
        None => Vec::new(),
    };
    for (key, value) in &file.switches {
        let switch = super::find(key).with_context(|| {
            format!("switch profile {name:?}: {key} is not a switch (docs/switches.md)")
        })?;
        let value =
            text_of(switch, value).with_context(|| format!("switch profile {name:?}: {key}"))?;
        switches.retain(|(s, _)| s.name != switch.name);
        switches.push((switch, value));
    }
    let order = |s: &Switch| super::ALL.iter().position(|a| a.name == s.name);
    switches.sort_by_key(|(s, _)| order(s));
    Ok(Profile {
        name: name.to_owned(),
        description: file.description,
        switches,
    })
}

/// The value a profile gives `switch`, as the environment would hold it.
fn text_of(switch: &Switch, value: &toml::Value) -> Result<String> {
    let text = match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Boolean(b) => (if *b { "1" } else { "0" }).to_owned(),
        toml::Value::Integer(n) => n.to_string(),
        toml::Value::Float(x) => x.to_string(),
        other => bail!("{other} is not a switch value (text, a number or true/false)"),
    };
    if switch.kind == Kind::Bool
        && !matches!(super::parse(Some(text.as_ref())), OnOff::On | OnOff::Off)
    {
        bail!("{text:?} is not an on/off value (true, false, \"1\" or \"0\")");
    } else if switch.kind != Kind::Bool && matches!(value, toml::Value::Boolean(_)) {
        bail!("takes a value, not true or false");
    }
    Ok(text)
}

/// Which profile a run takes: `--profile <name>` (or `--profile=<name>`) in `args`, else the
/// value of `BAREMETAL_PROFILE` (`env`), else `default`. An old numeric `BAREMETAL_PROFILE` (the
/// call timer, now `BAREMETAL_TRACE_CALL_TIMES`) is not a profile name: it gives `default` too.
pub fn chosen(args: impl IntoIterator<Item = std::ffi::OsString>, env: Option<&str>) -> String {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else { continue };
        if arg == "--profile" {
            if let Some(name) = args.next().and_then(|a| a.into_string().ok()) {
                return name;
            }
        } else if let Some(name) = arg.strip_prefix("--profile=") {
            return name.to_owned();
        }
    }
    match env {
        Some(name) if !name.trim().is_empty() && !is_call_timer(name) => name.trim().to_owned(),
        _ => "default".to_owned(),
    }
}

/// Whether a `BAREMETAL_PROFILE` value is the old call timer's seconds.
fn is_call_timer(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// The `(name, value)` pairs `profile` sets, leaving out each switch `is_set` says the
/// environment sets already.
pub fn to_set(profile: &Profile, is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, String)> {
    profile
        .switches
        .iter()
        .filter(|(s, _)| !is_set(s.name))
        .map(|(s, v)| (s.name, v.clone()))
        .collect()
}

/// Applies the run's profile to the environment ([`chosen`] from the process's arguments) and
/// prints one line naming it and what it set. Also moves an old numeric `BAREMETAL_PROFILE` to
/// `BAREMETAL_TRACE_CALL_TIMES`, with a warning.
///
/// # Safety
///
/// It sets environment variables: call it first thing in `main`, before any other thread starts.
pub unsafe fn apply_to_env() -> Result<Profile> {
    let env = crate::switches::PROFILE.var().ok();
    if let Some(value) = env.as_deref().filter(|v| is_call_timer(v)) {
        eprintln!(
            "baremetal: BAREMETAL_PROFILE={value} as seconds is deprecated: use BAREMETAL_TRACE_CALL_TIMES={value}; \
             BAREMETAL_PROFILE now names a switch profile"
        );
        if !crate::switches::TRACE_CALL_TIMES.is_set() {
            // SAFETY: the caller runs this before any other thread starts.
            unsafe { std::env::set_var(crate::switches::TRACE_CALL_TIMES.name, value.trim()) };
        }
    }
    let profile = load(&chosen(std::env::args_os(), env.as_deref()))?;
    let set = to_set(&profile, |name| std::env::var_os(name).is_some());
    for (name, value) in &set {
        // SAFETY: the caller runs this before any other thread starts.
        unsafe { std::env::set_var(name, value) };
    }
    let list: Vec<String> = set.iter().map(|(n, v)| format!("{n}={v}")).collect();
    eprintln!(
        "baremetal: switch profile {}: {}",
        profile.name,
        if list.is_empty() {
            "nothing to set".to_owned()
        } else {
            list.join(" ")
        }
    );
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn from(files: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Result<String> {
        move |name| {
            files
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, t)| (*t).to_owned())
                .with_context(|| format!("no {name}"))
        }
    }

    #[test]
    fn shipped_profiles_load_and_name_only_switches() {
        for (name, _) in SHIPPED {
            let profile = load(name).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(!profile.description.is_empty(), "{name}");
        }
        let best = load("best").unwrap();
        let get = |n: &str| {
            best.switches
                .iter()
                .find(|(s, _)| s.name == n)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(
            get("BAREMETAL_GUESS_GRAPHICS"),
            Some("1"),
            "best extends default"
        );
        assert_eq!(get("BAREMETAL_CONSOLE_PIPELINES"), Some("0"));
        assert_eq!(get("BAREMETAL_OUTPUT"), Some("1280x720"));
    }

    #[test]
    fn extends_applies_the_base_first_and_the_profile_wins() {
        const FILES: &[(&str, &str)] = &[
            (
                "base",
                "description = \"b\"\n[switches]\nGUESS_GRAPHICS = true\nOUTPUT = \"1920x1080\"\n",
            ),
            (
                "top",
                "description = \"t\"\nextends = \"base\"\n[switches]\nBAREMETAL_OUTPUT = \"1280x720\"\nUPSCALER = 6\n",
            ),
        ];
        let top = load_with("top", &from(FILES), 0).unwrap();
        let pairs: Vec<(&str, &str)> = top
            .switches
            .iter()
            .map(|(s, v)| (s.name, v.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("BAREMETAL_OUTPUT", "1280x720"),
                ("BAREMETAL_UPSCALER", "6"),
                ("BAREMETAL_GUESS_GRAPHICS", "1")
            ]
        );
    }

    #[test]
    fn bad_profiles_are_refused() {
        const FILES: &[(&str, &str)] = &[
            (
                "typo",
                "description = \"x\"\n[switches]\nGUESS_GRAPHIC = true\n",
            ),
            (
                "not_on_off",
                "description = \"x\"\n[switches]\nGUESS_GRAPHICS = \"yes\"\n",
            ),
            (
                "bool_value",
                "description = \"x\"\n[switches]\nOUTPUT = true\n",
            ),
            ("loop", "description = \"x\"\nextends = \"loop\"\n"),
            ("unknown_key", "description = \"x\"\nswitch = 1\n"),
        ];
        for (name, _) in FILES {
            assert!(load_with(name, &from(FILES), 0).is_err(), "{name} loads");
        }
    }

    #[test]
    fn the_command_line_wins_over_the_environment() {
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            chosen(
                args(&["baremetal", "run", "--profile", "best"]),
                Some("diagnostic")
            ),
            "best"
        );
        assert_eq!(
            chosen(args(&["baremetal", "--profile=diagnostic", "run"]), None),
            "diagnostic"
        );
        assert_eq!(chosen(args(&["baremetal", "run"]), Some("best")), "best");
        assert_eq!(chosen(args(&["baremetal", "run"]), None), "default");
        assert_eq!(
            chosen(args(&["baremetal", "run"]), Some("30")),
            "default",
            "old call-timer seconds"
        );
        assert_eq!(chosen(args(&["baremetal", "run"]), Some(" ")), "default");
    }

    #[test]
    fn explicit_variables_win_over_the_profile() {
        let best = load("best").unwrap();
        let set = to_set(&best, |name| name == "BAREMETAL_OUTPUT");
        assert!(set.iter().all(|(n, _)| *n != "BAREMETAL_OUTPUT"));
        assert!(
            set.iter()
                .any(|(n, v)| *n == "BAREMETAL_UPSCALER" && v == "6")
        );
    }
}
