//! Release tooling for signed in-app updates.
//!
//! ```text
//! update_sign keygen <private-key-file>         # prints the public key (hex)
//! update_sign sign <file>                       # writes <file>.sig
//! update_sign verify <file> [<signature-file>]  # verifies against UPDATE_PUBLIC_KEY_HEX
//! ```
//!
//! `sign` reads the 32-byte seed (hex) from `APUS_UPDATE_PRIVATE_KEY`.

use std::io::Read;

use ed25519_dalek::{Signer, SigningKey};

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["keygen", out] => {
            use std::io::Write;
            let mut seed = [0_u8; 32];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut seed))
                .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts
                .open(out)
                .map_err(|e| format!("cannot create {out}: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("cannot chmod {out}: {e}"))?;
            }
            file.write_all(format!("{}\n", to_hex(&seed)).as_bytes())
                .map_err(|e| format!("cannot write {out}: {e}"))?;
            let key = SigningKey::from_bytes(&seed);
            println!("{}", to_hex(key.verifying_key().as_bytes()));
            Ok(())
        }
        ["sign", file] => {
            let seed_hex = std::env::var("APUS_UPDATE_PRIVATE_KEY")
                .map_err(|_| "APUS_UPDATE_PRIVATE_KEY is not set".to_string())?;
            let seed: [u8; 32] = apus_core::update::decode_hex(&seed_hex)
                .and_then(|b| b.try_into().ok())
                .ok_or("APUS_UPDATE_PRIVATE_KEY must be 32 bytes of hex")?;
            let data = std::fs::read(file).map_err(|e| format!("cannot read {file}: {e}"))?;
            let sig = SigningKey::from_bytes(&seed).sign(&data);
            std::fs::write(
                format!("{file}.sig"),
                format!("{}\n", to_hex(&sig.to_bytes())),
            )
            .map_err(|e| format!("cannot write signature: {e}"))?;
            Ok(())
        }
        ["verify", file] => verify_file(file, &format!("{file}.sig")),
        ["verify", file, sig_file] => verify_file(file, sig_file),
        _ => Err(
            "usage: update_sign keygen <private-key-file> | sign <file> | verify <file> [<sig>]"
                .into(),
        ),
    }
}

fn verify_file(file: &str, sig_file: &str) -> Result<(), String> {
    let data = std::fs::read(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let sig_hex =
        std::fs::read_to_string(sig_file).map_err(|e| format!("cannot read {sig_file}: {e}"))?;
    apus_platform::update::verify_update_signature(
        apus_platform::update::UPDATE_PUBLIC_KEY_HEX,
        &data,
        sig_hex.trim(),
    )
    .map_err(|e| format!("signature verification failed for {file}: {e}"))?;
    println!("verified Ed25519 signature for {file}");
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
