# Gotibell

An unofficial [Gotify](https://gotify.net) client for the Linux system tray.
Click the tray icon to see your messages. New messages also arrive as normal system notifications.

**Status:** the KDE Plasma version works. A GNOME version with its own native interface is planned.

| Light | Dark | Settings |
|---|---|---|
| ![Message list with a light theme](docs/screenshots/messages-light.png) | ![Message list with a dark theme](docs/screenshots/messages-dark.png) | ![Settings with six tray icons](docs/screenshots/settings.png) |

## Features

- Popup in the tray corner, and the same list as a normal window
- Follows your KDE colours, fonts and icons, light or dark
- Notifications follow Gotify priorities: 0 is silent, 1-3 quiet, 4-7 normal, 8 and above stay until dismissed
- Mark on the tray icon for unread messages
- Six tray icons to choose from, in colour or in the colour of your panel
- Markdown, images and links; copy, delete and clear all
- Messages you missed while offline: up to 5 one by one, then a summary (you can change this)
- The token is stored in your system keyring
- Works with a self-signed certificate, if you allow it

## Packages (KDE)

Download a package for x86-64 from the [latest release](https://github.com/Reanz1/gotibell/releases/latest):

| File | For | Install |
|---|---|---|
| `.rpm` | Fedora 44 | `sudo dnf install ./gotibell-kde-*.rpm` |
| `.deb` | Debian 13, Ubuntu 26.04 and later | `sudo apt install ./gotibell-kde_*.deb` |
| `.pkg.tar.zst` | Arch Linux | `sudo pacman -U gotibell-kde-*.pkg.tar.zst` |
| `.flatpak` | Any distribution | `flatpak install --user ./gotibell-kde-*.flatpak` |

The packages are not signed. `SHA256SUMS` in the release has their checksums.

`packaging/build.sh` builds every package in containers and puts them in `dist/`.
It needs Podman or Docker, and `org.flatpak.Builder` for the Flatpak. `packaging/build.sh --help` lists the options.
`packaging/test.sh` installs the rpm, deb and Arch packages in clean containers and starts the program.

## Build and install (KDE)

You need a recent Rust (1.95 or later), a C++ compiler, CMake, and Qt 6 with KDE Frameworks 6. On Fedora:

    sudo dnf install git cargo gcc-c++ cmake qt6-qtbase-devel qt6-qtdeclarative-devel \
        kf6-kirigami kf6-qqc2-desktop-style layer-shell-qt

Then:

    git clone https://github.com/Reanz1/gotibell.git
    cd gotibell
    cargo build --release
    ./install.sh

This installs for your user only, in `~/.local`. `./install.sh --uninstall` removes it, and `./install.sh --help` lists the options.

## Set up

1. Open your Gotify server in a browser, go to **Clients**, and create one.
2. Start Gotibell, then enter the server address and the client token.

App tokens do not work: they can only send messages.

If your server has a self-signed certificate, tick **Accept a self-signed certificate** when you sign in.
Do this on a network you trust. Gotibell remembers that certificate and refuses any other. When you renew it, sign out and sign in again.

Images in a message load from the address in the message. The owner of that address can see your IP address and when you opened the list.

## Development

`docs/design.md` describes the structure. `cargo test` runs the tests with a built-in fake server.

Debug builds read the token from `GOTIBELL_TEST_TOKEN` when it is set, and then do not use the keyring.

## License

[MIT](LICENSE). Gotibell is not affiliated with the Gotify project.
