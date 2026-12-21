use std::sync::OnceLock;

use zcash_protocol::{consensus::BlockHeight, local_consensus::LocalNetwork};

/// NU7 activates at this height unless an instance was created with another one.
pub(crate) const DEFAULT_NU7_ACTIVATION_HEIGHT: u32 = 1;

/// The upgrade heights an instance can choose. NU8 follows NU7 unless an
/// instance was created with a later height. `None` means NU8 never activates,
/// which is the schedule of stores created before NU8 was supported: their node
/// configuration does not list NU8, and Zakura leaves an unlisted NU8 inactive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActivationHeights {
    pub(crate) nu7: u32,
    pub(crate) nu8: Option<u32>,
}

impl ActivationHeights {
    /// Validates a schedule: NU8 can activate no earlier than NU7.
    pub(crate) fn new(nu7: u32, nu8: Option<u32>) -> anyhow::Result<Self> {
        anyhow::ensure!(nu7 >= 1, "NU7 activation height must be at least 1");
        if let Some(nu8) = nu8 {
            anyhow::ensure!(
                nu8 >= nu7,
                "NU8 activation height {nu8} is below NU7 activation height {nu7}"
            );
        }
        Ok(Self { nu7, nu8 })
    }

    /// The schedule of a new instance: NU8 activates with NU7 unless chosen later.
    pub(crate) fn for_new_instance(nu7: u32, nu8: Option<u32>) -> anyhow::Result<Self> {
        Self::new(nu7, Some(nu8.unwrap_or(nu7)))
    }
}

pub(crate) const DEFAULT_ACTIVATION_HEIGHTS: ActivationHeights = ActivationHeights {
    nu7: DEFAULT_NU7_ACTIVATION_HEIGHT,
    nu8: Some(DEFAULT_NU7_ACTIVATION_HEIGHT),
};

/// The upgrade heights of the instance this process serves. `init` and `serve`
/// set them from the heights stored with the instance before they open the
/// wallet, so every network parameter in the process matches the node's schedule.
static ACTIVATION_HEIGHTS: OnceLock<ActivationHeights> = OnceLock::new();

/// Selects this process's upgrade heights. One process serves one instance, so
/// a second, different schedule is refused rather than applied.
pub(crate) fn use_activation_heights(heights: ActivationHeights) -> anyhow::Result<()> {
    let active = *ACTIVATION_HEIGHTS.get_or_init(|| heights);
    anyhow::ensure!(
        active == heights,
        "this process already uses activation heights {active:?}, not {heights:?}"
    );
    Ok(())
}

/// The defaults apply until `init` or `serve` selects heights, which unit tests
/// never do.
pub(crate) fn activation_heights() -> ActivationHeights {
    ACTIVATION_HEIGHTS
        .get()
        .copied()
        .unwrap_or(DEFAULT_ACTIVATION_HEIGHTS)
}

pub(crate) fn regtest_network() -> LocalNetwork {
    regtest_network_with(activation_heights())
}

/// Every upgrade through NU6.3 activates at height 1, so the Orchard pool never
/// accepts deposits on this chain and all new shielded value lives in Ironwood,
/// whichever heights NU7 and NU8 use. Keep these heights in sync with the
/// Zakura configuration in `bootstrap/config.rs`.
pub(crate) fn regtest_network_with(heights: ActivationHeights) -> LocalNetwork {
    let one = Some(BlockHeight::from_u32(1));
    LocalNetwork {
        overwinter: one,
        sapling: one,
        blossom: one,
        heartwood: one,
        canopy: one,
        nu5: one,
        nu6: one,
        nu6_1: one,
        nu6_2: one,
        nu6_3: one,
        nu7: Some(BlockHeight::from_u32(heights.nu7)),
        nu8: heights.nu8.map(BlockHeight::from_u32),
    }
}
