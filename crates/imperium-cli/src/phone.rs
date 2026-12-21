//! `imperium phone`: pair phones with this computer, list them, and revoke them.

use anyhow::bail;
use imperium_protocol::methods::{
    PhoneDevices, PhoneDevicesParams, PhonePair, PhonePairParams, PhoneRevoke, PhoneRevokeParams,
};

use crate::rpc::{block_on, connect};

pub fn pair(new_certificate: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client
            .call::<PhonePair>(PhonePairParams {
                new_certificate: new_certificate.then_some(true),
            })
            .await?;
        if new_certificate && result.fingerprint.is_some() {
            println!(
                "The phone listener has a new key and certificate: every phone paired before \
                 must pair again.\n"
            );
        }
        match (&result.url, &result.fingerprint) {
            (Some(url), Some(fingerprint)) => {
                println!(
                    "The phone listener at {url} serves HTTPS with a certificate this computer \
                     made (phone.allow_lan). The phone's browser warns that it is not trusted: \
                     open the certificate details, check that the SHA-256 fingerprint is\n\n    \
                     {fingerprint}\n\nand only then accept it. A different fingerprint means \
                     someone else is answering: do not enter the code."
                );
                if let Some(spki) = &result.spki_sha256 {
                    println!(
                        "\nThe phone app pins the certificate's key, whose SHA-256 (of its \
                         SubjectPublicKeyInfo) is\n\n    {spki}\n\nIt stays the same when the \
                         certificate is renewed, and changes only with --new-certificate or when \
                         the key file can no longer be read."
                    );
                }
                println!("\nThen enter this code:");
            }
            (Some(url), None) if on_this_computer(url) => println!(
                "The phone listener is at {url}, on this computer only. Reach it from the phone \
                 through an encrypting proxy, such as `tailscale serve --bg {}` (then open the \
                 https address it prints), and enter this code:",
                url.trim_end_matches('/')
            ),
            (Some(url), None) => {
                println!(
                    "Warning: the phone listener at {url} is not encrypted. Anyone on that \
                     network can read this pairing, the phone's token and what it is shown, and \
                     can then act as the phone."
                );
                println!("On the phone, open {url} and enter this code:");
            }
            (None, _) => println!(
                "The phone listener is off: phone.bind is unset, or it is not a loopback \
                 address and phone.allow_lan is not set (the daemon's log says which). Set \
                 phone.bind to an address such as 127.0.0.1:7681 and restart the daemon. Then \
                 enter this code:"
            ),
        }
        println!(
            "\n    {}\n\nIt works once and expires in {} minutes; a few wrong tries withdraw it.",
            result.pairing.code,
            result.pairing.expires_in_s / 60
        );
        Ok(())
    })
}

/// The address in the phone app's `http://<address>/` URL.
fn address(url: &str) -> Option<std::net::SocketAddr> {
    url.trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .parse()
        .ok()
}

/// Whether the phone app's URL is on a loopback address.
fn on_this_computer(url: &str) -> bool {
    address(url).is_some_and(|address| address.ip().is_loopback())
}

pub fn devices() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let devices = client
            .call::<PhoneDevices>(PhoneDevicesParams {})
            .await?
            .devices;
        if devices.is_empty() {
            println!("No phones are paired.");
        }
        for device in devices {
            println!(
                "{}  {}  ({}; paired {})",
                device.id,
                device.name,
                device.scopes.join(", "),
                device.paired_at
            );
        }
        Ok(())
    })
}

pub fn revoke(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client
            .call::<PhoneRevoke>(PhoneRevokeParams { id: id.clone() })
            .await?;
        if !result.found {
            bail!("no paired phone {id}");
        }
        println!("unpaired {id}");
        Ok(())
    })
}
