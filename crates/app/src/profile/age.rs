//! Passphrase encryption in the [`age-encryption.org/v1`] `scrypt` format.
//!
//! Uses `ring` (HKDF-SHA256, HMAC-SHA256, ChaCha20-Poly1305) and `scrypt`, keeping profile files
//! byte-for-byte compatible with the `age` CLI and libraries without pulling in asymmetric/SSH/PQ
//! recipients or localization crates.
//!
//! [`age-encryption.org/v1`]: https://c2sp.org/age

use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::hmac;
use ring::rand::{SecureRandom as _, SystemRandom};
use scrypt::{Params as ScryptParams, scrypt as derive_scrypt};
use secrecy::{ExposeSecret as _, SecretBox, SecretSlice, SecretString};

const VERSION_LINE: &[u8] = b"age-encryption.org/v1\n";
const SCRYPT_STANZA_PREFIX: &[u8] = b"-> scrypt ";
const SCRYPT_SALT_LABEL: &[u8] = b"age-encryption.org/v1/scrypt";
const HEADER_KEY_LABEL: &[u8] = b"header";
const PAYLOAD_KEY_LABEL: &[u8] = b"payload";
const MAC_PREFIX: &[u8] = b"--- ";

const FILE_KEY_LEN: usize = 16;
const SALT_LEN: usize = 16;
const PAYLOAD_NONCE_LEN: usize = 16;
const KEY_LEN: usize = 32;
const TAG_LEN: usize = 16;
const WRAPPED_KEY_LEN: usize = FILE_KEY_LEN + TAG_LEN;
const CHUNK_SIZE: usize = 64 * 1024;
const ENCRYPTED_CHUNK_SIZE: usize = CHUNK_SIZE + TAG_LEN;

/// Work factors up to this bound never need a runtime benchmark to guard against excessive work.
const FAST_MAX_LOG_N: u8 = 18;
const ONE_SECOND: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(super) enum Error {
    WrongPassphrase,
    Invalid(&'static str),
}

/// Fixed 32-byte HKDF output length marker for `ring::hkdf::Okm::fill`.
struct Len32;

impl KeyType for Len32 {
    fn len(&self) -> usize {
        KEY_LEN
    }
}

/// Encrypts `plaintext` with `passphrase` in the `age-encryption.org/v1` scrypt format.
///
/// `log_n` overrides the scrypt work factor (`N = 2^log_n`); `None` picks one taking ~1 second on
/// this machine.
pub(super) fn encrypt(
    passphrase: &SecretString,
    plaintext: &[u8],
    log_n: Option<u8>,
) -> Result<Vec<u8>, Error> {
    let log_n = log_n.unwrap_or_else(target_work_factor);
    if log_n == 0 || log_n >= 64 {
        return Err(Error::Invalid("invalid scrypt work factor"));
    }

    let rng = SystemRandom::new();
    let file_key = random_bytes::<FILE_KEY_LEN>(&rng)?;
    let file_key = SecretBox::new(Box::new(file_key));
    let salt = random_bytes::<SALT_LEN>(&rng)?;

    let wrap_key = scrypt_key(passphrase.expose_secret(), &salt, log_n)?;
    let wrapped = aead_seal(wrap_key.expose_secret(), [0; 12], file_key.expose_secret())?;

    let mut out = Vec::with_capacity(256 + plaintext.len() + TAG_LEN);
    out.extend_from_slice(VERSION_LINE);
    out.extend_from_slice(SCRYPT_STANZA_PREFIX);
    out.extend_from_slice(STANDARD_NO_PAD.encode(salt).as_bytes());
    out.push(b' ');
    out.extend_from_slice(log_n.to_string().as_bytes());
    out.push(b'\n');
    out.extend_from_slice(STANDARD_NO_PAD.encode(&wrapped).as_bytes());
    out.push(b'\n');
    out.extend_from_slice(b"---");

    let mac_key = hkdf_key(&[], file_key.expose_secret(), HEADER_KEY_LABEL)?;
    let mac = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, mac_key.expose_secret()),
        &out,
    );
    out.push(b' ');
    out.extend_from_slice(STANDARD_NO_PAD.encode(mac.as_ref()).as_bytes());
    out.push(b'\n');

    let payload_nonce = random_bytes::<PAYLOAD_NONCE_LEN>(&rng)?;
    out.extend_from_slice(&payload_nonce);
    let payload_key = hkdf_key(&payload_nonce, file_key.expose_secret(), PAYLOAD_KEY_LABEL)?;
    let cipher = make_key(payload_key.expose_secret())?;

    if plaintext.is_empty() {
        let mut buf = Vec::with_capacity(TAG_LEN);
        seal_chunk(&cipher, 0, true, &mut buf)?;
        out.extend_from_slice(&buf);
        return Ok(out);
    }

    let total_chunks = plaintext.len().div_ceil(CHUNK_SIZE);
    for (index, chunk) in plaintext.chunks(CHUNK_SIZE).enumerate() {
        let is_last = index + 1 == total_chunks;
        let counter = u64::try_from(index).map_err(|_err| Error::Invalid("payload too large"))?;
        let mut buf = Vec::with_capacity(chunk.len() + TAG_LEN);
        buf.extend_from_slice(chunk);
        seal_chunk(&cipher, counter, is_last, &mut buf)?;
        out.extend_from_slice(&buf);
    }
    Ok(out)
}

