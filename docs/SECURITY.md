# Security and privacy

## Scope of collection

**Collected:** hardware and driver inventory, performance metrics, process
image names with resource use, Windows events from the watch catalog
(`crashlens_core::events`), crash dump metadata and analysis output, and
CrashLens's own logs.

**Never collected:** passwords, credentials, browser history, screenshots,
clipboard, keystrokes, document contents, process command lines, window
titles or any application content.

**Never transmitted:** CrashLens opens no network sockets. There is no
telemetry, no update check, and no cloud or AI service.

**Windows events** (`crates/crashlens-collector/src/eventlog.rs`): only
catalog events are kept. From each, CrashLens keeps the channel, provider,
event ID, record ID, level, time and the data fields; it drops the
computer name, the security user ID, binary data and the rendered
message. In data values, the folder name after `\Users\` becomes
`<user>` (shared folders such as `Public` stay) and account SIDs become
`<sid>`; well-known system SIDs such as `S-1-5-18` stay. Values are cut at
1 KiB, at most 64 fields are kept, and the JSON is at most 8 KiB.

## Privileges

| Component | Runs as | Why |
|---|---|---|
| Service | LocalSystem (Phase 8, installed only with explicit approval) | Reads the System log and storage health, and writes `%ProgramData%\CrashLens` |
| Dashboard | Interactive user | Reads the database read-only; sends requests over IPC |
| CLI | Invoking user | Read-only by default |

CrashLens never installs kernel drivers, and never changes BIOS, registry,
driver, power or Windows settings.

## Data directory

`%ProgramData%\CrashLens`. The installer (`installer/crashlens.iss`) and
`scripts/install-service.ps1` (both written, never
run; the user runs them as administrator) set the same ACL:

| Principal | Access |
|---|---|
| SYSTEM | Full control |
| Administrators | Full control |
| Interactive users (`S-1-5-4`) | Read and execute, whole directory (the dashboard and CLI open the database read-only) |

Inheritance from `%ProgramData%` is disabled. Only the service writes. The
directory holds the database, the emergency log, the saved
`config.toml` and the local symbol cache. See the read-only WAL open
question in `ARCHITECTURE.md`. `scripts/uninstall-service.ps1` keeps this
directory (diagnostic evidence) unless `-RemoveData` is given.

## Hardware access (read-only)

- Registry: `KEY_READ` only (CPU, board, BIOS names; the BootId counter).
  Serial numbers are not read.
- NVMe health: `\\.\PhysicalDriveN` opened with `GENERIC_READ` and
  `IOCTL_STORAGE_QUERY_PROPERTY` (health log page). Nothing is written to
  drives.
- NVML (`nvml.dll`) is loaded only from `System32`
  (`LOAD_LIBRARY_SEARCH_SYSTEM32`), never from the current directory.
- Processes: image name, PID, CPU time, memory and handle counts, opened
  with `PROCESS_QUERY_LIMITED_INFORMATION`. No command lines, window
  titles, modules or memory contents.

## IPC (named pipe)

- Name: `\\.\pipe\CrashLens.Service.v1`. Created with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, so another process cannot squat the name.
  Remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`).
- DACL (SDDL `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)`): SYSTEM and
  Administrators full; interactive users read/write (needed to send
  requests). Authorization happens per request.
- One request per connection; reads and writes time out after 5 s, so a
  stuck client cannot block the server. Waiting for clients uses
  overlapped I/O together with the stop event (no polling).
- **Privileged requests** (`Request::is_privileged`): pause or resume
  monitoring, apply configuration, run analysis. After reading the
  request, the server impersonates the caller and checks the token for
  membership in Administrators (`CheckTokenMembership`; elevated tokens
  only). Otherwise it returns `AccessDenied` and the handler never runs.
- `ApplyConfig` validates the TOML (`Config::from_toml_str`) and writes
  `<data dir>\config.toml` (temporary file, then rename). It takes effect
  at the next service start.
- **Validation** (`crashlens-ipc`): the length header is checked before
  reading (≤ 64 KiB); the version is checked before the body; unknown
  fields and types are rejected; field ranges are validated; configuration
  changes go through `Config::validate`.

Status: the transport and server were written in iteration 11 and are
**not compiled or tested yet**.

## Crash dump analysis

- cdb.exe runs only on demand (`crashlens dumps analyze <file>`), at
  below-normal priority, without a window, with stdin closed, with a
  timeout (default 300 s; the debugger process is killed when it expires),
  and with the dump opened read-only (`-z`). CrashLens never installs cdb.
- Only the bug check code, the faulting module and the failure bucket are
  kept from the debugger output; the rest is discarded.
- **Symbols:** the default symbol path is a local cache
  (`<data dir>\symbols`). The Microsoft public symbol server is a network
  connection: it sends module names and build identifiers, though no dump
  contents. It is off by default and needs explicit opt-in
  (`--allow-symbol-server`, or `dumps.allow_symbol_server = true`). The
  CLI prints a notice when it is on.
- The service only lists dump files (path, size, time); it never opens
  them. Dumps are never copied into the database or anywhere else.

## Reports and redaction

Reports are written locally only. Redaction is on by default for every
export (`crashlens report` unless `--no-redact`; the dashboard always
redacts exports). It replaces the computer name, user name and domain
(from the environment), paths under user profiles, MAC addresses and
GUIDs. Serial numbers are never collected, so they cannot appear. HTML
reports contain no scripts and set a restrictive Content-Security-Policy;
all values are HTML-escaped. The dashboard's on-screen analyzer view is
not redacted, since it shows the user's own machine.

## Development practice

- Machine-specific discovery notes go in `local/`, which is gitignored.
- Fixtures are synthetic or scrubbed; real dumps and logs are never
  committed.
- Sensitive values are not printed in development conversations or CI
  logs.
