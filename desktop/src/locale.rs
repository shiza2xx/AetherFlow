use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Language {
    #[default]
    En,
    Ru,
}

impl Language {
    pub(crate) fn text<'a>(self, en: &'a str, ru: &'a str) -> &'a str {
        match self { Self::En => en, Self::Ru => ru }
    }
}
