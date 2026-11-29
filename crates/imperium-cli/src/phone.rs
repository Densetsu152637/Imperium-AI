//! `imperium phone`: pair phones with this computer, list them, and revoke them.

use anyhow::bail;
use imperium_protocol::methods::{
    PhoneDevices, PhoneDevicesParams, PhonePair, PhonePairParams, PhoneRevoke, PhoneRevokeParams,
};

use crate::{block_on, connect};

pub fn pair() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client.call::<PhonePair>(PhonePairParams {}).await?;
        match &result.url {
            Some(url) if on_this_computer(url) => println!(
                "The phone listener is at {url}, on this computer only. Reach it from the phone \
                 through an encrypting proxy, such as `tailscale serve --bg {}` (then open the \
                 https address it prints), and enter this code:",
                url.trim_end_matches('/')
            ),
            Some(url) => {
                println!(
                    "Warning: the phone listener at {url} is not encrypted (phone.allow_lan). \
                     Anyone on that network can read this pairing, the phone's token and what \
                     it is shown, and can then act as the phone."
                );
                println!("On the phone, open {url} and enter this code:");
            }
            None => println!(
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

/// Whether the phone app's `http://<address>/` URL is on a loopback address.
fn on_this_computer(url: &str) -> bool {
    url.trim_start_matches("http://")
        .trim_end_matches('/')
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback())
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
