//! The compute devices GGUF models can run on, and how a choice of one is remembered.
//! Registry indices change with drivers and reboots, so a card is remembered by its UUID,
//! its PCI address and its name.

/// What kind of thing computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A graphics card with memory of its own, or another accelerator.
    Card,
    /// The graphics built into the processor.
    Integrated,
    Processor,
}

impl Class {
    fn word(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Integrated => "integrated",
            Self::Processor => "processor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub class: Class,
    /// PCI address such as `0000:01:00.0`; empty if the backend reports none.
    pub pci: String,
    /// Empty if the backend reports none.
    pub uuid: String,
    pub free_mib: u64,
    pub total_mib: u64,
    /// As the driver calls it.
    pub name: String,
}

impl Info {
    /// One line for the pipe; the name is last and keeps whatever it holds.
    pub fn encode(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            self.class.word(),
            self.pci,
            self.uuid,
            self.free_mib,
            self.total_mib,
            self.name.replace('\n', " ")
        )
    }

    pub fn decode(line: &str) -> Option<Self> {
        let mut fields = line.splitn(6, '\t');
        let class = match fields.next()? {
            "card" => Class::Card,
            "integrated" => Class::Integrated,
            "processor" => Class::Processor,
            _ => return None,
        };
        Some(Self {
            class,
            pci: fields.next()?.into(),
            uuid: fields.next()?.into(),
            free_mib: fields.next()?.parse().ok()?,
            total_mib: fields.next()?.parse().ok()?,
            name: fields.next()?.into(),
        })
    }

    /// The choice that means this device.
    pub fn choice(&self) -> Choice {
        match self.class {
            Class::Processor => Choice::Processor,
            _ => Choice::Card {
                pci: self.pci.clone(),
                uuid: self.uuid.clone(),
                name: self.name.clone(),
            },
        }
    }
}

/// Where the user wants models to run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choice {
    /// The best device there is.
    #[default]
    Auto,
    Processor,
    Card {
        pci: String,
        uuid: String,
        name: String,
    },
}

