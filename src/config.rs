// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
Configuration files: how one is found and read, whatever is in it. The
struct, its keys and its defaults stay with the program; what is here
is the one rule every program wants and few get right the first time:

- a file that is **missing** may mean "use the defaults", but only
  where nobody named that file;
- a file that is there but **cannot be read or parsed** is always an
  error. Falling back to defaults then would run under settings nobody
  chose, and a typo would pass for a configuration.

A [Format] turns text into a value and gets the reading for free:
[`Format::read`] (the file must be there), [`Format::read_optional`]
and [`Format::read_or_default`] (it need not be), [`Format::load`] (it
must be if it was named). `Toml` and `Yaml` are behind the features
`config-toml` and `config-yaml`; another format, or another version of
those parsers, is three lines of `impl Format`.

[locate] picks the file: the one named, or the first of the usual
places that has one. [read_layers] reads several to merge, which
`Toml::merged` does for TOML.

```
# #[cfg(feature = "config-toml")] {
use std::path::Path;
use miniappkit::config::{Format, Toml};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Settings {
    workers: u32,
}

let settings: Settings = Toml::read_or_default(Path::new("/nonexistent/app.toml"))?;
assert_eq!(settings.workers, 0);
# }
# Ok::<(), miniappkit::config::ConfigError>(())
```
*/

use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/* ===== types ============================================================== */

/// What a parser failed with, whichever parser it was.
pub type ParseError = Box<dyn Error + Send + Sync + 'static>;

/// Why there is no configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// The file could not be read; [`is_not_found`](Self::is_not_found) tells a missing one apart.
    Read { path: PathBuf, source: io::Error },
    /// The file was read and is not a configuration: malformed, a wrong type, a key nobody knows.
    Parse { path: PathBuf, source: ParseError },
    /// The layers each parsed, but what they merge into is not a configuration.
    Merged { source: ParseError },
    /// No file was named and none of the usual places has one.
    Missing { candidates: Vec<PathBuf> },
}

/// Who chose the file being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The person running the program, with a `--config` or the like: the file must be there.
    Named,
    /// The program, as its usual place: no file there means no file.
    Default,
}

/// One file of a layered configuration, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub path: PathBuf,
    pub text: String,
}

/**
A configuration file format: [`parse`](Self::parse) is the format, the
rest is reading files by the rules of this module.
*/
pub trait Format {
    /// The value `text` describes.
    fn parse<T: DeserializeOwned>(text: &str) -> Result<T, ParseError>;

    /// The configuration at `path`, which must be there.
    fn read<T: DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
        parse_at::<Self, T>(path, &read_text(path)?)
    }

    /// The configuration at `path`; [None] if there is no such file.
    fn read_optional<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, ConfigError> {
        read_text_optional(path)?.map(|text| parse_at::<Self, T>(path, &text)).transpose()
    }

    /// The configuration at `path`; the defaults if there is no such file.
    fn read_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T, ConfigError> {
        Ok(Self::read_optional(path)?.unwrap_or_default())
    }

    /**
    The configuration at `path`: a file that was [named](Origin::Named)
    must be there, the program's [default](Origin::Default) one need not.
    */
    fn load<T: DeserializeOwned>(path: &Path, origin: Origin) -> Result<Option<T>, ConfigError> {
        match origin {
            Origin::Named => Self::read(path).map(Some),
            Origin::Default => Self::read_optional(path),
        }
    }
}

/// TOML, by the `toml` crate.
#[cfg(feature = "config-toml")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toml;

/// YAML, by the `serde_yaml` crate.
#[cfg(feature = "config-yaml")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yaml;

/* ===== finding and reading ================================================ */

/// The text of the file at `path`.
pub fn read_text(path: &Path) -> Result<String, ConfigError> {
    fs::read_to_string(path).map_err(|source| ConfigError::Read { path: path.to_path_buf(), source })
}

/// The text of the file at `path`; [None] if there is no such file, and only then.
pub fn read_text_optional(path: &Path) -> Result<Option<String>, ConfigError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.is_not_found() => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_at<F: Format + ?Sized, T: DeserializeOwned>(path: &Path, text: &str) -> Result<T, ConfigError> {
    F::parse(text).map_err(|source| ConfigError::Parse { path: path.to_path_buf(), source })
}

