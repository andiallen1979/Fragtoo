# range: persistent chroot bootstrap tool

Status: **CLI and authenticated loopback MCP server implemented on development; real BHOST mount/chroot smoke test pending.**

`range` is the persistent chroot described in the range section of `PLAN.md`. It is not
a one-shot image builder: it keeps an unpacked root on disk, while each execution gets a
private mount namespace so temporary mounts disappear when the command exits.

## Implemented CLI

Build it from the workspace:

```sh
cargo build --release -p range
```

The default range directory is `/var/lib/ranges`. Use `--base DIR` before the command
for a non-default location.

### Initialize a stage3 range

```sh
sudo range init bootstrap \
  --stage3 /path/to/verified-stage3-amd64-systemd.tar.xz \
  --src /absolute/path/to/Fragtoo \
  --distfiles /var/cache/distfiles \
  --pkgdir /var/cache/binpkgs/fragtoo/bootstrap \
  --platform amd64-glibc-znver5
```

The current init command accepts a local archive path. It requires root, extracts with
GNU tar using numeric ownership and xattrs, copies the BHOST `/etc/resolv.conf` into the
stage3 root, and writes `range.conf`. The source, distfiles and package-output paths must
already exist as directories; all are canonicalized and stored as absolute paths.

**Authenticate the stage3 archive before running init.** This first CLI slice does not
download stage3 archives or verify their upstream signatures/checksums itself.

### List and remove

```sh
sudo range list
sudo range destroy bootstrap
```

Destroy removes only `/var/lib/ranges/bootstrap/root`. It deliberately keeps
`range.conf`, the host source tree, distfiles and package-output directory. Re-initialize
with the same name only after removing or moving the existing range directory yourself;
init never overwrites a range.

### Execute inside the range

```sh
sudo range exec bootstrap --cwd /home/allen/src/Fragtoo --timeout 3600 -- cargo test --workspace --locked
```

Execution requires root, `CAP_SYS_ADMIN` and `CAP_SYS_CHROOT`. The child:

1. creates a new mount namespace and makes mount propagation private;
2. mounts `proc`, `devtmpfs`, `devpts`, and a `noexec,nodev,nosuid` tmpfs on `/tmp`;
3. bind-mounts `SRC`, `DISTFILES`, and `PKGDIR` at the same absolute paths inside the range;
4. chroots, changes to the requested guest working directory and execs the argv directly.

The command environment is cleared and rebuilt with a small PATH, root HOME, C locale and
UTC. It does not invoke a shell unless the caller explicitly asks for one (for example,
`-- bash -lc 'cargo test --workspace'`). stdout and stderr are drained concurrently and
capped at 1 MiB each; timeouts kill the command's process group. The result carries exit
code, timeout state, captured output, truncation flags and duration.

## Authenticated MCP endpoint

The MCP server uses the current stateless Streamable HTTP protocol revision. It supports
`server/discover`, `ping`, `tools/list` and `tools/call`; it does not create protocol
sessions or provide a GET/SSE stream. Every request is a single JSON-RPC 2.0 POST to
`/mcp`, with the required `Accept: application/json, text/event-stream`,
`MCP-Protocol-Version: 2026-07-28`, `Mcp-Method`, and matching request `_meta`.
Tool calls also require `Mcp-Name` to match `params.name`.

Create a random bearer token owned by root and readable only by root:

```sh
sudo install -d -o root -g root -m 0700 /etc/range
sudo sh -c 'umask 077; openssl rand -hex 32 > /etc/range/token'
sudo chown root:root /etc/range/token
sudo chmod 0600 /etc/range/token
```

Start the server:

```sh
sudo range mcp --listen 127.0.0.1:8787 --token-file /etc/range/token
```

The process refuses non-loopback listen addresses, runs as root, and checks the token
file's owner and permissions before binding. Requests must carry
`Authorization: Bearer <token>`. If a request carries an `Origin` header, it must exactly
match one of the configured `--allowed-origin <origin>` values; no wildcard or suffix
matching is used. With no allowlist, requests without Origin are accepted and requests
with Origin are rejected. Add the exact HTTPS origin used by the MCP client where one is
sent, for example:

