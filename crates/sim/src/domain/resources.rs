#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum ResourceKind {
    Ore = 0,
    Scrap = 1,
    ScrapMetal = 2,
    Metal = 3,
    ArmorPlate = 4,
    BatteryPack = 5,
    LightAmmo = 6,
    HeavyAmmo = 7,
    LightShell = 8,
    HeavyShell = 9,
    ExplodingShell = 10,
    Wood = 11,
    CopperWire = 12,
    Sulfur = 13,
    Lead = 14,
    SodiumHydroxide = 15,
    WoodPulp = 16,
    SingleBaseGunpowder = 17,
}

impl ResourceKind {
    pub const COUNT: usize = 18;

    pub const ALL: [ResourceKind; Self::COUNT] = [
        ResourceKind::Ore,
        ResourceKind::Scrap,
        ResourceKind::ScrapMetal,
        ResourceKind::Metal,
        ResourceKind::ArmorPlate,
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
        ResourceKind::Wood,
        ResourceKind::CopperWire,
        ResourceKind::Sulfur,
        ResourceKind::Lead,
        ResourceKind::SodiumHydroxide,
        ResourceKind::WoodPulp,
        ResourceKind::SingleBaseGunpowder,
    ];

    pub const AMMO_TYPES: [ResourceKind; 5] = [
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
    ];

    pub const ACTIVE_AMMO_TYPES: [ResourceKind; 3] = [
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ];

    /// Active cargo resources displayed in general whitelist UIs (Warehouses & Transport Drones).
    pub const ACTIVE_CARGO_TYPES: [ResourceKind; 16] = [
        ResourceKind::Ore,
        ResourceKind::Scrap,
        ResourceKind::Wood,
        ResourceKind::ScrapMetal,
        ResourceKind::Metal,
        ResourceKind::CopperWire,
        ResourceKind::Lead,
        ResourceKind::Sulfur,
        ResourceKind::SodiumHydroxide,
        ResourceKind::WoodPulp,
        ResourceKind::SingleBaseGunpowder,
        ResourceKind::ArmorPlate,
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ];

    /// Resources accepted by Supply Caches (all ammo types + battery packs).
    pub const SUPPLY_CACHE_TYPES: [ResourceKind; 6] = [
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::HeavyAmmo,
        ResourceKind::LightShell,
        ResourceKind::HeavyShell,
        ResourceKind::ExplodingShell,
    ];

    /// Active supply types carried by Supply Drones (battery packs + active ammo types).
    pub const ACTIVE_SUPPLY_TYPES: [ResourceKind; 4] = [
        ResourceKind::BatteryPack,
        ResourceKind::LightAmmo,
        ResourceKind::LightShell,
        ResourceKind::ExplodingShell,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn bit(self) -> u32 {
        1u32 << (self as u32)
    }

    pub fn is_ammo(self) -> bool {
        matches!(
            self,
            ResourceKind::LightAmmo
                | ResourceKind::HeavyAmmo
                | ResourceKind::LightShell
                | ResourceKind::HeavyShell
                | ResourceKind::ExplodingShell
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            ResourceKind::Ore => "Ore",
            ResourceKind::Scrap => "Scrap",
            ResourceKind::ScrapMetal => "Scrap Metal",
            ResourceKind::Metal => "Metal",
            ResourceKind::ArmorPlate => "Armor Plate",
            ResourceKind::BatteryPack => "Battery Pack",
            ResourceKind::LightAmmo => "Light Ammo",
            ResourceKind::HeavyAmmo => "Heavy Ammo",
            ResourceKind::LightShell => "Light Shell",
            ResourceKind::HeavyShell => "Heavy Shell",
            ResourceKind::ExplodingShell => "Exploding Shell",
            ResourceKind::Wood => "Wood",
            ResourceKind::CopperWire => "Copper Wire",
            ResourceKind::Sulfur => "Sulfur",
            ResourceKind::Lead => "Lead",
            ResourceKind::SodiumHydroxide => "Sodium Hydroxide",
            ResourceKind::WoodPulp => "Wood Pulp",
            ResourceKind::SingleBaseGunpowder => "Single-Base Gunpowder",
        }
    }
}

/// Compact zero-allocation bitmask over `ResourceKind` (supports up to 32 resource types).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ResourceMask(pub u32);

impl ResourceMask {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self((1u32 << ResourceKind::COUNT) - 1);

    pub const fn from_kind(kind: ResourceKind) -> Self {
        Self(kind.bit())
    }

    pub fn from_slice(kinds: &[ResourceKind]) -> Self {
        let mut bits = 0u32;
        for &k in kinds {
            bits |= k.bit();
        }
        Self(bits)
    }

    #[inline]
    pub const fn contains(self, kind: ResourceKind) -> bool {
        (self.0 & kind.bit()) != 0
    }

    #[inline]
    pub fn insert(&mut self, kind: ResourceKind) {
        self.0 |= kind.bit();
    }

    #[inline]
    pub fn remove(&mut self, kind: ResourceKind) {
        self.0 &= !kind.bit();
    }

    #[inline]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[inline]
    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = ResourceKind> {
        ResourceKind::ALL
            .into_iter()
            .filter(move |&k| self.contains(k))
    }
}
