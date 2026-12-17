# sudokooler

sudokooler is a lightweight replacement for MasterCraft that runs on Windows and Linux. It sends CPU temperature, power draw, usage, and clock speed directly to your Sudokoo cooler’s display over USB, without the bloat of the full MasterCraft suite.

## Supported hardware

| Cooler | USB ID (VID/PID) | Status |
| --- | --- | --- |
| Sudokoo SK700V | `381C:0003` | Tested and supported |

If your cooler isn’t listed, you can [request support](#contributing).

## Install

Open the [**latest release**](https://github.com/BGW-10/sudokooler/releases/latest) and look under **Assets** for the prebuilt installer or archive for your system. All downloads are for 64-bit Intel and AMD PCs.

| System | Installer or package | Archive |
| --- | --- | --- |
| Windows | `sudokooler-setup.exe` | [Windows ZIP](https://github.com/BGW-10/sudokooler/releases/latest/download/sudokooler-windows-x86_64.zip) |
| Linux | `sudokooler_<version>_amd64.deb` for Debian, Ubuntu, and derivatives | [Linux tarball (.tar.gz)](https://github.com/BGW-10/sudokooler/releases/latest/download/sudokooler-linux-x86_64.tar.gz) |

### Windows

**Installer** — Run `sudokooler-setup.exe` and follow the prompts. You can install [PawnIO](https://pawnio.eu/) for CPU temperature and power readings and choose whether sudokooler starts at sign-in.

**Portable ZIP** — Extract the whole ZIP and run `sudokooler-tray.exe`. Click the tray icon to switch between °C and °F or turn on **Run at Startup**.

### Linux

#### Debian, Ubuntu, and derivatives

Download the **`.deb` package** and open a terminal in the folder where you saved it. Run the following command to install it.

```bash
sudo apt install ./sudokooler_*_amd64.deb
```

That takes care of USB permissions and starts sudokooler now and at boot on systems running systemd.

#### Other Linux distros

If I don’t have a package for your distro, [grab the tarball](https://github.com/BGW-10/sudokooler/releases/latest/download/sudokooler-linux-x86_64.tar.gz). It includes the app, a udev rule for USB access, and a systemd service.

<details>
<summary>Install the tarball on a system with systemd and udev</summary>

Open a terminal in your downloads folder and run these commands.

```bash
tar -xzf sudokooler-linux-x86_64.tar.gz
cd sudokooler-linux-x86_64
sudo install -m 755 sudokooler /usr/local/bin/
sudo install -m 644 99-sudokooler.rules /etc/udev/rules.d/
sudo install -m 644 sudokooler.service /etc/systemd/system/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
sudo systemctl daemon-reload
sudo systemctl enable --now sudokooler
```

Your display should start updating right away. If it stays blank, [check whether sudokooler can see your cooler](docs/CLI.md#identify-your-cooler).

</details>

## Contributing

To request support for your cooler, [open an issue](https://github.com/BGW-10/sudokooler/issues/new?title=Device%20request%3A%20) and tell me which model you have.

If you’d like to add support yourself, follow the [Adding a protocol guide](docs/ADDING_A_PROTOCOL.md) and submit a PR.

## Guides

Reading this in a downloaded bundle? [Browse the guides on GitHub](https://github.com/BGW-10/sudokooler/tree/main/docs).

- [Use the command line](docs/CLI.md) to find your cooler, check sensor readings, or get JSON output.
- [Build from source](docs/BUILDING.md) to try the latest changes or make an installer.
- [Use the Rust library](docs/LIBRARY.md) to read sensors or drive a display from your own app.
- [Explore the architecture](docs/ARCHITECTURE.md) to see how the pieces fit together.

## License and credits

[MIT](LICENSE). The original implementation used reverse-engineered SK700V USB reports and was developed with help from Google Antigravity.