/**
The file to read: `named` as it is, there or not, since a file somebody
named is theirs to get wrong; else the first of `candidates` that is a
file. With neither, [`ConfigError::Missing`], which lists the places.
*/
pub fn locate<P: AsRef<Path>>(named: Option<&Path>, candidates: &[P]) -> Result<PathBuf, ConfigError> {
    if let Some(named) = named {
        return Ok(named.to_path_buf());
    }
    let mut candidates = candidates.iter().map(|path| path.as_ref());
    candidates.clone().find(|path| path.is_file()).map(Path::to_path_buf).ok_or_else(|| {
        ConfigError::Missing { candidates: candidates.by_ref().map(Path::to_path_buf).collect() }
    })
}

/**
The files of a layered configuration, in merge order: `named` alone if
one was named, and then it must be there; else those of `defaults` that
exist, later ones meant to override earlier ones. Only absence skips a
layer: one that is there and cannot be read is an error.
*/
pub fn read_layers<P: AsRef<Path>>(named: Option<&Path>, defaults: &[P]) -> Result<Vec<Layer>, ConfigError> {
    if let Some(path) = named {
        return Ok(vec![Layer { path: path.to_path_buf(), text: read_text(path)? }]);
    }
    let mut layers: Vec<Layer> = Vec::new();
    for path in defaults.iter().map(|path| path.as_ref()) {
        if let Some(text) = read_text_optional(path)? {
            layers.push(Layer { path: path.to_path_buf(), text });
        }
    }
    Ok(layers)
}

/* ===== formats ============================================================ */

#[cfg(feature = "config-toml")]
impl Format for Toml {
    fn parse<T: DeserializeOwned>(text: &str) -> Result<T, ParseError> {
        toml::from_str(text).map_err(Into::into)
    }
}

#[cfg(feature = "config-toml")]
impl Toml {
    /**
    The configuration `layers` merge into, later ones over earlier
    ones as [`merge_tables`](Self::merge_tables) has it. No layers at
    all is an empty table, so a `T` that is all defaults comes out as
    its defaults.
    */
    pub fn merged<T: DeserializeOwned>(layers: &[Layer]) -> Result<T, ConfigError> {
        let mut merged = toml::Table::new();
        for layer in layers {
            let table: toml::Table = parse_at::<Self, _>(&layer.path, &layer.text)?;
            Self::merge_tables(&mut merged, table);
        }
        toml::Value::Table(merged).try_into().map_err(|e: toml::de::Error| ConfigError::Merged { source: e.into() })
    }

    /**
    Merge `over` into `base`: a table merges key by key, anything else
    replaces what was there whole. An array in `over` replaces the
    array in `base`; nothing is appended.
    */
    pub fn merge_tables(base: &mut toml::Table, over: toml::Table) {
        for (key, value) in over {
            match (base.get_mut(&key), value) {
                (Some(toml::Value::Table(below)), toml::Value::Table(above)) => Self::merge_tables(below, above),
                (_, value) => {
                    base.insert(key, value);
                }
            }
        }
    }
}

#[cfg(feature = "config-yaml")]
impl Format for Yaml {
    fn parse<T: DeserializeOwned>(text: &str) -> Result<T, ParseError> {
        serde_yaml::from_str(text).map_err(Into::into)
    }
}

/* ===== ConfigError ======================================================== */

