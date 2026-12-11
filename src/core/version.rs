use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AppVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl AppVersion {
    #[cfg(test)]
    pub const ZERO: Self = Self {
        major: 0,
        minor: 0,
        patch: 0,
    };

    #[cfg(test)]
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub const fn is_unbounded(self) -> bool {
        self.major == 0 && self.minor == 0 && self.patch == 0
    }

    pub fn from_le_bytes(bytes: &[u8]) -> Self {
        Self {
            major: u16::from_le_bytes([bytes[0], bytes[1]]),
            minor: u16::from_le_bytes([bytes[2], bytes[3]]),
            patch: u16::from_le_bytes([bytes[4], bytes[5]]),
        }
    }

    #[cfg(test)]
    pub fn to_le_bytes(self) -> [u8; 6] {
        let a = self.major.to_le_bytes();
        let b = self.minor.to_le_bytes();
        let c = self.patch.to_le_bytes();
        [a[0], a[1], b[0], b[1], c[0], c[1]]
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.trim().split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    pub fn current() -> Self {
        Self::parse(env!("COUNTING_MOMO_VERSION"))
            .expect("build.rs validates COUNTING_MOMO_VERSION as X.Y.Z")
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}