```sh
sudo range mcp --listen 127.0.0.1:8787 --token-file /etc/range/token \
  --allowed-origin https://your-client-origin.example
```

The service is plain HTTP on loopback; expose it remotely only through a user-controlled
TLS tunnel or reverse proxy. Do not bind it to a LAN/public interface. The endpoint limits
headers to 16 KiB, JSON request bodies to 4 MiB, active clients to 32, and closes each
connection after one request. It rejects chunked request bodies.

### MCP tools

| Tool | Purpose |
|---|---|
| `range_list` | List configured range names, roots, SRC, distfiles, PKGDIR and platform. |
| `range_init` | Create a range from an already-authenticated local stage3 archive and bind paths. |
| `range_exec` | Run an argv command in the named range with optional cwd and timeout. |
| `range_destroy` | Remove only that range's root; keep its config and host directories. |
| `range_read`, `range_write`, `range_edit`, `range_ls` | Read or modify the host SRC tree configured for the named range. |

The SRC tools require a range name to select the correct configured source root. They
accept relative paths only, refuse symlink traversal, limit each text file to 4 MiB, and
write atomically. `range_edit` requires a unique match unless `replace_all=true`.
Parent directories for `range_write` must already exist.

**Trust boundary:** this endpoint is a privileged developer control surface, not a sandbox
for hostile input. `range_exec` runs commands as root inside a chroot; chroot is not a
security boundary against malicious code. Expose it only through a trusted tunnel, keep
the bearer token secret, restrict tool permissions at the MCP client, and do not run
untrusted commands or recipes through `range_exec`.

Not yet implemented: HTTPS stage3 download, `range_init --from <channel|pinned nades>`,
test-bed seeding, graceful shutdown/control socket, and a BHOST mount/chroot smoke test.

## Safety and limitations of this slice

- The stage3 archive is a privileged input. Only initialize from a separately authenticated
  official archive.
- This is a privileged developer chroot, not a security boundary for untrusted users.
  Commands run as root and the configured SRC, DISTFILES and PKGDIR binds are writable by
  design. Do not run untrusted commands in it.
- Mounts are private to the execution namespace; they do not persist on BHOST.
- `destroy` never removes SRC or cache paths.
- The CLI currently supports a local stage3 archive, not an HTTPS URL.
- `range mcp` is implemented as a stateless POST-only Streamable HTTP server on loopback.
  It requires a root-owned token file, validates supplied Origin headers against an explicit
  allowlist, and exposes range lifecycle/exec plus SRC read/write/edit/list tools.
- `range_init` via MCP currently accepts only a local stage3 path; URL download and pinned-
  nade seed initialization are not implemented.
- `range init --from <channel|pinned nades>` for later clean test beds is not implemented.
- No BHOST mount/chroot execution has been performed by GitHub CI. The first operational
  validation must run on the intended Gentoo BHOST with mount namespace and chroot
  capabilities available.

## Yukie's bootstrap order to preserve

The v24 pak-first order remains useful, with one later decision superseding its multi-init
axis: the 2026-12-21 systemd-only ruling. The current sequence after the stage3 range and
one-pak engineering smoke test is:

1. establish the complete pak set first: every package in the planned roster, all planned
   stage/variant packages, all `@kit` groups, and arena's own pak;
2. rebuild arena from its own pak, replacing the bootstrap binary compiled with the
   Gentoo stage3 toolchain;
3. build the first nade set from those paks for the planned stages. Fragtoo is systemd-only:
   there is no init axis, `INIT` setting, init suffix or per-init manifest/test bed;
4. run the clean start-to-finish reproducibility gate and pin paks, nades and seed;
5. create a fresh clean test range per test run; destroy and reseed a failed test bed rather
   than repairing it in place;
6. seed a fresh chroot from the pinned nades (not stage3) and hand that self-sufficient
   environment to Yukie over the HTTPS MCP bridge.

The one-pak-to-one-nade test remains the engineering smoke test for the builder. It is not
a substitute for assembling the complete pak set before the first release nades are made.
