use clap::ValueEnum;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Console {
    SeriesX,
    SeriesS,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ConsoleRequest {
    Automatic,
    SeriesX,
    SeriesS,
}

#[cfg(any(target_os = "macos", test))]
const GIB: u64 = 1 << 30;
#[cfg(any(target_os = "macos", test))]
const MIN_SERIES_X_MEMORY: u64 = 24 * GIB;

impl ConsoleRequest {
    pub(crate) fn resolve(self) -> Console {
        #[cfg(target_os = "macos")]
        {
            use baremetal_core::switches::ALLOW_SERIES_X_LOW_MEMORY;

            // Foundation reads the Mac's physical memory (hw.memsize), including under Rosetta.
            let bytes = objc2_foundation::NSProcessInfo::processInfo().physicalMemory();
            let console = self.for_mac(bytes, ALLOW_SERIES_X_LOW_MEMORY.on());
            if matches!(self, Self::SeriesX) && console == Console::SeriesS {
                if bytes == 0 {
                    eprintln!(
                        "Using Series S because the Mac's physical memory could not be read."
                    );
                } else {
                    eprintln!(
                        "Using Series S because Series X requires at least 24 GB of physical memory on this Mac."
                    );
                }
            }
            console
        }
        #[cfg(not(target_os = "macos"))]
        match self {
            Self::SeriesS => Console::SeriesS,
            Self::Automatic | Self::SeriesX => Console::SeriesX,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn for_mac(self, bytes: u64, allow_low_memory: bool) -> Console {
        match self {
            Self::Automatic if bytes >= 32 * GIB => Console::SeriesX,
            Self::SeriesX if bytes >= MIN_SERIES_X_MEMORY || allow_low_memory => Console::SeriesX,
            _ => Console::SeriesS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baremetal_core::switches::ALLOW_SERIES_X_LOW_MEMORY;
    use std::ffi::OsStr;

    #[test]
    fn automatic_uses_series_x_from_32_gib() {
        for gib in [0, 8, 16, 18, 24, 31] {
            assert_eq!(
                ConsoleRequest::Automatic.for_mac(gib * GIB, false),
                Console::SeriesS,
                "{gib} GiB"
            );
        }
        for gib in [32, 36, 48] {
            assert_eq!(
                ConsoleRequest::Automatic.for_mac(gib * GIB, false),
                Console::SeriesX,
                "{gib} GiB"
            );
        }
    }

    #[test]
    fn explicit_series_x_requires_24_gib_or_the_tester_override() {
        for gib in [0, 8, 16, 18, 23] {
            assert_eq!(
                ConsoleRequest::SeriesX.for_mac(gib * GIB, false),
                Console::SeriesS,
                "{gib} GiB"
            );
        }
        for gib in [24, 32, 36, 48] {
            assert_eq!(
                ConsoleRequest::SeriesX.for_mac(gib * GIB, false),
                Console::SeriesX,
                "{gib} GiB"
            );
            assert_eq!(
                ConsoleRequest::SeriesS.for_mac(gib * GIB, false),
                Console::SeriesS,
                "{gib} GiB"
            );
        }
        for value in [None, Some("0"), Some("true"), Some("1")] {
            let allow = ALLOW_SERIES_X_LOW_MEMORY.on_for(value.map(OsStr::new));
            let expected = if value == Some("1") {
                Console::SeriesX
            } else {
                Console::SeriesS
            };
            assert_eq!(
                ConsoleRequest::SeriesX.for_mac(18 * GIB, allow),
                expected,
                "{value:?}"
            );
            assert_eq!(
                ConsoleRequest::SeriesS.for_mac(18 * GIB, allow),
                Console::SeriesS
            );
            assert_eq!(
                ConsoleRequest::Automatic.for_mac(18 * GIB, allow),
                Console::SeriesS
            );
        }
    }
}