/// Decrypts an `age-encryption.org/v1` scrypt file with `passphrase`.
pub(super) fn decrypt(passphrase: &SecretString, input: &[u8]) -> Result<SecretSlice<u8>, Error> {
    let rest = input
        .strip_prefix(VERSION_LINE)
        .ok_or(Error::Invalid("not an age v1 file"))?;

    let (stanza_line, rest) = split_line(rest).ok_or(Error::Invalid("incomplete age header"))?;
    let stanza_args = stanza_line
        .strip_prefix(SCRYPT_STANZA_PREFIX)
        .ok_or(Error::Invalid("unsupported age recipient"))?;
    let (salt_b64, log_n_bytes) =
        split_once_byte(stanza_args, b' ').ok_or(Error::Invalid("malformed scrypt stanza"))?;
    let salt = decode_exact::<SALT_LEN>(salt_b64)?;
    let log_n = parse_log_n(log_n_bytes)?;

    let (body_line, rest) = split_line(rest).ok_or(Error::Invalid("incomplete scrypt stanza"))?;
    let wrapped = decode_exact::<WRAPPED_KEY_LEN>(body_line)?;

    let (mac_line, payload) = split_line(rest).ok_or(Error::Invalid("missing header MAC"))?;
    let mac_b64 = mac_line
        .strip_prefix(MAC_PREFIX)
        .ok_or(Error::Invalid("malformed header MAC"))?;
    let expected_mac = decode_exact::<KEY_LEN>(mac_b64)?;

    // Header bytes covered by MAC: everything up to and including "---" (before " <mac>\n").
    let header_len = input
        .len()
        .checked_sub(payload.len())
        .and_then(|n| n.checked_sub(mac_b64.len() + 2))
        .ok_or(Error::Invalid("malformed header MAC"))?;
    let header_for_mac = input
        .get(..header_len)
        .ok_or(Error::Invalid("malformed header MAC"))?;

    if log_n > FAST_MAX_LOG_N {
        let max_work = target_work_factor().saturating_add(4);
        if log_n > max_work {
            return Err(Error::Invalid("scrypt work factor is too high"));
        }
    }

    let wrap_key = scrypt_key(passphrase.expose_secret(), &salt, log_n)?;
    let file_key_bytes = aead_open(wrap_key.expose_secret(), [0; 12], &wrapped)
        .map_err(|()| Error::WrongPassphrase)?;
    let file_key: [u8; FILE_KEY_LEN] = file_key_bytes
        .as_slice()
        .try_into()
        .map_err(|_err| Error::Invalid("invalid file key length"))?;
    let file_key = SecretBox::new(Box::new(file_key));

    let mac_key = hkdf_key(&[], file_key.expose_secret(), HEADER_KEY_LABEL)?;
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, mac_key.expose_secret()),
        header_for_mac,
        &expected_mac,
    )
    .map_err(|_err| Error::Invalid("header MAC verification failed"))?;

    let (payload_nonce, ciphertext) = payload
        .split_at_checked(PAYLOAD_NONCE_LEN)
        .ok_or(Error::Invalid("truncated payload nonce"))?;
    if ciphertext.is_empty() {
        return Err(Error::Invalid("truncated payload"));
    }

    let payload_key = hkdf_key(payload_nonce, file_key.expose_secret(), PAYLOAD_KEY_LABEL)?;
    let cipher = make_key(payload_key.expose_secret())?;

    let total_chunks = ciphertext.len().div_ceil(ENCRYPTED_CHUNK_SIZE);
    let mut plaintext = Vec::with_capacity(ciphertext.len().saturating_sub(total_chunks * TAG_LEN));
    for (index, chunk) in ciphertext.chunks(ENCRYPTED_CHUNK_SIZE).enumerate() {
        let is_last = index + 1 == total_chunks;
        let counter = u64::try_from(index).map_err(|_err| Error::Invalid("payload too large"))?;
        let mut buf = chunk.to_vec();
        let opened = open_chunk(&cipher, counter, is_last, &mut buf)
            .map_err(|()| Error::Invalid("payload decryption failed"))?;
        if is_last && index > 0 && opened.is_empty() {
            return Err(Error::Invalid("unexpected empty final chunk"));
        }
        plaintext.extend_from_slice(opened);
    }

    Ok(SecretSlice::from(plaintext))
}

