//! The program's name and identity. Renaming the app means changing these
//! constants plus `name` and `[[bin]] name` in Cargo.toml, and the defines at
//! the top of installer/windows/roomhop.iss. Nothing else in the code spells
//! the name out.

/// Display name, used in window titles, the tray tooltip, the web app and help text.
pub const NAME: &str = "Roomhop";

/// Command name, also used for config/data folder names and file names.
pub const BIN: &str = "roomhop";

/// Reverse-domain parts for the OS config dirs (`directories` crate).
pub const QUALIFIER: &str = "nl";
pub const ORG: &str = "cynbun";

/// One-line description for `--help`, the web app and the README.
pub const TAGLINE: &str = "Hop between display setups from the tray, a hotkey or your phone.";

/// Default port for the web app (phone and local settings page).
pub const DEFAULT_PORT: u16 = 47821;

/// Accent colour used by the web app and the confirm window.
pub const ACCENT: &str = "#ff6f91";
