# Building and checking iMirrorReach

These are development instructions. Users of a complete app package do not need
the build tools listed here. Start with the [user guide](USER_GUIDE.md) for using
the app, and [validation status](VALIDATION.md) before describing a build as a release.

## Native app prerequisites

- Windows x64; Windows 11 is the primary development platform.
- Rust with the MSVC toolchain, Cargo, rustfmt and Clippy. Rust 1.96.0 is the
  currently tested version.
- Visual Studio 2022 C++ Build Tools with the desktop C++ workload and Windows
  SDK, including the resource compiler. Do not use the GNU Rust target for this build.
- Git to clone the repository; pinned native source and USB libraries are included.

```powershell
git clone https://github.com/izzudinidrisrx10-web/iMirrorReach.git
cd iMirrorReach
rustup component add rustfmt clippy
cargo build
cargo build --release
```

Cargo compiles the Rust workspace, pinned C++ media core, USB configuration
helper and app icon resources. `target/release` contains `iMirrorReach.exe`,
`iPhoneMirror.UsbConfigurationSwitch.exe`, `libusb-1.0.dll` and `libusb0.dll`.
This directory alone is not a validated distributable: USB DLL runtime requirements
and the optional private wireless runtime must be staged correctly for end users.

Optional managed WDA also needs the `WDA` directory beside the EXE. Build it with
`scripts/prepare-wda-runtime.ps1 -Destination <staging-directory>/WDA`; this
bootstraps a pinned Go SDK on the build host, not on the end user's machine.
See [initial phone setup and runtime provenance](WDA_MANAGED_RUNTIME.md).

The app logo comes from the checked-in ICO, so ordinary builds do not run an
image converter. See [app icon provenance](../assets/APP_ICON.md) and
[Fluent asset provenance](../assets/fluent/README.md) when changing artwork.

## Required checks

```powershell
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo build --release
pwsh -File scripts/check-docs.ps1
```

GitHub Actions runs the source checks and Windows build. CI has no physical
iPhone and cannot certify USB, Bluetooth, wireless or clean-machine usability.
No workflow automatically publishes a release from these checks.

## Check relative GUI control locally

From this source folder, use an x64 Visual Studio Developer PowerShell with
the MSVC prerequisites above. These commands also require the locked Cargo
dependencies to be present in the local cache.

```powershell
cargo test --offline --locked --target x86_64-pc-windows-msvc -p imirror-input-core -p imirror-input-ble
cargo build --offline --locked --release --target x86_64-pc-windows-msvc -p imirror
```

For wireless testing, copy the complete compatible `AirPlay` folder from
your existing local working package beside
`target\x86_64-pc-windows-msvc\release\iMirrorReach.exe`. Keep the package's
private UxPlay and GStreamer files together. Close the existing iMirrorReach
instance before launching the local build from that release directory.

```powershell
Push-Location target\x86_64-pc-windows-msvc\release
.\iMirrorReach.exe
Pop-Location
```

1. Connect the iPhone and wait for Bluetooth Mouse **Ready**. Confirm
   physical motion and a click on a harmless target through video capture.
   Press **Ctrl+Alt+Q** and verify the Windows cursor is free.