fn random_bytes<const N: usize>(rng: &SystemRandom) -> Result<[u8; N], Error> {
    let mut bytes = [0_u8; N];
    rng.fill(&mut bytes)
        .map_err(|_err| Error::Invalid("random number generator failed"))?;
    Ok(bytes)
}

fn scrypt_key(
    passphrase: &str,
    salt: &[u8; SALT_LEN],
    log_n: u8,
) -> Result<SecretBox<[u8; KEY_LEN]>, Error> {
    let mut inner_salt = [0_u8; SCRYPT_SALT_LABEL.len() + SALT_LEN];
    if let Some((head, tail)) = inner_salt.split_at_mut_checked(SCRYPT_SALT_LABEL.len()) {
        head.copy_from_slice(SCRYPT_SALT_LABEL);
        tail.copy_from_slice(salt);
    }
    let params = ScryptParams::new(log_n, 8, 1, KEY_LEN)
        .map_err(|_err| Error::Invalid("invalid scrypt parameters"))?;
    let mut key = Box::new([0_u8; KEY_LEN]);
    derive_scrypt(
        passphrase.as_bytes(),
        &inner_salt,
        &params,
        key.as_mut_slice(),
    )
    .map_err(|_err| Error::Invalid("scrypt key derivation failed"))?;
    Ok(SecretBox::new(key))
}

fn hkdf_key(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<SecretBox<[u8; KEY_LEN]>, Error> {
    let prk = Salt::new(HKDF_SHA256, salt).extract(ikm);
    let info_slices = [info];
    let okm = prk
        .expand(&info_slices, Len32)
        .map_err(|_err| Error::Invalid("HKDF expansion failed"))?;
    let mut key = Box::new([0_u8; KEY_LEN]);
    okm.fill(key.as_mut_slice())
        .map_err(|_err| Error::Invalid("HKDF output failed"))?;
    Ok(SecretBox::new(key))
}

fn make_key(raw: &[u8; KEY_LEN]) -> Result<LessSafeKey, Error> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, raw)
        .map_err(|_err| Error::Invalid("invalid AEAD key"))?;
    Ok(LessSafeKey::new(unbound))
}

