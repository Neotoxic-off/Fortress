# Running a relay for Fortress

PCs that sync a vault find each other through a relay. When they cannot connect directly, it also
carries their encrypted data. This guide sets up [iroh-relay](https://github.com/n0-computer/iroh),
the server Fortress works with, on a Linux server with systemd.

A relay never holds a vault or a key. It does see the IP addresses of the PCs, when they are on and
how much they exchange.

## What you need

- A small Linux server (x86-64) with a public address. What counts is its traffic allowance: data
  that cannot go directly between two PCs comes in and goes out again.
- A domain name, such as `relay.example.org`, whose `A` record (and `AAAA`, for IPv6) points to it.
- These ports open in its firewall, and used by nothing else:

| Port     | Used for                                                              |
| -------- | --------------------------------------------------------------------- |
| 443/tcp  | The relay itself, and getting its certificate from Let's Encrypt      |
| 80/tcp   | Telling a PC that a network shows a sign-in page first                |
| 7842/udp | Telling a PC its public address, so that two PCs can connect directly |

## 1. Install the server

```sh
version=v1.7.0
archive=iroh-relay-$version-x86_64-unknown-linux-musl.tar.gz
curl -fLO "https://github.com/n0-computer/iroh/releases/download/$version/$archive"
echo "5bae9cb4a5cc08a727d2dc8cb1572908daf1311db60daff863b60cb021f53704  $archive" | sha256sum -c
```

Go on only if the last line says `OK`.

```sh
tar -xzf "$archive"
sudo install -m 755 iroh-relay /usr/local/bin/iroh-relay
```

## 2. Configure it

Write `/etc/iroh-relay.toml`, with your domain name and an e-mail address for Let's Encrypt:

```toml
enable_quic_addr_discovery = true
# Would be open to anyone on port 9090.
enable_metrics = false
# Keeps another relay from passing itself off as one of your PCs.
min_protocol_version = "iroh-relay-v3"

[tls]
cert_mode = "LetsEncrypt"
hostname = "relay.example.org"
contact = "you@example.org"
cert_dir = "/var/lib/iroh-relay"

# What each PC may send, so that none uses up the server: 4 MiB/s.
[limits.client.rx]
bytes_per_second = 4194304
max_burst_bytes = 8388608
```

Anyone who knows the address can use the relay. To keep it to your own PCs, list the ids of their
devices, which are the names of the files in the `log` folder of the vault, without `.log`. A new PC
must be in the list before it is added to the vault, so this suits a relay whose PCs rarely change.

## 3. Start it

Write `/etc/systemd/system/iroh-relay.service`:

```ini
[Unit]
Description=iroh relay
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/usr/local/bin/iroh-relay --config-path /etc/iroh-relay.toml
# The only signal it stops cleanly on.
KillSignal=SIGINT
Restart=on-failure
RestartSec=5
DynamicUser=yes
StateDirectory=iroh-relay
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
ProtectSystem=strict
ProtectHome=yes
PrivateDevices=yes

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now iroh-relay
systemctl status iroh-relay
curl -fsS https://relay.example.org/ping && echo "The relay answers"
```

The first start takes a moment, while it gets its certificate. If it does not answer, read
`journalctl -u iroh-relay`.

## 4. Use it

On every PC, open **Settings › Devices**, type `https://relay.example.org` under **Your own relay**,
and save. PCs that use different relays do not find each other.

## Keeping it up to date

Follow the [releases of iroh](https://github.com/n0-computer/iroh/releases). To update, repeat step 1
with the new version and the checksum GitHub shows beside the file, then run
`sudo systemctl restart iroh-relay`.
