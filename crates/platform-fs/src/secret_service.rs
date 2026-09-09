use domain::PortError;
use futures_lite::future::block_on;
use secret_service::{EncryptionType, SecretService};
use std::collections::HashMap;

/// Native D-Bus Secret Service integration (Spec §2, §4, §16.2).
/// Communicates directly with `org.freedesktop.secrets` via zbus async protocol.
pub struct SecretServiceBackend;

impl SecretServiceBackend {
    pub const APP_ATTRIBUTE: &'static str = "application";
    pub const APP_NAME: &'static str = "porygon-unified-runtime";
    pub const KEY_ATTRIBUTE: &'static str = "item_id";

    /// Connects to D-Bus Secret Service and stores master seed under an authentic item identifier.
    pub fn store_seed(item_id: &str, seed: &[u8]) -> Result<(), PortError> {
        block_on(async {
            let ss = SecretService::connect(EncryptionType::Plain)
                .await
                .map_err(|e| PortError::Crypto(format!("Secret Service connection failed: {e}")))?;

            let collection = ss
                .get_default_collection()
                .await
                .map_err(|e| PortError::Crypto(format!("Failed to get default collection: {e}")))?;

            let mut attributes = HashMap::new();
            attributes.insert(Self::APP_ATTRIBUTE, Self::APP_NAME);
            attributes.insert(Self::KEY_ATTRIBUTE, item_id);

            let label = format!("Porygon Master Encryption Seed ({item_id})");
            let secret = hex::encode(seed);

            collection
                .create_item(&label, attributes, secret.as_bytes(), true, "text/plain")
                .await
                .map_err(|e| PortError::Crypto(format!("Failed to create secret item: {e}")))?;

            Ok(())
        })
    }

    /// Retrieves master seed from D-Bus Secret Service by looking up its specific item identifier.
    pub fn lookup_seed(item_id: &str) -> Result<Vec<u8>, PortError> {
        block_on(async {
            let ss = SecretService::connect(EncryptionType::Plain)
                .await
                .map_err(|e| PortError::Crypto(format!("Secret Service connection failed: {e}")))?;

            let mut attributes = HashMap::new();
            attributes.insert(Self::APP_ATTRIBUTE, Self::APP_NAME);
            attributes.insert(Self::KEY_ATTRIBUTE, item_id);

            let search_result = ss
                .search_items(attributes)
                .await
                .map_err(|e| PortError::Crypto(format!("Failed to search secret items: {e}")))?;

            let item = if let Some(unlocked_item) = search_result.unlocked.into_iter().next() {
                unlocked_item
            } else if let Some(_locked_item) = search_result.locked.into_iter().next() {
                return Err(PortError::Crypto(format!(
                    "Master seed item '{item_id}' is locked in Secret Service; unlock prompt required"
                )));
            } else {
                return Err(PortError::Crypto(format!(
                    "Master seed item '{item_id}' not found in Secret Service"
                )));
            };

            let secret_bytes = item.get_secret().await.map_err(|e| {
                PortError::Crypto(format!("Failed to retrieve secret from item: {e}"))
            })?;

            let hex_str = String::from_utf8(secret_bytes).map_err(|e| {
                PortError::Crypto(format!("Invalid UTF-8 in retrieved secret: {e}"))
            })?;

            let seed = hex::decode(hex_str.trim()).map_err(|e| {
                PortError::Crypto(format!("Invalid hex encoding in retrieved secret: {e}"))
            })?;

            Ok(seed)
        })
    }
}
