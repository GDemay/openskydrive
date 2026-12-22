//! The API key the app keeps for itself, in the login keychain.
//!
//! The item is written and read through Security.framework by this app, so the keychain ties
//! it to the app's signature: another program has to ask the person before it can read it.

use osd_engine::provider::Provider;
use security_framework::passwords::{get_generic_password, set_generic_password};

/// Keychain service of the app's own item.
pub const SERVICE: &str = "dev.openskydrive.app";

/// `errSecItemNotFound`: there is no such item.
const ITEM_NOT_FOUND: i32 = -25300;

/// Stores `key` for `provider`, replacing an earlier one.
///
/// # Errors
/// Returns the keychain's message if the item cannot be written.
pub fn store_for(provider: Provider, key: &str) -> Result<(), String> {
    set_generic_password(SERVICE, provider.key_store_account(), key.as_bytes())
        .map_err(|error| error.to_string())
}

/// The stored key for `provider`, or `None` when there is none or it cannot be read. A
/// failure other than a missing item is logged, without the key.
pub fn load_for(provider: Provider) -> Option<String> {
    match get_generic_password(SERVICE, provider.key_store_account()) {
        Ok(bytes) => String::from_utf8(bytes).ok().filter(|key| !key.trim().is_empty()),
        Err(error) => {
            if error.code() != ITEM_NOT_FOUND {
                tracing::warn!(%error, provider = provider.word(), "the stored API key could not be read");
            }
            None
        }
    }
}
