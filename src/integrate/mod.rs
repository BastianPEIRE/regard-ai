//! Intégration dans Claude Code et OpenCode.

use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Tool {
    Claude,
    Opencode,
}

impl Tool {
    /// Nom enregistré avec les analyses.
    pub fn agent(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Opencode => "opencode",
        }
    }
}
