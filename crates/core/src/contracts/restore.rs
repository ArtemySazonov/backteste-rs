//! Replay the schedule's invariants when restoring a checkpoint.
use super::{ContractSchedule, InstrumentTerms};
use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

// Deserializing directly to a BTreeMap silently overwrites earlier keys.
// Either a repeated symbol or a repeated date can erase economic terms.
struct Unique<K, V>(BTreeMap<K, V>);

impl<'de, K, V> Deserialize<'de> for Unique<K, V>
where
    K: Ord + Deserialize<'de>,
    V: Deserialize<'de>,
{
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Map<K, V>(PhantomData<(K, V)>);
        impl<'de, K: Ord + Deserialize<'de>, V: Deserialize<'de>> Visitor<'de> for Map<K, V> {
            type Value = Unique<K, V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a contract schedule with unique keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = source.next_entry()? {
                    if entries.insert(key, value).is_some() {
                        return Err(Error::custom("duplicate contract schedule key"));
                    }
                }
                Ok(Unique(entries))
            }
        }
        input.deserialize_map(Map(PhantomData))
    }
}

impl<'de> Deserialize<'de> for ContractSchedule {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Checkpoint {
            versions: Unique<String, Unique<u32, InstrumentTerms>>,
        }

        let mut schedule = Self::default();
        for (symbol, timeline) in Checkpoint::deserialize(input)?.versions.0 {
            if timeline.0.is_empty() {
                return Err(Error::custom("empty contract timeline"));
            }
            for (day, terms) in timeline.0 {
                if terms.id != symbol {
                    return Err(Error::custom("contract schedule symbol mismatch"));
                }
                schedule.insert(day, terms).map_err(Error::custom)?;
            }
        }
        Ok(schedule)
    }
}
