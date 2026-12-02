use crate::error::AixError;
use serde::de::DeserializeOwned;
use std::io::{self, IsTerminal, Read};

const MAX_INPUT_BYTES: u64 = 64 * 1024;

pub(super) fn read<T: DeserializeOwned>(invalid: impl Fn() -> AixError) -> Result<T, AixError> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    // Serde also accepts positional arrays for structs; require an object.
    if bytes.len() as u64 > MAX_INPUT_BYTES
        || bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{')
    {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}
