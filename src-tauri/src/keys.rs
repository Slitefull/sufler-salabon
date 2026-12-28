//! API keys, kept in the system's password store.

use keyring::{Entry, Error};
use serde::Deserialize;

const APP: &str = "dev.sufler.desktop";

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Claude,
    Soniox,
}

impl Service {
    fn entry(self) -> Result<Entry, String> {
        let name = match self {
            Self::Claude => "claude",
            Self::Soniox => "soniox",
        };
        Entry::new(APP, name).map_err(failed)
    }

    /// A key that can't be read counts as missing. Saving one again shows what is wrong.
    pub fn load(self) -> Option<String> {
        self.entry().ok()?.get_password().ok()
    }

    pub fn store(self, key: &str) -> Result<(), String> {
        self.entry()?.set_password(key).map_err(failed)
    }
}

fn failed(error: Error) -> String {
    format!("Сховище паролів недоступне: {error}")
}