fn aead_seal(key: &[u8; KEY_LEN], nonce: [u8; 12], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
    let cipher = make_key(key)?;
    let mut buf = Vec::with_capacity(plaintext.len() + TAG_LEN);
    buf.extend_from_slice(plaintext);
    cipher
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf)
        .map_err(|_err| Error::Invalid("AEAD encryption failed"))?;
    Ok(buf)
}

fn aead_open(key: &[u8; KEY_LEN], nonce: [u8; 12], ciphertext: &[u8]) -> Result<Vec<u8>, ()> {
    let cipher = make_key(key).map_err(|_err| ())?;
    let mut buf = ciphertext.to_vec();
    let plain_len = cipher
        .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf)
        .map_err(|_err| ())?
        .len();
    buf.truncate(plain_len);
    Ok(buf)
}

fn stream_nonce(counter: u64, is_last: bool) -> [u8; 12] {
    let mut nonce = [0_u8; 12];
    if let Some(counter_slot) = nonce.get_mut(3..11) {
        counter_slot.copy_from_slice(&counter.to_be_bytes());
    }
    if let Some(flag) = nonce.get_mut(11) {
        *flag = u8::from(is_last);
    }
    nonce
}

fn seal_chunk(
    cipher: &LessSafeKey,
    counter: u64,
    is_last: bool,
    buf: &mut Vec<u8>,
) -> Result<(), Error> {
    cipher
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(stream_nonce(counter, is_last)),
            Aad::empty(),
            buf,
        )
        .map_err(|_err| Error::Invalid("AEAD encryption failed"))
}

fn open_chunk<'a>(
    cipher: &LessSafeKey,
    counter: u64,
    is_last: bool,
    buf: &'a mut [u8],
) -> Result<&'a [u8], ()> {
    cipher
        .open_in_place(
            Nonce::assume_unique_for_key(stream_nonce(counter, is_last)),
            Aad::empty(),
            buf,
        )
        .map(|slice| &*slice)
        .map_err(|_err| ())
}

fn split_line(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let pos = bytes.iter().position(|&b| b == b'\n')?;
    let line = bytes.get(..pos)?;
    let rest = bytes.get(pos + 1..)?;
    Some((line, rest))
}

fn split_once_byte(bytes: &[u8], sep: u8) -> Option<(&[u8], &[u8])> {
    let pos = bytes.iter().position(|&b| b == sep)?;
    let head = bytes.get(..pos)?;
    let tail = bytes.get(pos + 1..)?;
    Some((head, tail))
}

fn decode_exact<const N: usize>(b64: &[u8]) -> Result<[u8; N], Error> {
    let decoded = STANDARD_NO_PAD
        .decode(b64)
        .map_err(|_err| Error::Invalid("invalid base64 in age header"))?;
    decoded
        .try_into()
        .map_err(|_err| Error::Invalid("unexpected field length in age header"))
}

fn parse_log_n(bytes: &[u8]) -> Result<u8, Error> {
    if bytes.is_empty() || bytes.starts_with(b"0") || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(Error::Invalid("invalid scrypt work factor"));
    }
    let s =
        std::str::from_utf8(bytes).map_err(|_err| Error::Invalid("invalid scrypt work factor"))?;
    let log_n: u8 = s
        .parse()
        .map_err(|_err| Error::Invalid("invalid scrypt work factor"))?;
    if log_n == 0 || log_n >= 64 {
        return Err(Error::Invalid("invalid scrypt work factor"));
    }
    Ok(log_n)
}

