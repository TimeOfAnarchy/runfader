use anyhow::{Context, Result};
use std::{env, ffi::OsString, fs, io::ErrorKind, path::Path, process::Command};

#[cfg(windows)]
type Unit = u16;
#[cfg(unix)]
type Unit = u8;
type Entries = Vec<(Vec<Unit>, Vec<Unit>)>;
#[cfg(windows)]
fn encode(s: OsString) -> Vec<Unit> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().collect()
}
#[cfg(windows)]
fn decode(v: Vec<Unit>) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&v)
}
#[cfg(unix)]
fn encode(s: OsString) -> Vec<Unit> {
    use std::os::unix::ffi::OsStringExt;
    s.into_vec()
}
#[cfg(unix)]
fn decode(v: Vec<Unit>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(v)
}

#[cfg(windows)]
fn transform(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }?;
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}
#[cfg(unix)]
fn transform(data: &[u8], _: bool) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

pub fn capture() -> Result<Vec<u8>> {
    let env: Entries = env::vars_os()
        .map(|(k, v)| (encode(k), encode(v)))
        .collect();
    transform(&serde_json::to_vec(&env)?, true)
}
pub fn saved(dir: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(dir.join("environment.bin")) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub fn restore(blob: &[u8]) -> Result<Vec<(OsString, OsString)>> {
    let entries: Entries = serde_json::from_slice(&transform(blob, false)?)
        .context("reading saved launch environment")?;
    Ok(entries
        .into_iter()
        .map(|(k, v)| (decode(k), decode(v)))
        .collect())
}
pub fn apply(command: &mut Command, entries: &[(OsString, OsString)]) {
    command
        .env_clear()
        .envs(entries.iter().map(|(k, v)| (k, v)));
}
