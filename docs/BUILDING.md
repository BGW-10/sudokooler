# Building sudokooler

If you just want to run sudokooler, start with the [prebuilt downloads](../README.md#install). Build from source for the Windows tray app, the Rust library, or changes that haven’t shipped yet.

## Prerequisites

Install [stable Rust with rustup](https://rustup.rs/) and Git. Use a current stable toolchain with Rust 2024 support.

- **Linux** needs a C compiler, pkg-config, and development headers for udev. On Debian or Ubuntu, run `sudo apt install build-essential pkg-config libudev-dev libhidapi-dev`.
- **Windows** needs the Microsoft C++ build tools and Windows SDK for the default MSVC toolchain. Select **Desktop development with C++** if the Rust installer prompts you.

Clone the repository and run the remaining commands from its root.

```bash
git clone https://github.com/BGW-10/sudokooler.git
cd sudokooler
```

## Linux

```bash
cargo build --release --bin sudokooler
./target/release/sudokooler --dry-run --count 3
```

### Install the Debian package

Already have a `.deb`? Skip the build commands and open a terminal in the folder containing the package. Otherwise, build the tarball and `.deb` on x86-64 Debian or Ubuntu with Python 3 and `dpkg-deb`.

```bash
python3 packaging/bundle_linux.py
cd dist
```

With just one matching package in the folder, install it and check the service.

```bash
sudo apt install ./sudokooler_*_amd64.deb
systemctl status sudokooler
```

The package installs `/usr/bin/sudokooler` and a udev rule. On first install it also enables and starts the service when systemd is running.

### Other Linux distros

If your distro uses systemd and udev, you can install the files straight from the checkout.

```bash
sudo install -m 755 target/release/sudokooler /usr/local/bin/
sudo install -m 644 packaging/99-sudokooler.rules /etc/udev/rules.d/
sudo install -m 644 packaging/sudokooler.service /etc/systemd/system/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
sudo systemctl daemon-reload
sudo systemctl enable --now sudokooler
```

## Windows

Build both executables and check the sensors in PowerShell.

```powershell
cargo build --release --bins
.\target\release\sudokooler.exe --dry-run --count 3
```

To run the tray app, start `.\target\release\sudokooler-tray.exe`. Hover over the icon for readings or click it to change units, pause the display, or toggle **Run at Startup**. The tray saves your unit preference in `%APPDATA%\sudokooler\settings.toml`. Startup uses an elevated Task Scheduler entry at sign-in.

### Windows sensor setup

A plain Cargo build includes the code for PawnIO. To get temperature and power readings on a supported CPU, you’ll also need the driver, its signed CPU module, and administrator access.

1. Install [PawnIO](https://pawnio.eu/).
2. Get `AMDFamily17.bin` for AMD Ryzen or `IntelMSR.bin` for Intel from the [PawnIO module releases](https://github.com/namazso/PawnIO.Modules/releases).
3. Create `target\release\pawnio\` and put the module there. For a custom location, set `SUDOKOOLER_PAWNIO_MODULE` to the module’s file path or its directory.
4. Run the CLI or tray app as Administrator. If the tray is already running, use **Restart as Administrator** when offered.

The search order is the environment override, `pawnio\` beside the executable, `C:\Program Files\sudokooler\pawnio\`, then `C:\Program Files\PawnIO\modules\`. Without PawnIO access, usage and frequency still work.

### Package the Windows app

```powershell
python packaging/bundle_windows.py
```

The script builds both executables, verifies the PawnIO downloads against pinned SHA-256 checksums, and creates `dist\sudokooler-windows-x86_64.zip`. Extract the whole ZIP to keep the modules beside the app. The tray’s **Install PawnIO Driver...** action opens the bundled installer when available.

To update PawnIO, change the version and SHA-256 together in [the Windows bundler](../packaging/bundle_windows.py). Check the asset digest on the corresponding [installer release](https://github.com/namazso/PawnIO.Setup/releases) or [module release](https://github.com/namazso/PawnIO.Modules/releases).

With Inno Setup 6 installed, the script also builds `dist\sudokooler-setup.exe`. Pass `--require-installer` to fail if the compiler is missing. The installer offers PawnIO setup and startup at sign-in.

## Run the checks

From the repository root, run the same Rust checks as [CI](../.github/workflows/ci.yml).

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --lib
```

Run `python3 -m unittest discover -s packaging` to test release versioning and download verification. For packaging changes, run `python3 packaging/bundle_linux.py --validate-only` on Linux or `python packaging/bundle_windows.py --validate-iss-only` on Windows with Inno Setup. These checks use temporary files and work offline.

For a quick USB inventory from the checkout, run `cargo run --bin sudokooler -- --list-devices`. See the [CLI guide](CLI.md) for the other commands.
