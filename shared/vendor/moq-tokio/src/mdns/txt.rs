use mdns_sd::{TxtProperties, TxtProperty};

/// The TXT key carrying the listener certificate's hex SHA-256 fingerprint.
pub(super) const TXT_FINGERPRINT: &str = "fp";

/// The TXT key carrying the peer's canonical node URL.
pub(super) const TXT_NODE: &str = "node";

/// The TXT key carrying the random nonce the secret proofs are bound to.
pub(super) const TXT_NONCE: &str = "n";

/// The TXT key carrying the advertiser's proof that it knows the secret.
pub(super) const TXT_PROOF: &str = "a";

const MAX_KEYS: usize = 8;
const MAX_WIRE_BYTES: usize = 256;

pub(super) fn is_local_listener(
	service: &mdns_sd::ResolvedService,
	port: u16,
	fingerprint: Option<&str>,
	nonce: &str,
) -> bool {
	service.port == port
		&& service.get_property_val_str(TXT_NONCE) == Some(nonce)
		&& service.get_property_val_str(TXT_FINGERPRINT) == fingerprint
}

/// Optional, unauthenticated DNS-SD attributes for a single discovery service.
/// Never use these bytes to identify or authorize peers.
#[derive(Default)]
pub struct ApplicationTxt {
	keys: Vec<String>,
	outgoing: Vec<TxtProperty>,
}

/// A rejected attribute leaves the advertisement and other subscriptions intact.
#[derive(Debug, thiserror::Error)]
pub enum TxtError {
	/// Keys must be nonempty printable ASCII without an equals sign and fit in one DNS string.
	#[error("invalid DNS-SD key")]
	InvalidKey,
	/// The discovery protocol owns the name, including its case variants.
	#[error("reserved MoQ key")]
	Reserved,
	/// The key was already requested or advertised.
	#[error("duplicate DNS-SD key")]
	Duplicate,
	/// Adding the attribute would exceed the key count or wire budget.
	#[error("application TXT limit exceeded")]
	TooLarge,
}

impl ApplicationTxt {
	/// Request a key and optionally advertise its bytes. `None` only requests the key.
	/// `Some(&[])` publishes an empty value. Invalid additions leave prior entries intact.
	///
	/// Keys are ASCII case insensitive. Allow up to eight keys and 256 extra wire bytes,
	/// including the length and separator bytes. This budget only covers these attributes.
	pub fn insert(&mut self, key: &str, value: Option<&[u8]>) -> Result<(), TxtError> {
		if key.is_empty()
			|| key.len() > u8::MAX as usize
			|| !key.bytes().all(|b| (b' '..=b'~').contains(&b) && b != b'=')
		{
			return Err(TxtError::InvalidKey);
		}
		if [TXT_FINGERPRINT, TXT_NODE, TXT_NONCE, TXT_PROOF]
			.iter()
			.any(|name| name.eq_ignore_ascii_case(key))
		{
			return Err(TxtError::Reserved);
		}
		if self.keys.iter().any(|name| name.eq_ignore_ascii_case(key)) {
			return Err(TxtError::Duplicate);
		}
		if self.keys.len() == MAX_KEYS {
			return Err(TxtError::TooLarge);
		}
		if let Some(bytes) = value {
			let used: usize = self
				.outgoing
				.iter()
				.map(|p| 2 + p.key().len() + p.val().map_or(0, <[u8]>::len))
				.sum();
			// Each length-prefixed key=value must also fit in one DNS character-string.
			if used + 2 + key.len() + bytes.len() > MAX_WIRE_BYTES {
				return Err(TxtError::TooLarge);
			}
			self.outgoing.push((key, bytes).into());
		}
		self.keys.push(key.to_owned());
		Ok(())
	}

	pub(super) fn register(self, properties: &mut Vec<TxtProperty>) -> Vec<String> {
		properties.extend(self.outgoing);
		self.keys
	}
}

/// Only the requested fields of this event. Empty on loss. Values are untrusted.
#[derive(Default)]
pub struct TxtSnapshot(Vec<TxtProperty>);

impl TxtSnapshot {
	pub(super) fn read(keys: &[String], properties: &TxtProperties) -> Self {
		// Keep the first occurrence even if it is bare or has an empty value.
		let mut fields = Vec::new();
		for key in keys {
			if let Some(field) = properties.iter().find(|p| p.key().eq_ignore_ascii_case(key)) {
				fields.push(field.clone());
			}
		}
		Self(fields)
	}

	/// Missing, bare and empty keys return `None`, `Some(None)` and `Some(Some(&[]))` respectively.
	pub fn get(&self, key: &str) -> Option<Option<&[u8]>> {
		self.0
			.iter()
			.find(|p| p.key().eq_ignore_ascii_case(key))
			.map(TxtProperty::val)
	}
}
