use aes_gcm::{
    aead::{rand_core::RngCore, Aead, KeyInit, OsRng},
    Aes256Gcm, Nonce,
};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    sync::Mutex,
};

#[derive(Clone, Copy)]
pub(crate) enum SecretOperation {
    Encrypt,
    Decrypt,
    Redact,
}

pub struct Store {
    db: Mutex<Connection>,
    cipher: Aes256Gcm,
    key: [u8; 32],
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let path = directory.join("secret.key");
        let mut key = [0u8; 32];
        if path.exists() {
            let bytes = fs::read(&path)?;
            ensure!(bytes.len() == 32, "invalid local key length");
            key.copy_from_slice(&bytes);
        } else {
            OsRng.fill_bytes(&mut key);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&path)?.write_all(&key)?;
        }
        let db = Connection::open(directory.join("relay.sqlite"))?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS plugin_instances (id TEXT PRIMARY KEY, data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS workflows (id TEXT PRIMARY KEY, data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, data TEXT NOT NULL);")?;
        Ok(Self {
            db: Mutex::new(db),
            cipher: Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("invalid key"))?,
            key,
        })
    }

    pub(crate) fn secret_key(&self) -> &[u8; 32] {
        &self.key
    }

    pub fn put<T: Serialize>(&self, table: &str, id: &str, value: &T) -> Result<()> {
        self.db.lock().unwrap().execute(&format!("INSERT INTO {table} (id,data) VALUES (?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data"), params![id, serde_json::to_string(value)?])?;
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, table: &str, id: &str) -> Result<T> {
        let data: String = self
            .db
            .lock()
            .unwrap()
            .query_row(
                &format!("SELECT data FROM {table} WHERE id=?1"),
                [id],
                |r| r.get(0),
            )
            .with_context(|| format!("{table} {id} not found"))?;
        Ok(serde_json::from_str(&data)?)
    }

    pub fn list<T: DeserializeOwned>(&self, table: &str) -> Result<Vec<T>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare(&format!("SELECT data FROM {table} ORDER BY rowid"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn list_desc<T: DeserializeOwned>(&self, table: &str) -> Result<Vec<T>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare(&format!("SELECT data FROM {table} ORDER BY rowid DESC"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn delete(&self, table: &str, id: &str) -> Result<()> {
        ensure!(
            self.db
                .lock()
                .unwrap()
                .execute(&format!("DELETE FROM {table} WHERE id=?1"), [id])?
                == 1,
            "not found"
        );
        Ok(())
    }

    pub(crate) fn secrets(
        &self,
        schema: &Value,
        value: &mut Value,
        operation: SecretOperation,
    ) -> Result<()> {
        if schema["x-widget"] == "secret" {
            if value.is_null() {
                return Ok(());
            }
            match operation {
                SecretOperation::Redact => *value = Value::Null,
                SecretOperation::Encrypt => {
                    let mut nonce = [0u8; 12];
                    OsRng.fill_bytes(&mut nonce);
                    let bytes = self
                        .cipher
                        .encrypt(
                            Nonce::from_slice(&nonce),
                            serde_json::to_vec(value)?.as_ref(),
                        )
                        .map_err(|_| anyhow!("encryption failed"))?;
                    *value = serde_json::json!({"$encrypted":STANDARD.encode([nonce.as_slice(), &bytes].concat())});
                }
                SecretOperation::Decrypt => {
                    let bytes = STANDARD.decode(
                        value["$encrypted"]
                            .as_str()
                            .context("invalid encrypted secret")?,
                    )?;
                    ensure!(bytes.len() >= 28, "invalid encrypted secret");
                    let plain = self
                        .cipher
                        .decrypt(Nonce::from_slice(&bytes[..12]), &bytes[12..])
                        .map_err(|_| anyhow!("decryption failed"))?;
                    *value = serde_json::from_slice(&plain)?;
                }
            }
        } else if let Some(object) = value.as_object_mut() {
            if let Some(properties) = schema["properties"].as_object() {
                for (key, child_schema) in properties {
                    if let Some(child) = object.get_mut(key) {
                        self.secrets(child_schema, child, operation)?;
                    }
                }
            }
        } else if let Some(array) = value.as_array_mut() {
            for child in array {
                self.secrets(&schema["items"], child, operation)?;
            }
        }
        Ok(())
    }
}
