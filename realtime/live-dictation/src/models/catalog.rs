//! The models this app offers: `catalog.json`, pinned by revision and SHA-256. It is built from
//! `models/local-stt-catalog.json` (the models that know Russian) plus our GigaAM-v4, which
//! lives inside the public ParaSlov APK and is taken from it by byte ranges.

use std::path::Path;

use serde::Deserialize;

/// The model that is recommended and needs neither a GPU nor the engine.
pub const DEFAULT: &str = "gigaam-v4";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// ONNX files run by the app itself.
    Gigaam,
    /// One GGUF file run by `kwispr-engine`.
    Gguf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Main,
    More,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// File name once installed.
    pub name: String,
    /// Size once installed.
    pub size: u64,
    pub sha256: String,
    /// Where the zip entry's local header starts, for a part taken out of an archive.
    #[serde(default)]
    pub offset: Option<u64>,
    /// Bytes to download when they differ from `size`.
    #[serde(default)]
    pub stored: Option<u64>,
    /// The downloaded bytes are a raw deflate stream.
    #[serde(default)]
    pub deflate: bool,
}

impl Part {
    pub fn download_size(&self) -> u64 {
        self.stored.unwrap_or(self.size)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    /// The slug of `kwispr-models.py`.
    pub id: String,
    pub name: String,
    pub group: Group,
    pub live: bool,
    pub kind: Kind,
    pub description: String,
    pub languages: String,
    /// Language code asked of a GGUF model.
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub memory_mib: u32,
    /// The repository commit the file is taken from; the tests compare it.
    #[serde(default)]
    #[allow(dead_code)]
    pub revision: String,
    /// Tried in this order.
    pub urls: Vec<String>,
    pub parts: Vec<Part>,
}

impl Model {
    pub fn download_size(&self) -> u64 {
        self.parts.iter().map(Part::download_size).sum()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub models: Vec<Model>,
}

impl Catalog {
    pub fn parse(text: &str) -> Result<Self, String> {
        let catalog: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for model in &catalog.models {
            if model.urls.is_empty() || model.parts.is_empty() {
                return Err(format!("{}: nothing to download", model.id));
            }
            for part in &model.parts {
                if Path::new(&part.name).file_name() != Some(part.name.as_ref()) {
                    return Err(format!("{}: bad file name {:?}", model.id, part.name));
                }
                if part.sha256.len() != 64 {
                    return Err(format!("{}: bad checksum", model.id));
                }
            }
        }
        Ok(catalog)
    }

    /// The bundled catalogue; `KWISPR_LIVE_CATALOG=file` replaces it, for tests.
    pub fn load() -> Self {
        if let Some(path) = std::env::var_os("KWISPR_LIVE_CATALOG") {
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| Self::parse(&text))
            {
                Ok(catalog) => return catalog,
                Err(error) => log::error!("{}: {error}", Path::new(&path).display()),
            }
        }
        Self::bundled()
    }

    pub fn bundled() -> Self {
        Self::parse(include_str!("../../catalog.json")).expect("the bundled catalogue is valid")
    }

    pub fn get(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The GGUF entries are those of the shared catalogue: same revision, file and checksum,
    /// so that either program sees what the other installed.
    #[test]
    fn matches_the_shared_catalogue() {
        let shared: serde_json::Value =
            serde_json::from_str(include_str!("../../../../models/local-stt-catalog.json"))
                .unwrap();
        let shared = shared["models"].as_array().unwrap();
        let ours = Catalog::bundled();
        let russian = shared
            .iter()
            .filter(|m| m["languages"].as_array().unwrap().iter().any(|l| l == "ru"));
        let gguf = ours.models.iter().filter(|m| m.kind == Kind::Gguf);
        assert_eq!(russian.count(), gguf.clone().count());
        for model in gguf {
            let theirs = shared.iter().find(|m| m["slug"] == *model.id).unwrap();
            assert_eq!(theirs["revision"], *model.revision);
            assert_eq!(theirs["capabilities"]["streaming"], model.live);
            let file = theirs["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["quant"] == theirs["default_quant"])
                .unwrap();
            let part = &model.parts[0];
            assert_eq!(file["filename"], *part.name);
            assert_eq!(file["sha256"], *part.sha256);
            assert_eq!(file["size_bytes"], part.size);
        }
        assert_eq!(ours.models[0].id, DEFAULT);
    }
}
