use super::*;

pub const KEY: &str = "update-channel";

#[derive(Clone, Copy, Debug, Default)]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

impl Channel {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "stable" => Some(Self::Stable),
            "nightly" => Some(Self::Nightly),
            _ => None,
        }
    }

    pub fn configured() -> Result<Self> {
        let saved = settings::saved()?;
        Ok(Self::parse(settings::value(&saved, KEY)).unwrap_or_default())
    }

    pub fn accepts(self, release: &Json) -> bool {
        !release.yes("draft") && (matches!(self, Self::Nightly) || !release.yes("prerelease"))
    }
}
