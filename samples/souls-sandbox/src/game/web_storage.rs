//! Browser `localStorage` save backend for `wasm32-unknown-unknown`.
//!
//! Encodes raw save envelope bytes as lowercase hexadecimal strings so binary
//! payloads survive UTF-16 DOM storage intact, with transparent fallback to
//! [`MemorySaveStorage`] when `localStorage` is unavailable or restricted.

use pp_base::{EngineError, EngineResult};
use pp_world::{MemorySaveStorage, SaveSlotId, SaveStorage};

const KEY_PREFIX: &str = "playpilot.ashen_gate.save.";

/// `SaveStorage` implementation backed by `window.localStorage` with an
/// in-memory fallback for restricted browser contexts.
#[derive(Debug, Default)]
pub struct WebLocalStorage {
    fallback: MemorySaveStorage,
}

impl WebLocalStorage {
    /// Creates a new browser storage adapter.
    pub fn new() -> Self {
        Self::default()
    }

    fn slot_key(slot: SaveSlotId) -> String {
        format!("{KEY_PREFIX}{}", slot.as_key())
    }

    fn local_storage() -> Option<web_sys::Storage> {
        let window = web_sys::window()?;
        window.local_storage().ok().flatten()
    }
}

impl SaveStorage for WebLocalStorage {
    fn write(&mut self, slot: SaveSlotId, bytes: &[u8]) -> EngineResult<()> {
        self.fallback.write(slot, bytes)?;
        if let Some(storage) = Self::local_storage() {
            let key = Self::slot_key(slot);
            let encoded = encode_hex(bytes);
            if let Err(err) = storage.set_item(&key, &encoded) {
                return Err(EngineError::Io(format!(
                    "failed to persist save slot '{}' to localStorage: {:?}",
                    slot.as_key(),
                    err
                )));
            }
        }
        Ok(())
    }

    fn read(&self, slot: SaveSlotId) -> EngineResult<Option<Vec<u8>>> {
        if let Some(storage) = Self::local_storage() {
            let key = Self::slot_key(slot);
            if let Ok(Some(hex)) = storage.get_item(&key) {
                let bytes = decode_hex(&hex).map_err(|msg| {
                    EngineError::CorruptData(format!(
                        "corrupt hex save payload for slot '{}': {msg}",
                        slot.as_key()
                    ))
                })?;
                return Ok(Some(bytes));
            }
        }
        self.fallback.read(slot)
    }

    fn delete(&mut self, slot: SaveSlotId) -> EngineResult<bool> {
        let mut removed = self.fallback.delete(slot)?;
        if let Some(storage) = Self::local_storage() {
            let key = Self::slot_key(slot);
            if storage.get_item(&key).ok().flatten().is_some() {
                let _ = storage.remove_item(&key);
                removed = true;
            }
        }
        Ok(removed)
    }

    fn list(&self) -> Vec<SaveSlotId> {
        let mut slots = Vec::new();
        let all_slots = [
            SaveSlotId::Auto,
            SaveSlotId::Slot1,
            SaveSlotId::Slot2,
            SaveSlotId::Slot3,
        ];
        if let Some(storage) = Self::local_storage() {
            for slot in all_slots {
                let key = Self::slot_key(slot);
                if storage.get_item(&key).ok().flatten().is_some() {
                    slots.push(slot);
                }
            }
            if !slots.is_empty() {
                return slots;
            }
        }
        self.fallback.list()
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[(b >> 4) as usize]));
        out.push(char::from(HEX[(b & 0x0f) as usize]));
    }
    out
}

fn decode_hex(input: &str) -> Result<Vec<u8>, &'static str> {
    let raw = input.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err("odd hex string length");
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut idx = 0_usize;
    while idx < raw.len() {
        let hi = hex_nibble(raw[idx])?;
        let lo = hex_nibble(raw[idx + 1])?;
        out.push((hi << 4) | lo);
        idx += 2;
    }
    Ok(out)
}

const fn hex_nibble(b: u8) -> Result<u8, &'static str> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex digit"),
    }
}
