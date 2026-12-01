//! The DeepSeek API key, kept in Windows Credential Manager.
//! The UI can set it but never reads it back.

use keyring_core::{Entry, Error};

fn entry() -> Result<Entry, String> {
    Entry::new("io.github.ltv56.swen", "deepseek").map_err(text)
}

/// Call once before using the key.
pub fn init() {
    // without a store the app still shows news, and Settings reports the error
    match windows_native_keyring_store::Store::new() {
        Ok(store) => keyring_core::set_default_store(store),
        Err(error) => eprintln!("credential store: {error}"),
    }
}

pub fn read() -> Result<String, String> {
    entry()?.get_password().map_err(text)
}

#[tauri::command]
pub fn has_key() -> Result<bool, String> {
    exists(&entry()?)
}

#[tauri::command]
pub fn set_key(key: String) -> Result<(), String> {
    save(&entry()?, &key)
}

fn exists(entry: &Entry) -> Result<bool, String> {
    match entry.get_password() {
        Ok(_) => Ok(true),
        Err(Error::NoEntry) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

fn save(entry: &Entry, key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("the key is empty".into());
    }
    entry.set_password(key).map_err(text)
}

fn text(error: Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use keyring_core::api::CredentialStoreApi;
    use keyring_core::mock::Store;

    use super::*;

    fn entry() -> Entry {
        Store::new().unwrap().build("swen", "test", None).unwrap()
    }

    #[test]
    fn there_is_no_key_at_first() {
        assert_eq!(exists(&entry()), Ok(false));
    }

    #[test]
    fn saves_the_key_without_surrounding_spaces() {
        let entry = entry();
        save(&entry, "  sk-test\n").unwrap();
        assert_eq!(exists(&entry), Ok(true));
        assert_eq!(entry.get_password().unwrap(), "sk-test");
    }

    #[test]
    fn an_empty_key_does_not_replace_the_saved_one() {
        let entry = entry();
        save(&entry, "sk-test").unwrap();
        assert!(save(&entry, "  ").is_err());
        assert_eq!(entry.get_password().unwrap(), "sk-test");
    }
}