impl ConfigError {
    /// There is no file at the path that was to be read.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Read { source, .. } if source.kind() == ErrorKind::NotFound)
    }

    /// The file the error is about, where it is about one.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Read { path, .. } | Self::Parse { path, .. } => Some(path),
            Self::Merged { .. } | Self::Missing { .. } => None,
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(f, "reading {}: {source}", path.display()),
            Self::Parse { path, source } => write!(f, "parsing {}: {source}", path.display()),
            Self::Merged { source } => write!(f, "the merged configuration: {source}"),
            Self::Missing { candidates } => {
                let places: Vec<String> = candidates.iter().map(|path| path.display().to_string()).collect();
                write!(f, "no configuration: none of {} is there, and none was named", places.join(", "))
            }
        }
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Parse { source, .. } | Self::Merged { source } => Some(source.as_ref()),
            Self::Missing { .. } => None,
        }
    }
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use std::slice;

    use serde::Deserialize;
    use tempfile::TempDir;

    use super::*;

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Sample {
        n: u32,
        names: Vec<String>,
        nested: Nested,
    }

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Nested {
        a: u32,
        b: u32,
    }

    /// `n = <number>`, and nothing else: a format with no parser behind it.
    struct Line;

    impl Format for Line {
        fn parse<T: DeserializeOwned>(text: &str) -> Result<T, ParseError> {
            let number: u32 = text.trim().strip_prefix("n = ").ok_or("not `n = <number>`")?.parse()?;
            Ok(T::deserialize(serde::de::value::MapDeserializer::<_, serde::de::value::Error>::new(
                [("n", number)].into_iter(),
            ))?)
        }
    }

    fn scratch() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_missing_file_is_defaults_and_a_broken_one_never_is() {
        let dir = scratch();
        let path = dir.path().join("c.conf");
        assert_eq!(Line::read_or_default::<Sample>(&path).unwrap(), Sample::default());
        assert_eq!(Line::read_optional::<Sample>(&path).unwrap(), None);
        let missing = Line::read::<Sample>(&path).unwrap_err();
        assert!(missing.is_not_found() && missing.path() == Some(&path), "{missing}");
        assert!(missing.to_string().starts_with(&format!("reading {}: ", path.display())), "{missing}");

        fs::write(&path, "n = 7\n").unwrap();
        assert_eq!(Line::read_or_default::<Sample>(&path).unwrap().n, 7);
        assert_eq!(Line::read::<Sample>(&path).unwrap().n, 7);

        fs::write(&path, "n = \n").unwrap();
        for broken in [Line::read_or_default::<Sample>(&path).map(|_| ()), Line::read_optional::<Sample>(&path).map(|_| ())] {
            let broken = broken.unwrap_err();
            assert!(matches!(broken, ConfigError::Parse { .. }) && !broken.is_not_found(), "{broken}");
            assert!(broken.to_string().starts_with(&format!("parsing {}: ", path.display())), "{broken}");
            assert!(broken.source().is_some());
        }
        // there, and not readable as text: an error, not a missing file
        let unreadable = Line::read_or_default::<Sample>(dir.path()).unwrap_err();
        assert!(matches!(unreadable, ConfigError::Read { .. }) && !unreadable.is_not_found(), "{unreadable}");
    }

    #[test]
    fn a_named_file_must_be_there_and_the_default_one_need_not() {
        let dir = scratch();
        let path = dir.path().join("c.conf");
        assert_eq!(Line::load::<Sample>(&path, Origin::Default).unwrap(), None);
        assert!(Line::load::<Sample>(&path, Origin::Named).unwrap_err().is_not_found());
        fs::write(&path, "n = 3").unwrap();
        for origin in [Origin::Named, Origin::Default] {
            assert_eq!(Line::load::<Sample>(&path, origin).unwrap().map(|s| s.n), Some(3));
        }
        fs::write(&path, "nonsense").unwrap();
        for origin in [Origin::Named, Origin::Default] {
            assert!(matches!(Line::load::<Sample>(&path, origin), Err(ConfigError::Parse { .. })));
        }
    }

    #[test]
    fn the_file_named_or_the_first_there_is() {
        let dir = scratch();
        let (local, system) = (dir.path().join("config.yaml"), dir.path().join("etc.yaml"));
        let candidates = [local.clone(), system.clone()];
        let named = Path::new("elsewhere.yaml");
        assert_eq!(locate(Some(named), &candidates).unwrap(), named, "named, even if not there");
        let none = locate(None, &candidates).unwrap_err();
        assert!(matches!(&none, ConfigError::Missing { candidates } if candidates.len() == 2), "{none}");
        let said: String = none.to_string();
        assert!(said.contains("config.yaml, ") && said.contains("etc.yaml is there"), "{said}");
        fs::write(&system, "").unwrap();
        assert_eq!(locate(None, &candidates).unwrap(), system);
        fs::write(&local, "").unwrap();
        assert_eq!(locate(None, &candidates).unwrap(), local);
        // a directory by a candidate's name is no configuration file
        assert!(locate(None, &[dir.path()]).is_err());
    }

    #[test]
    fn layers_are_the_named_file_alone_or_the_defaults_that_exist() {
        let dir = scratch();
        let (base, local, named) = (dir.path().join("base"), dir.path().join("local"), dir.path().join("named"));
        let defaults = [base.clone(), local.clone()];
        assert_eq!(read_layers(None, &defaults).unwrap(), []);
        fs::write(&local, "over").unwrap();
        let paths = |layers: Vec<Layer>| layers.into_iter().map(|l| l.path).collect::<Vec<_>>();
        assert_eq!(paths(read_layers(None, &defaults).unwrap()), slice::from_ref(&local));
        fs::write(&base, "under").unwrap();
        let both: Vec<Layer> = read_layers(None, &defaults).unwrap();
        assert_eq!(both[0], Layer { path: base.clone(), text: "under".into() });
        assert_eq!(both[1].text, "over");

        assert!(read_layers(Some(&named), &defaults).unwrap_err().is_not_found());
        fs::write(&named, "alone").unwrap();
        assert_eq!(paths(read_layers(Some(&named), &defaults).unwrap()), [named]);
        // a layer that is there and cannot be read is not skipped
        let unreadable = read_layers(None, &[dir.path().to_path_buf(), local]).unwrap_err();
        assert!(!unreadable.is_not_found(), "{unreadable}");
    }

    #[cfg(feature = "config-toml")]
    #[test]
    fn toml_reads_and_refuses_a_stray_key() {
        let dir = scratch();
        let path = dir.path().join("c.toml");
        fs::write(&path, "n = 7\nnames = ['a']\n[nested]\nb = 2\n").unwrap();
        let sample: Sample = Toml::read(&path).unwrap();
        assert_eq!(sample, Sample { n: 7, names: vec!["a".into()], nested: Nested { a: 0, b: 2 } });
        fs::write(&path, "m = 7\n").unwrap();
        let stray = Toml::read_or_default::<Sample>(&path).unwrap_err();
        assert!(matches!(stray, ConfigError::Parse { .. }) && stray.to_string().contains("unknown field"), "{stray}");
    }

    #[cfg(feature = "config-toml")]
    #[test]
    fn toml_layers_merge_tables_and_replace_the_rest() {
        let layer = |name: &str, text: &str| Layer { path: name.into(), text: text.into() };
        let base = layer("base", "n = 1\nnames = ['a', 'b']\n[nested]\na = 1\nb = 1\n");
        let over = layer("over", "names = ['c']\n[nested]\nb = 2\n");
        let merged: Sample = Toml::merged(&[base.clone(), over]).unwrap();
        assert_eq!(merged, Sample { n: 1, names: vec!["c".into()], nested: Nested { a: 1, b: 2 } });
        assert_eq!(Toml::merged::<Sample>(&[]).unwrap(), Sample::default());

        let malformed = Toml::merged::<Sample>(&[base.clone(), layer("broken", "n = ")]).unwrap_err();
        assert_eq!(malformed.path(), Some(Path::new("broken")), "{malformed}");
        // each layer is TOML, but what they come to has a key nobody knows
        let stray = Toml::merged::<Sample>(&[base, layer("stray", "[nested]\nc = 3\n")]).unwrap_err();
        assert!(matches!(stray, ConfigError::Merged { .. }) && stray.path().is_none(), "{stray}");
        assert!(stray.to_string().starts_with("the merged configuration: "), "{stray}");
    }

    #[cfg(feature = "config-yaml")]
    #[test]
    fn yaml_reads_and_refuses_a_stray_key() {
        let dir = scratch();
        let path = dir.path().join("c.yaml");
        fs::write(&path, "n: 7\nnames: [a]\nnested:\n  b: 2\n").unwrap();
        let sample: Sample = Yaml::read(&path).unwrap();
        assert_eq!(sample, Sample { n: 7, names: vec!["a".into()], nested: Nested { a: 0, b: 2 } });
        assert_eq!(Yaml::load::<Sample>(&dir.path().join("none.yaml"), Origin::Default).unwrap(), None);
        fs::write(&path, "m: 7\n").unwrap();
        let stray = Yaml::read::<Sample>(&path).unwrap_err();
        assert!(matches!(stray, ConfigError::Parse { .. }) && stray.to_string().contains("unknown field"), "{stray}");
    }
}
