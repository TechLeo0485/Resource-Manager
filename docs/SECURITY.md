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

## Privileges

| Component | Runs as | Why |
|---|---|---|
| Service | LocalSystem (Phase 8, installed only with explicit approval) | Reads the System log and storage health, and writes `%ProgramData%\CrashLens` |
| Dashboard | Interactive user | Reads the database read-only; sends requests over IPC |
| CLI | Invoking user | Read-only by default |

CrashLens never installs kernel drivers, and never changes BIOS, registry,
driver, power or Windows settings.

## Data directory

`%ProgramData%\CrashLens`. The installer (Phase 8) sets the ACL to:

| Principal | Access |
|---|---|
| SYSTEM | Full control |
| Administrators | Full control |
| Interactive users | Read (database files only; needed for the dashboard) |

Inheritance from `%ProgramData%` is disabled. See the read-only WAL open
question in `ARCHITECTURE.md`.

## IPC (named pipe)

- Name: `\\.\pipe\CrashLens.Service.v1`. Created with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, so another process cannot squat the name.
  Remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`).
- DACL: SYSTEM and Administrators read/write; interactive users read/write
  (needed to send requests). Authorization happens per request.
- **Privileged requests** (`Request::is_privileged`): pause or resume
  monitoring, apply configuration, run analysis. The server checks the
  caller's token (impersonation) for Administrators membership, or another
  configured group, and otherwise returns `AccessDenied`.
- **Validation** (`crashlens-ipc`): the length header is checked before
  reading (≤ 64 KiB); the version is checked before the body; unknown
  fields and types are rejected; field ranges are validated; configuration
  changes go through `Config::validate`.

## Crash dump analysis

- cdb.exe runs only on demand, at below-normal priority, with a timeout,
  and with the dump opened read-only.
- **Symbols:** the default symbol path is a local cache only. The Microsoft
  public symbol server is a network connection: it sends module names and
  build identifiers, though no dump contents. It is off by default and
  needs explicit opt-in in Settings, with this explanation shown.
- Dumps are never copied into the database or anywhere else.

## Reports and redaction

Reports are written locally only. Redaction (on by default for HTML and
text exports) removes or replaces: computer name, user names, paths under
user profiles, disk, board and memory serial numbers, MAC addresses and
volume GUIDs.

## Development practice

- Machine-specific discovery notes go in `local/`, which is gitignored.
- Fixtures are synthetic or scrubbed; real dumps and logs are never
  committed.
- Sensitive values are not printed in development conversations or CI
  logs.