/// Picks an scrypt work factor (`log_n`) that takes roughly one second on this machine.
fn target_work_factor() -> u8 {
    let measure = |log_n: u8| -> Duration {
        let start = Instant::now();
        if let Ok(params) = ScryptParams::new(log_n, 8, 1, KEY_LEN) {
            let mut out = [0_u8; KEY_LEN];
            let _derived = derive_scrypt(b"", b"", &params, &mut out).is_ok();
        }
        start.elapsed()
    };

    let mut log_n = 10_u8;
    let mut duration = measure(log_n);
    while duration.is_zero() && log_n < 20 {
        log_n += 1;
        duration = measure(log_n);
    }
    while duration < ONE_SECOND && log_n < 63 {
        log_n += 1;
        duration = duration.saturating_mul(2);
    }
    log_n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden vectors encrypted by `age` 0.12.1 (`scrypt`, `log_n = 4`).
    const GOLDEN_EMPTY: &str = "YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IHNjcnlwdCAvRUx6bHlHMXZ1QXAvRjNIK0hMTWdRIDQKK1Rod3VnOGF1ZnFib3JLOW8zZVg3TzVXdWN4aDBEQmxYTE42dUwrYlJCUQotLS0gbGZiMkVBNkdXZUtVSzFka25yRFRjemtmN0tacnk0Vzg3S0NGalpJaXJ6MAps4Oz0HYtPi4KBphaHhJyfXpGKVuMcRiEQigcl6WqMKQ";
    const GOLDEN_HELLO: &str = "YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IHNjcnlwdCBXS21BZ09oOTdjYXhpRnRXQnNuN2Z3IDQKUGhLS1E4Mlh1Q1hFMjV2aEFKUTh2eVRkWTVmTFRUT2l3NUZQNkwweEk4cwotLS0geWNRbzA5b1h4MTExQ3ExVnNvckQ1d3N0U2FXdEFITnBiUDhsVVJkdG9uWQpODs3JAZ7g8KcV3U1GaKlgbDuBwm+80NHy6Evm34AbyPDC2wF+gF4uMpNUeISWe2x98qLe8w";

    #[test]
    fn decrypts_reference_age_v1_vectors() {
        let pass = SecretString::from("correct horse battery staple");
        let empty = STANDARD_NO_PAD.decode(GOLDEN_EMPTY).unwrap();
        assert_eq!(
            decrypt(&pass, &empty).unwrap().expose_secret(),
            b"",
            "empty age v1 vector"
        );
        let hello = STANDARD_NO_PAD.decode(GOLDEN_HELLO).unwrap();
        assert_eq!(
            decrypt(&pass, &hello).unwrap().expose_secret(),
            b"postden age v1 vector",
            "hello age v1 vector"
        );
    }

    #[test]
    fn round_trips_across_chunk_boundaries() {
        let pass = SecretString::from("correct horse battery staple");
        for len in [
            0,
            1,
            17,
            CHUNK_SIZE - 1,
            CHUNK_SIZE,
            CHUNK_SIZE + 1,
            CHUNK_SIZE * 2 + 5,
        ] {
            let data: Vec<u8> = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
            let sealed = encrypt(&pass, &data, Some(4)).unwrap();
            let opened = decrypt(&pass, &sealed).unwrap();
            assert_eq!(
                opened.expose_secret(),
                data.as_slice(),
                "round trip failed for len={len}"
            );
        }
    }

    #[test]
    fn rejects_wrong_passphrase_and_tampered_files() {
        let pass = SecretString::from("correct horse battery staple");
        let wrong = SecretString::from("wrong passphrase");
        let sealed = encrypt(&pass, b"secret payload", Some(4)).unwrap();

        assert!(
            matches!(decrypt(&wrong, &sealed), Err(Error::WrongPassphrase)),
            "wrong passphrase"
        );

        let mut bad_payload = sealed.clone();
        *bad_payload.last_mut().unwrap() ^= 1;
        assert!(
            matches!(decrypt(&pass, &bad_payload), Err(Error::Invalid(_))),
            "tampered payload"
        );

        let truncated = &sealed[..sealed.len() - 1];
        assert!(
            matches!(decrypt(&pass, truncated), Err(Error::Invalid(_))),
            "truncated payload"
        );

        let mut bad_mac = sealed;
        let mac_pos = bad_mac.windows(4).position(|w| w == b"--- ").unwrap() + 5;
        bad_mac[mac_pos] = if bad_mac[mac_pos] == b'A' { b'B' } else { b'A' };
        assert!(
            matches!(decrypt(&pass, &bad_mac), Err(Error::Invalid(_))),
            "tampered header MAC"
        );
    }
}
