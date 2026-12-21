use std::fmt::Write;

use anyhow::Result;

use crate::db::Store;

const DEVELOPMENT_CREDENTIAL_WARNING: &str = concat!(
    "WARNING: Never use this mnemonic or private key in production. ",
    "It is intended purely for development. Using it in production will result in loss of funds."
);

pub(super) fn development_credentials(store: &Store) -> Result<String> {
    let secrets = store.development_secrets()?;
    let mut output =
        String::from("\n⚠ DISPOSABLE REGTEST SECRETS — NEVER SEND REAL FUNDS TO THESE KEYS\n");
    writeln!(output, "{DEVELOPMENT_CREDENTIAL_WARNING}")?;
    writeln!(output, "Mnemonic: {}", secrets.mnemonic)?;
    for account in secrets.accounts {
        writeln!(
            output,
            "Account {}: {}",
            account.id, account.unified_address
        )?;
        writeln!(
            output,
            "  Unified spending key (hex): {}",
            account.unified_spending_key_hex
        )?;
    }
    Ok(output.trim_end().to_owned())
}

/// A zero-value payment to the P2SH address of an all-zero script hash. Every
/// chain that activates NU6.1 must carry the one-time ZIP-271 lockbox
/// disbursement in its activation-block coinbase, and Regtest configures none,
/// so Zakura rejects that block. This marker satisfies the rule without
/// creating funds or drawing on the empty local lockbox; Zakura's own local
/// network generator uses the same marker.
const LOCKBOX_MARKER_ADDRESS: &str = "t26YoyZ1iPgiMEWL4zGUm74eVWfhyDMXzY2";

#[cfg(test)]
pub(super) fn zakura_config(miner: &str, heights: crate::network::ActivationHeights) -> String {
    configured_zakura(miner, &crate::args::NativeInit::default(), heights).unwrap()
}

pub(super) fn configured_zakura(
    miner: &str,
    native: &crate::args::NativeInit,
    heights: crate::network::ActivationHeights,
) -> Result<String> {
    let (p2p, rpc, cache, stack) = if let Some(chain) = &native.native_chain_dir {
        anyhow::ensure!(
            chain.is_absolute(),
            "native chain directory must be absolute"
        );
        let rpc = native
            .native_rpc_port
            .filter(|port| *port > 0)
            .ok_or_else(|| anyhow::anyhow!("missing native RPC port"))?;
        let p2p = native
            .native_p2p_port
            .filter(|port| *port > 0)
            .ok_or_else(|| anyhow::anyhow!("missing native P2P port"))?;
        (
            format!("127.0.0.1:{p2p}"),
            format!("127.0.0.1:{rpc}"),
            serde_json::to_string(
                chain
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("native chain path must be valid UTF-8"))?,
            )?,
            "p2p_stack = \"legacy\"\n",
        )
    } else {
        (
            "0.0.0.0:18233".into(),
            "0.0.0.0:18232".into(),
            "\"/data\"".into(),
            "",
        )
    };
    // Keep these heights in sync with `crate::network::regtest_network_with()`.
    // Zakura moves every unlisted upgrade after Canopy to the next listed height,
    // so NU5 through NU6.3 must stay explicit for Ironwood to remain active at
    // height 1 when NU7 activates later. An unlisted NU8, the last upgrade,
    // never activates.
    let nu7_activation_height = heights.nu7;
    let nu8 = heights
        .nu8
        .map(|height| format!("\"NU8\" = {height}\n"))
        .unwrap_or_default();
    Ok(format!(
        r#"[network]
{stack}network = "Regtest"
listen_addr = "{p2p}"
[network.testnet_parameters]
lockbox_disbursements = [{{ address = "{LOCKBOX_MARKER_ADDRESS}", amount = 0 }}]
[network.testnet_parameters.activation_heights]
"NU5" = 1
"NU6" = 1
"NU6.1" = 1
"NU6.2" = 1
"NU6.3" = 1
"NU7" = {nu7_activation_height}
{nu8}
[rpc]
listen_addr = "{rpc}"
enable_cookie_auth = false

[state]
cache_dir = {cache}

[mining]
miner_address = "{miner}"
extra_coinbase_data = "thus-spoke-zakura"
"#
    ))
}

#[cfg(test)]
#[path = "../../tests/unit/bootstrap/config/tests.rs"]
mod tests;
