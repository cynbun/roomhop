<p align="center">
  <img src="docs/banner.png" alt="Roomhop: hop between display setups from the tray or your phone" width="100%">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-1c1a22?style=flat-square&logo=windows&logoColor=ff6f91" alt="Windows">
  <img src="https://img.shields.io/badge/Linux-1c1a22?style=flat-square&logo=linux&logoColor=ff6f91" alt="Linux">
  <img src="https://img.shields.io/badge/made_with-Rust-ff6f91?style=flat-square&labelColor=1c1a22" alt="Made with Rust">
  <img src="https://img.shields.io/badge/size-2_MB-ff6f91?style=flat-square&labelColor=1c1a22" alt="2 MB">
  <img src="https://img.shields.io/badge/license-MIT-ff6f91?style=flat-square&labelColor=1c1a22" alt="MIT">
</p>

<p align="center">
  Two monitors at the desk, a TV in another room, one PC.<br>
  Switch between display setups from the <b>tray</b>, a <b>hotkey</b> or your <b>phone</b>.
</p>

<p align="center">
  <img src="docs/desktop.png" alt="Roomhop's page in a desktop browser" width="90%">
</p>

## What it does

### Profiles

A profile is a whole display setup: which screens are on, which is the main one, where they sit, resolution, refresh rate, rotation, HDR and scaling. Make as many as you like. **New profile** has starting points (Desk, Gaming, Living room, Bedroom, Movie night and more): pick which screens are on and how they sit, then change the details. Give each one a pixel icon and a colour, and pin up to four as favourites.

A profile can also change only some things, like a "144 Hz" profile that only sets one monitor's refresh rate.

### Safe switching

Every change asks "Keep this setup?" and goes back by itself after 15 seconds if nobody answers, so a TV that shows nothing never leaves you stuck. Answer on the PC, with a hotkey, or on your phone. A profile you trust can skip the question. It never turns off every screen.

<table>
  <tr>
    <td width="33%"><img src="docs/phone.png" alt="Roomhop on a phone"></td>
    <td width="33%"><img src="docs/phone-keep.png" alt="Keep this setup? on a phone"></td>
    <td width="33%"><img src="docs/new-profile.png" alt="New profile with starting points"></td>
  </tr>
  <tr>
    <td valign="top"><b>Phone, tablet, laptop.</b> The PC serves a small web page on your home network. Nothing to install on the phone.</td>
    <td valign="top"><b>Keep it from the sofa.</b> The question shows up on every paired device.</td>
    <td valign="top"><b>New profile.</b> Pick a starting point, the screens and the layout.</td>
  </tr>
</table>

### Quick changes

Resolution, refresh rate, rotation, on/off and main display for each screen, from the tray or the page. Only modes the screen reports are offered. A monitor that sits above or beside the main one stays there when you turn it.

### Sound

Pick a sound output and a microphone in a profile and they become the defaults when you switch to it. Going back puts the old ones back. The tray menu can change them at any time.

A TV's sound device only exists while the TV is on, so there's also "The main display's own speakers", which waits for it to show up (Windows only).

### And

- **Hotkeys.** One per profile if you want. None are set by default.
- **Automatic switching** (off until you add a rule): when a screen is plugged in or a TV wakes up, and when Roomhop starts.
- **Run something after switching**, like Steam Big Picture for the TV. Only the PC itself can set this; a phone can't.
- **History** of the last 10 switches, with "Back to previous setup".
- **Import and export** profiles as a file.

The question on the PC is a small window in the corner:

<p align="center">
  <img src="docs/confirm-window.png" alt="Keep this display setup?" width="440">
</p>

## Install

