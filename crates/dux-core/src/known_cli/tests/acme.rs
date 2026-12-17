//! How dux knows Acme: by its name, and nothing else.

use crate::known_cli::KnownCli;
use crate::known_cli::interface::Cli;
#[cfg(test)]
use crate::known_cli::interface::Samples;

/// Acme.
#[derive(Debug)]
pub(super) struct Acme;

/// Acme, as one of the CLIs dux knows.
pub(crate) const CLI: KnownCli = KnownCli::new(&Acme);

impl Cli for Acme {
    fn name(&self) -> &'static str {
        "acme"
    }

    fn display_name(&self) -> &'static str {
        "Acme"
    }

    #[cfg(test)]
    fn samples(&self) -> Samples {
        Samples::version("acme 3.1", "3.1")
    }
}
