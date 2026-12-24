# Automating Origami

Origami exposes one synchronous HTTP/1.1 control plane per running machine.
The CLI, the built-in MCP server, and native apps all drive the same endpoints
documented at `GET /openapi.json`.

## Background runs and discovery

Start a detached machine with `-d`. Graphics machines default to `--display shm`,
so screenshots, input injection, and `origami attach` work without restarting:

```sh
origami run -m my-o200 -d
origami run -m my-o200 -d --ephemeral
origami ps --json
```

Each detached runner registers a private control socket in your user runtime
directory (`$XDG_RUNTIME_DIR/origami/` on Linux, `$TMPDIR/origami-$UID/` on
macOS, and `%LOCALAPPDATA%\Origami\running\` on Windows). `origami ps` probes
every entry concurrently and removes stale entries left by killed processes. A
runner that does not answer within 5 seconds is listed as `running, not answering`.

Use `--ephemeral` for disposable CI or agent runs. Ephemeral sessions store
state, logs, and copy-on-write overlays outside the machine directory and delete
them on exit. On Linux they are kept in `ephemeral/` under
`$XDG_CACHE_HOME/origami` (usually `~/.cache/origami`), or under
`$ORIGAMI_CACHE_DIR` when that is set; on macOS and Windows, in `ephemeral/`
under the runtime directory above. `ORIGAMI_EPHEMERAL_DIR` names another
directory.

Commands resolve their target machine strictly from:

1. `-m DIR_OR_ID` (a machine directory, running session id, or unique basename)
2. `machine.toml` in the current directory or an ancestor
3. `ORIGAMI_MACHINE`

They never guess a globally running VM when none of those three are set.

If `ORIGAMI_RUNNER` is set, detached starts run `$ORIGAMI_RUNNER origami serve
...` with `ORIGAMI_MACHINE_DIR`, `ORIGAMI_MACHINE_CPUS`, and
`ORIGAMI_MACHINE_MEMORY_MIB` exported. That lets a short wrapper route runs
through `srun`, `systemd-run`, `numactl`, or a container runtime.

## Console and guest automation

Every node-0 UART declared by the machine preset is brokered independently and
logged under `logs/serial-<uart>.log`.

```sh
origami serial ls -m my-o200
origami serial read -m my-o200 --line ioc3_a
origami serial send -m my-o200 --enter root      # --enter presses Return
origami serial wait -m my-o200 "login:" --timeout-ms 60000
origami logs -m my-o200 -s serial -f
```

`serial wait` takes one or more literal patterns and returns at the first to
appear, naming it. A boot script can wait for a login prompt or a panic:

```sh
origami serial wait -m my-o200 "login:" "PANIC:" --timeout-ms 300000
```

It also returns as soon as the machine ends, or at once if it already has, and
says how (for instance, that the guest powered off). The exit status is 0 for a
match, 3 for a timeout, 4 when the machine ended, 2 for bad usage and 1 for any
other error. A machine started by an earlier origami takes one pattern at a time.

For full OS driving, use `origami guest`:

```sh
origami guest state -m my-o200
origami guest boot -m my-o200 --to shell --user root
origami guest exec -m my-o200 "uname -a"
origami guest cp -m my-o200 ./tool guest:/tmp/tool
origami guest cp -m my-o200 guest:/etc/motd ./motd
origami guest interact -m my-o200 scenario.toml
```

`guest boot` handles firmware prompts (`L1>`, `>>`, `Shell>`, `POD>`, `sash:`),
console logins, and graphical logins (`--to desktop`). `guest exec` normalizes a
POSIX `/bin/sh` session and returns stdout and the guest exit code. Both
commands respect the console input lease. Pass `--take-lease` to break an
existing interactive lease.

`guest cp` tries NFS shares and SSH first, then falls back to virtual tape,
CD-ROM, or serial transfers with POSIX CRC-32 (`cksum`) checks.

## Screenshots, VNC, and input

Headless `--display shm` runs expose frame capture, pixel checks, stability
waits, and paced HID input:

```sh
origami screen shot -m my-o200 -o shot.png --max-width 1280
origami screen pixel -m my-o200 100 100
origami screen wait -m my-o200 --quiet-ms 500
origami input type -m my-o200 "ls -la"
origami input key -m my-o200 enter
origami input key -m my-o200 ctrl+c
origami input click -m my-o200 320 240
origami input click -m my-o200 320 240 --hold-ms 1500
origami input move -m my-o200 --relative -40 10
origami input button -m my-o200 down
origami input move -m my-o200 400 300
origami input button -m my-o200 up
origami vnc -m my-o200 --listen 127.0.0.1:5900
origami attach -m my-o200
```

`input move --relative` sends mouse motion as given, for guests or screens
where Origami cannot place the cursor. The guest's pointer acceleration
applies to it. A button stays down after `input button down` until `input
button up`, or a `click` or `drag` with the same button.

`origami attach` opens the machine in the desktop app. Choose Keep running
when you close it. Disconnecting a VNC client also leaves the guest running.

## Offline disk inspection

Inspect raw, `.chd`, and `.qcow2` images (including compressed clusters and
backing chains) without booting a VM:

```sh
origami disk info my-o200
origami disk ls my-o200 /etc
origami disk cat my-o200 /etc/hosts
origami disk get my-o200 /unix ./unix
```

For an IRIX disk, `disk info` also gives the login screen it will show:
`clogin`, `plain xdm` when the desktop is not fully installed, `none` when X is
not installed or `windowsystem` is off, or `unknown` when it cannot tell.

## Built-in MCP server

`origami mcp` runs a synchronous JSON-RPC 2.0 MCP server over stdio. It exposes
seven domain-grouped tools:

| Tool | Actions |
| --- | --- |
| `origami_machine` | `ps`, `info`, `create`, `clone`, `start`, `stop`, `reset`, `pause`, `resume`, `drive_load`, `drive_eject`, `share` |
| `origami_console` | `list`, `read`, `send`, `wait`, `logs` |
| `origami_guest` | `state`, `boot`, `exec`, `cp` |
| `origami_screen` | `shot`, `pixel`, `wait` |
| `origami_input` | `steps` array (`move`, `click`, `drag`, `key`, `type`, `wait_ms`, `wait_quiet`) |
| `origami_debug` | `status`, `pause`, `resume`, `regs`, `mem`, `tlb`, `jit`, `hang`, `sym`, `crash`, `raw`, `gdb` |
| `origami_disk` | `info`, `ls`, `read` |

`origami_console` tracks a per-session byte cursor for each `(machine, line)`
pair, so repeated `read` and `wait` calls continue from where the previous call
stopped unless `since` is passed. `origami_debug` `gdb` opens the GDB stub if
needed and returns the `target` line, with the `set` commands gdb needs first
unless `elf` is given. `origami_screen` `shot` returns an inline PNG
image block scaled down to `max_width: 1280` by default.

Configure an MCP client to spawn the binary directly:

```json
{
  "mcpServers": {
    "origami": {
      "command": "origami",
      "args": ["mcp"]
    }
  }
}
```

`origami mcp` starts without locating QEMU, so `origami_machine` `ps`,
`origami_disk`, and `origami_debug` `sym` work even when no emulator runtime is
installed.