2. Follow [Relative GUI control](USER_GUIDE.md#relative-gui-control). Before
   arming, verify the direction and click buttons are disabled. Arm manually,
   then have the desktop agent click the native buttons. Observe all four
   directions, both step sizes, and one intentional activation on the iPhone.
   Record visible effects on the iPhone separately from the reported BLE status.
3. Check **Release**, **Ctrl+Alt+Q**, focus loss and panel close. Turn off
   Bluetooth on the iPhone during use, then reconnect. Verify the GUI remains
   released until re-armed, queued actions do not run after reconnect, and
   neither the next GUI click nor physical capture starts with a held button.
   Also check release when Control is turned off or mirroring disconnects.

## Local bridge client

Build both programs with the same offline cache and Windows SDK 26100.

```powershell
cargo test --offline --locked --target x86_64-pc-windows-msvc -p imirror -p imirror-input-core -p imirror-input-ble --lib --bins -- --test-threads=1
cargo build --offline --locked --release --target x86_64-pc-windows-msvc -p imirror --bin iMirrorReach --example bridge
```

The pipe roundtrip test uses a real Windows named pipe and an isolated
mailbox without a phone. For live use, follow the [arming steps](USER_GUIDE.md#local-control-bridge-windows-named-pipe).
From a background agent process, with the displayed PID in `$serverId` and
the current key in `$sessionKey`, send a single action from the project root.

```powershell
$sessionKey | & .\target\x86_64-pc-windows-msvc\release\examples\bridge.exe $serverId fine-down
```

For interactive agents, start **one** hidden process before arming with
`bridge.exe PID --session` and redirected stdin/stdout. Send the fresh key
on its own line after arming. Wait for `ready`, then send a single action per
line. Wait for `submitted` and check the mirrored result before continuing.
The client exits on an error. Send `stop` to exit the client, then use
**Release** or **Ctrl+Alt+Q** to disarm the server. Never reuse the old
session key or automatically replay a command on failure.

Use `fine-` (8 counts) or `coarse-` (40 counts) followed by `left`, `right`,
`up` or `down`, or use `click`. For a single two-axis report use
`move:-20:40` (left 20, down 40). Both signed counts must be within
−80 to 80 and at least one must be nonzero. Counts are relative HID units.
Keep secrets out of command arguments and logs.

Use `swipe:-40:0` to drag left from the current pointer position: it holds the
button, repeats that step eight times, settles and releases as one action.
Each signed count must be within −60 to 60. iOS pointer acceleration decides the
distance, so start small. A swipe that begins on a button or slider acts on it.

`type Hello 123` types up to 200 plain US keyboard characters in a session, and
`enter`, `tab`, `backspace` and `escape` press one key. Tap the text field first.
The client sends about six keys per second and stops at the first failure, so
check the field before typing the rest. The iPhone's keyboard language and
autocorrect can change the text: with a UK layout, `#` arrives as `£`. On the wire this is `key:MODIFIER:USAGE`; the
server accepts text keys, arrows and Shift only, never Command, Control or Option.
Typing needs the iPhone's Bluetooth keyboard connection; without it the session
is released and the mouse stays connected. Never type passwords this way.

The armed background bridge tolerates focus changes. Keep the video visible
so the pointer can be checked. The client checks the local server PID and
reads the key from standard input. Each
connection accepts one message with a fresh millisecond timestamp. Only
one action may be outstanding. The server waits for the Bluetooth worker,
including button-up on a click or swipe, before replying. Requests
older than 400 ms, future or repeated timestamps, and commands accepted
less than 150 ms apart are rejected. Wait for visual feedback before each
new action. A timeout leaves the outcome unknown.

To estimate one correction from the mirror, make a small move on each axis
and measure the signed onscreen changes. Use the same window size and iPhone
pointer settings for the probe and correction. Avoid screen edges and note
that positive coordinates mean right and down.

```powershell
.\target\x86_64-pc-windows-msvc\release\examples\bridge.exe --estimate 40 -30 10 -10 20 -30
```

The six numbers are the remaining horizontal and vertical distances in
pixels, the horizontal and vertical probe counts, and the measured pixel
changes from those probes. This example prints `move:15:-8`. The estimator
prints a suggestion without sending input. Verify the pointer after sending
each correction and before clicking. Recalibrate after resizing the mirror.

### Experimental visual pointer correction

The optional agent module `scripts/pointer.mjs` needs no iMirrorReach rebuild.
It is calibrated for one portrait iPhone 13 and a 387 × 908 pixel iMirrorReach
window including the title bar. Do not resize or cover the video. Start
each aim on a still page with the small pointer faded out. Keep the
floating AssistiveTouch menu closed and the physical mouse idle.

```js
import {pointerController} from './scripts/pointer.mjs';
const controller = pointerController();
const history = await controller.aim([149, 715], controller.observer(capture), move);
```

The host supplies an async capture callback returning a fresh window
image as {width, height, data} with RGBA bytes. Its async move(dx,dy)
callback must submit one relative move on the manually armed session and
fail on missing acknowledgement. The observer waits for delayed video and
accepts a position only when two frames agree. The detector matches the
translucent grey iOS pointer against the background, so it also works on
dark pages. An aim ends within 6 pixels of the target. It allows nine moves
including the first small probe and up to three search moves when the
pointer cannot be seen. To aim again before the pointer fades, pass an
earlier pointer-free image of the same page as
`controller.observer(capture, {base})`.

Inspect the target before any separate click. Never automatically
retry a failed aim. Animated pages, a background of the pointer's own grey,
overlays or a second moving object can prevent detection or give a false
position. Ctrl+Alt+Q
releases Bridge. Run `node --test scripts/pointer.test.mjs` offline.

## Package an already validated portable build

The portable packager preserves the exact EXE and runtime bytes from a named
hardware-tested staging folder. It checks the expected EXE hash, recorded Rust
source hashes, native imports and ZIP CRCs. Use Python 3.12+ and MSVC dumpbin on
the packaging host only. Output must be a new directory under dist; old stages
and checkpoints are never overwritten.

```powershell
python scripts/package-portable.py --validated-stage dist/wda-recovery-20260915 --expected-exe-sha256 4aaffa975e13580c584fa9d1974952367e7a91713ab151fa56cee1b1cd2fc6c3 --output-dir dist/release-0.1.0-preview.1 --dumpbin "C:\path\to\MSVC\bin\Hostx64\x64\dumpbin.exe"
python scripts/package-source.py --runtime dist/release-0.1.0-preview.1/iMirrorReach --go "C:\path\to\pinned-Go\bin\go.exe" --output dist/release-0.1.0-preview.1/iMirrorReach-v0.1.0-corresponding-source.zip
```

The Go compiler version is pinned by prepare-wda-runtime.ps1. Package source
after committing intended source changes: its inventory is git ls-files, excluding
work, dist, pairing and credentials. Untracked source is deliberately not guessed.
Native source archives and module sources are downloaded and hash/lock checked.
The separate official go-ios MIT EXE still has its disclosed dirty-revision limit.

Extract the final ZIP, verify files.sha256.json and run scripts/verify-package.ps1
with PackageDirectory pointing to the extracted iMirrorReach folder. Use a temporary
LOCALAPPDATA/TEMP and a Windows-only PATH for isolation. A test on a development
host is not a clean-machine test. Keep the GitHub Release as a draft until its
clean-Windows gates have been checked; do not silently label a preview stable.

For the C++ protocol/native tests, install CMake and run:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/native-tests.ps1
```

The C++ tests supplement hardware testing. Any test requiring an actual phone
must explicitly record its setup, revision and result; never replace it with a
mock and call hardware validation complete.

## Engineering diagnostics

Most users should use **Settings → Advanced → Copy Diagnostics**. Developers can
also run the following against a complete app directory:

```powershell
iMirrorReach.exe --version
iMirrorReach.exe --list-devices
iMirrorReach.exe --diagnostics --output host-diagnostics.json
iMirrorReach.exe --ui-icon-benchmark
```

An app-owned UI smoke check is `iMirrorReach.exe --ui-smoke-test`. It does not establish
physical click reliability. Detailed button tracing is opt-in through the
`ui-input-trace` Cargo feature and `--ui-button-trace <path>`; production builds
do not enable that feature by default. Keep private diagnostics out of Git.

Real-device measurement, with the phone unlocked and kept awake:

```powershell
iMirrorReach.exe --benchmark usb --render --seconds 30 --output usb-test.json
```

The benchmark writes JSON and adjacent progress/sample files. Closing its window
cancels the run. A received-frame count, decode duration, GATT completion or
render submission is not an end-to-end physical latency result.

## Full runtime and installer build

Additional development prerequisites: CMake and Python 3.11+. Internet access is
needed the first time the hash-pinned MSYS/native build tools, source archives
and WiX toolset are fetched. They live under ignored `work/`, not in the installed
app. Their versions/hashes are recorded in the lock JSON files under `docs/`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1
```

The script runs checks, builds the private wireless runtime, stages official
Microsoft application-local VC runtime files, collects notices and creates MSI,
Setup EXE, portable ZIP and corresponding-source artifacts under `dist/`.
Those artifact names and staging details are build-script outputs, not evidence
that a public release has been approved. The intended normal download is the
Setup EXE; installer unification/signing/clean-machine gates remain tracked in
[VALIDATION.md](VALIDATION.md).

`-SkipAirPlayBuild` requires an already built compatible private runtime.
`-SkipChecks` is only for local package iteration and does not satisfy release
validation. The current retained runtime may predate later source work; do not
copy an old preview into a new release and call it freshly validated.

Use [LICENSING.md](LICENSING.md) before binary redistribution. The generated
runtime inventory is specific to the staged files; the repository-level
[license index](../THIRD_PARTY_LICENSES.md) is not its replacement.

## Cleanup

Build metadata and native development tools can occupy several GiB. With a
complete staged app under `dist/`, use PowerShell 7:

```powershell
pwsh -File scripts/clean.ps1 -Preview
pwsh -File scripts/clean.ps1
```

The script selects the newest staged app with a matching build manifest, or
accepts `-KeepRelease <directory-under-dist>`. It validates targets, refuses
tracked/in-use/reparse paths, preserves source/vendor/research/Git history and
archives bulky local test evidence with per-file SHA-256 verification before
removal. Small diagnostic JSON/log/script records remain accessible. The next
build regenerates its outputs and may download native build packages again.

Do not delete the native files under `vendor/` or the DLLs beside an app you intend
to run. A clean checkout is source, not a portable application folder.