Downloads are on the [releases page](https://github.com/cynbun/roomhop/releases/latest).

### Windows

Run `roomhop-<version>-setup.exe`. It installs for your user only. You can tick:

- Start with Windows.
- Let phones and tablets on my home network connect. This adds one Windows Firewall rule, for Roomhop only, on private networks only. Windows asks for admin rights for this step. If Windows has your home network down as "public", change it to private in the network's settings.
- A desktop shortcut.

Windows may say the publisher is unknown, because the program isn't signed. "More info" has a button to run it anyway.

### Windows, portable

Unzip `roomhop-<version>-portable.zip` anywhere and run `roomhop.exe`. Because of the `portable.txt` file in that folder, settings, profiles and paired devices stay in a `roomhop-data` folder right there. Delete `portable.txt` to use the normal location. The portable version doesn't add a firewall rule; Windows asks the first time.

To check a download, compare it with `SHA256SUMS.txt` on the release page.

### Linux

Roomhop works on Hyprland and on X11. Other Wayland desktops (GNOME, KDE) aren't supported yet. There's no ready-made Linux download, so you build it; that takes a minute or two. The Linux side has been built and its parsers are tested, but it has had little use on real setups so far. Reports are welcome.

**1. Packages.** A C compiler and git for building, `pactl` for sound, `xrandr` and `notify-send` for X11.

Arch, CachyOS, EndeavourOS, Manjaro:

```sh
sudo pacman -S --needed base-devel git curl libpulse xorg-xrandr libnotify
```

Debian, Ubuntu, Linux Mint, Pop!_OS:

```sh
sudo apt install build-essential git curl pulseaudio-utils x11-xserver-utils libnotify-bin
```

Fedora:

```sh
sudo dnf install gcc git curl pulseaudio-utils xrandr libnotify
```

openSUSE:

```sh
sudo zypper install gcc git curl pulseaudio-utils xrandr libnotify-tools
```

**2. Rust 1.88 or newer.** Many distributions ship an older one. If `rustc --version` says less, get it from [rustup.rs](https://rustup.rs).

**3. Roomhop itself:**

```sh
git clone https://github.com/cynbun/roomhop.git
cd roomhop
sh installer/linux/install.sh
```

This puts `roomhop` in `~/.local/bin` and adds an icon and a menu entry. Run `roomhop` to start it; it stays in the background. If you use a firewall, let TCP port 47821 in from your home network for phones.

**Hyprland** doesn't let apps grab global keys, so bind them in `~/.config/hypr/hyprland.conf`:

```
exec-once = roomhop
bind = CTRL ALT SHIFT, K, exec, roomhop keep
bind = CTRL ALT SHIFT, D, exec, roomhop panic
bind = CTRL ALT SHIFT, 1, exec, roomhop switch Desk
bind = CTRL ALT SHIFT, 2, exec, roomhop switch TV
```

To update, run `git pull`, `cargo build --release` and the install script again. To remove it, delete `~/.local/bin/roomhop`, `~/.local/share/applications/roomhop.desktop` and `~/.config/roomhop`.

## First start

The settings window opens and shows **Check your displays**: a guess at which one is your main monitor, the second monitor and the TV. Fix what's wrong and press "Looks right".

It starts without any profiles. Set your displays up the way you like, press **New profile** and keep that. Want to look around first? `roomhop demo` runs the whole thing with pretend displays.

On Windows the bunny on a screen sits in the tray. Click it for profiles, displays, sound and the settings.

## Pairing a phone

1. On the PC: **Settings and phone...** in the tray (or `roomhop settings`), then **Pair a device**. A QR code and a six-letter code appear, good for 10 minutes.
2. On the phone: scan the QR code. Or open the address shown and type the code.
3. On iPhone: Share, **Add to Home Screen**. It opens full screen like an app.

Each paired device is listed in the settings, where you can rename or remove it.

The address uses port 47821 and that doesn't change unless you change it in the settings. Your router can give the PC another IP address, though, so the page is also at the PC's own name, like `http://my-pc.local:47821`. A paired phone that can reach that name offers to move to it, without pairing again.

<details>
<summary><b>Security, and why plain HTTP</b></summary>
<br>

- The page listens on the PC's home network address only and turns away anything from outside private address ranges. Nothing goes to the internet.
- Every request needs a device token. The PC keeps only a hash of it.
- The pairing code is short-lived and is cancelled after five wrong tries.
- The PC's own settings window uses a separate token that changes at every start and only works from the PC itself. Only that window can change the settings, pair devices, set hotkeys or set a program to run. Paired devices can switch and edit profiles, and change displays and sound.
- It's plain HTTP. That's the usual trade-off on a home network: no certificate warnings, and it works in every browser. Someone who can read your Wi-Fi traffic could copy a device token and switch your displays, but couldn't run programs or change settings. If that worries you, turn phone access off.
- The `.local` name is looked up by asking the network, and anyone on it could answer. Say no to it on networks you share with people you don't trust.
- **New port at every start** (off by default) makes the page harder to find. Every device then has to scan a new code after each start.

</details>

## Keys

| Keys | Does |
|---|---|
| Ctrl + Alt + Shift + K | Keep the waiting change (only taken while one waits) |
| Ctrl + Alt + Shift + D | Straight to the emergency profile, no questions |
| your choice | One per profile, none by default |

The emergency profile is the one you pick in the settings, or else the one called Desk. Without either, every display is turned on.

In a browser on a computer: 1 to 4 switch to the favourites, Enter keeps a waiting change, Esc goes back, ? shows the list.

## Command line

<details>
<summary><b>All commands</b></summary>
<br>

```
roomhop                      start in the background
roomhop settings             open the settings window
roomhop switch TV            switch (asks to keep, like the tray)
roomhop switch TV --dry-run  print what would change, change nothing
roomhop switch --dry-run --validate
                             every profile, and ask Windows to check each one
roomhop keep                 keep the change that's waiting
roomhop back                 go back now instead of waiting
roomhop undo                 back to the setup before the last switch
roomhop panic                straight to the emergency profile
roomhop list                 displays and their modes
roomhop rotate second 180    turn a display (0, 90, 180 or 270)
roomhop profiles             the saved profiles
roomhop audio                sound outputs and inputs
roomhop sound output headphones
                             make a sound output or input the default
roomhop pair                 a pairing code for a phone
roomhop demo                 the whole app with pretend displays
roomhop quit
```

On Windows, `roomhop.com` sits next to `roomhop.exe`, so typing `roomhop` in a terminal in that folder shows the output there.

</details>

## Where it works

| | Windows | Hyprland | Linux, X11 |
|---|---|---|---|
| Screens on and off, positions, main display | yes | yes (no main display; the main one gets focus) | yes |
| Resolution, refresh rate, rotation | yes | yes | yes |
| HDR | yes | partly | no |
| Scaling | yes | yes | no |
| Sound output and input | yes | with `pactl` | with `pactl` |
| Tray icon | yes | no | no |
| Global hotkeys | yes | bind them in hyprland.conf | yes |
| "Keep this setup?" | window on the PC | notification | notification |

On Windows, displays are matched by what they report about themselves (maker, product, serial) plus the port they're plugged into, never by `DISPLAY1` style names, which Windows renumbers. If the PC restarts while a change waits, the old setup is put back at the next start. Changes on Hyprland last until its config is reloaded.

## Files

Everything is in one folder: `%APPDATA%\cynbun\roomhop\config` on Windows, `~/.config/roomhop` on Linux. `config.toml` has the settings, `profiles.json` the profiles, `devices.json` the paired devices (token hashes only) and `history.json` the history. If Roomhop doesn't start or stops by itself, look in `roomhop.log` there.

## Building

You need Rust 1.88 or newer, on Windows also the MSVC build tools.

```sh
cargo build --release
cargo test
```

The Windows installer needs [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
powershell -ExecutionPolicy Bypass -File installer\windows\build.ps1
```

This writes `dist\roomhop-<version>-setup.exe`. `release.ps1` next to it also makes the portable zip and the checksums.

The pictures in `docs/` come from `roomhop demo`, so they only show pretend displays. The banner is `docs/art/banner.html`, rendered at 1280x400.

## Renaming

The name lives in `src/brand.rs`. To rename the app, change the constants there, the package and `[[bin]]` names in `Cargo.toml`, and the `#define` lines at the top of `installer/windows/roomhop.iss`. The scripts in `installer/` also spell out the file names.

The logo is a 16x16 grid in `src/logo.rs` and the profile icons are 12x12 grids in `src/icons.rs`. Edit the rows and run `roomhop __assets assets` to write the PNG and ICO files.

## License

MIT. See [LICENSE](LICENSE).

## Credits

Roomhop is by [cynbun](https://github.com/cynbun): the idea, the look and the bunny, and every call on what it should do and how it should feel. Much of the code was written with an AI coding assistant (Claude) working from those decisions.
