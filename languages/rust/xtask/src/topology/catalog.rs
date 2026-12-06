//! The scheduling-class catalog: the profiles `.config/nextest.toml` defines,
//! each with the default filter that selects its tests.

use std::collections::BTreeMap;

use super::InputError;

/// Each profile's name and its `default-filter`, if it states one.
#[derive(Debug, Default)]
pub(crate) struct Catalog {
    pub(crate) filters: BTreeMap<String, Option<String>>,
}

impl Catalog {
    /// The catalog the nextest configuration `text` defines.
    pub(crate) fn parse(text: &str) -> Result<Self, InputError> {
        let document: toml::Table = text.parse().map_err(|error| {
            InputError::new(format!("the nextest configuration is unreadable: {error}"))
        })?;
        let profiles = match document.get("profile") {
            None => return Ok(Self::default()),
            Some(toml::Value::Table(profiles)) => profiles,
            Some(_) => return Err(InputError::new("the nextest `profile` key is no table")),
        };
        profiles
            .iter()
            .map(|(name, profile)| {
                let profile = profile.as_table().ok_or_else(|| {
                    InputError::new(format!("the nextest profile `{name}` is no table"))
                })?;
                // An override's filter would select differently on some
                // platform, so a profile states its one filter at top level.
                let overridden = profile
                    .get("overrides")
                    .and_then(toml::Value::as_array)
                    .is_some_and(|overrides| {
                        overrides
                            .iter()
                            .any(|entry| entry.get("default-filter").is_some())
                    });
                if overridden {
                    return Err(InputError::new(format!(
                        "the `{name}` profile overrides its default filter"
                    )));
                }
                let filter = profile
                    .get("default-filter")
                    .map(|filter| {
                        filter.as_str().map(str::to_owned).ok_or_else(|| {
                            InputError::new(format!(
                                "the `{name}` profile's default filter is no string"
                            ))
                        })
                    })
                    .transpose()?;
                Ok((name.clone(), filter))
            })
            .collect::<Result<_, _>>()
            .map(|filters| Self { filters })
    }
}

#[cfg(test)]
mod tests {
    use super::Catalog;

    #[test]
    fn reads_each_profile_and_its_filter() {
        let catalog = Catalog::parse(
            "[profile.dbfree]\ndefault-filter = 'all()'\n[profile.db]\nretries = 1\n",
        )
        .expect("a catalog");

        assert_eq!(catalog.filters["dbfree"].as_deref(), Some("all()"));
        assert_eq!(catalog.filters["db"], None);
        assert_eq!(catalog.filters.len(), 2);
    }

    #[test]
    fn refuses_what_is_no_profile_table() {
        for text in [
            "not toml [",
            "profile = 1\n",
            "[profile]\ndbfree = 1\n",
            "[profile.dbfree]\ndefault-filter = 1\n",
            "[profile.dbfree]\ndefault-filter = 'all()'\n[[profile.dbfree.overrides]]\nplatform = 'cfg(unix)'\ndefault-filter = 'none()'\n",
        ] {
            assert!(Catalog::parse(text).is_err(), "{text}");
        }
    }
}
