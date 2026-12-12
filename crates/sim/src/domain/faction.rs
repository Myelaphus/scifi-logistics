use bevy::prelude::*;

#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Faction {
    Blue,
    Red,
}

impl Faction {
    pub fn enemy(self) -> Self {
        match self {
            Faction::Blue => Faction::Red,
            Faction::Red => Faction::Blue,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Faction::Blue => "BLUE",
            Faction::Red => "RED",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SizeClass {
    Small,
    Medium,
    Large,
    VeryLarge,
}