impl Choice {
    /// Anything unreadable is the automatic choice.
    pub fn parse(text: &str) -> Self {
        if text == "cpu" {
            return Self::Processor;
        }
        let mut fields = text.splitn(4, '|');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some("card"), Some(pci), Some(uuid), Some(name)) => Self::Card {
                pci: pci.into(),
                uuid: uuid.into(),
                name: name.into(),
            },
            _ => Self::Auto,
        }
    }

    /// Empty for the automatic choice.
    pub fn encode(&self) -> String {
        match self {
            Self::Auto => String::new(),
            Self::Processor => "cpu".into(),
            Self::Card { pci, uuid, name } => format!("card|{pci}|{uuid}|{name}"),
        }
    }

    /// Where the chosen device is in `devices`; `None` for the automatic choice and for one
    /// that is not there.
    pub fn find(&self, devices: &[Info]) -> Option<usize> {
        let (pci, uuid, name) = match self {
            Self::Auto => return None,
            Self::Processor => return devices.iter().position(|d| d.class == Class::Processor),
            Self::Card { pci, uuid, name } => (pci, uuid, name),
        };
        let only = |matches: &dyn Fn(&Info) -> bool| {
            let mut found = devices
                .iter()
                .enumerate()
                .filter(|(_, d)| d.class != Class::Processor && matches(d));
            match (found.next(), found.next()) {
                (Some((index, _)), None) => Some(index),
                _ => None,
            }
        };
        // The same physical card, wherever it sits now.
        (!uuid.is_empty())
            .then(|| {
                only(&|d| d.uuid == *uuid).or_else(|| only(&|d| d.uuid == *uuid && d.pci == *pci))
            })
            .flatten()
            // Without a UUID on either side, the same model in the same slot.
            .or_else(|| {
                (!pci.is_empty())
                    .then(|| {
                        only(&|d| {
                            d.pci == *pci
                                && d.name == *name
                                && (uuid.is_empty() || d.uuid.is_empty())
                        })
                    })
                    .flatten()
            })
            // With no ids at all, a name that only one card has.
            .or_else(|| {
                (pci.is_empty() && uuid.is_empty())
                    .then(|| only(&|d| d.name == *name))
                    .flatten()
            })
    }

    /// The device a model would be loaded on: the chosen one, or the first of the list,
    /// which is ordered best first, when the choice is automatic or not there.
    pub fn resolve<'a>(&self, devices: &'a [Info]) -> Option<&'a Info> {
        match self.find(devices) {
            Some(index) => devices.get(index),
            None => devices.first(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(class: Class, pci: &str, uuid: &str, name: &str) -> Info {
        Info {
            class,
            pci: pci.into(),
            uuid: uuid.into(),
            free_mib: 1,
            total_mib: 2,
            name: name.into(),
        }
    }

    fn cpu() -> Info {
        info(Class::Processor, "", "", "Ryzen")
    }

    #[test]
    fn a_line_and_a_choice_survive_the_round_trip() {
        let card = info(Class::Card, "0000:01:00.0", "ab-1", "RTX (3080) | Ti");
        assert_eq!(Info::decode(&card.encode()), Some(card.clone()));
        for choice in [Choice::Auto, Choice::Processor, card.choice()] {
            assert_eq!(Choice::parse(&choice.encode()), choice);
        }
        assert_eq!(Choice::parse("gpu 0"), Choice::Auto);
        assert_eq!(Info::decode("yes"), None);
    }

    #[test]
    fn with_no_card_and_with_one() {
        let alone = [cpu()];
        assert_eq!(Choice::Auto.resolve(&alone), Some(&alone[0]));
        assert_eq!(Choice::Auto.resolve(&[]), None);
        let one = [info(Class::Card, "1", "a", "RTX"), cpu()];
        assert_eq!(Choice::Auto.resolve(&one), Some(&one[0]));
        assert_eq!(Choice::Processor.resolve(&one), Some(&one[1]));
        assert_eq!(one[0].choice().find(&one), Some(0));
    }

    #[test]
    fn two_cards_are_told_apart_even_when_identical() {
        let different = [
            info(Class::Card, "1", "a", "RTX"),
            info(Class::Integrated, "2", "b", "Raphael"),
            cpu(),
        ];
        assert_eq!(different[1].choice().find(&different), Some(1));
        // The driver lists them the other way round after a reboot.
        let swapped = [different[1].clone(), different[0].clone(), cpu()];
        assert_eq!(different[1].choice().find(&swapped), Some(0));

        for (first, second) in [("a", "b"), ("", "")] {
            let twins = [
                info(Class::Card, "1", first, "RTX"),
                info(Class::Card, "2", second, "RTX"),
                cpu(),
            ];
            assert_eq!(twins[0].choice().find(&twins), Some(0));
            assert_eq!(twins[1].choice().find(&twins), Some(1));
        }
        // A UUID that is not unique falls back to the slot.
        let same = [
            info(Class::Card, "1", "u", "RTX"),
            info(Class::Card, "2", "u", "RTX"),
        ];
        assert_eq!(same[1].choice().find(&same), Some(1));
    }

    #[test]
    fn a_missing_card_is_not_replaced_by_a_look_alike() {
        let saved = info(Class::Card, "1", "a", "RTX").choice();
        // Another card of the same model in the same slot is another card.
        let others = [info(Class::Card, "1", "z", "RTX"), cpu()];
        assert_eq!(saved.find(&others), None);
        assert_eq!(saved.resolve(&others), Some(&others[0]));
        assert_eq!(saved.find(&[cpu()]), None);
        // It moved to another slot.
        let moved = [info(Class::Card, "9", "a", "RTX"), cpu()];
        assert_eq!(saved.find(&moved), Some(0));
        // Without any ids only an unambiguous name counts.
        let unnamed = info(Class::Card, "", "", "M4").choice();
        let two = [
            info(Class::Card, "", "", "M4"),
            info(Class::Card, "", "", "M4"),
        ];
        assert_eq!(unnamed.find(&two), None);
        assert_eq!(unnamed.find(&two[..1]), Some(0));
    }
}
