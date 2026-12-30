# Servers

The app installs and updates a server's daemon by itself: see "Add a server" in the [README](../README.md). This page has the details, and the same steps without the app.

## What a server needs

Linux on x86_64 or ARM (aarch64), SSH access with a key, and Claude Code installed. For another CPU, build the daemon as [install-from-source.md](./install-from-source.md) says.

## In the config file

The app keeps its servers in its config file: `~/.config/yetack/config.toml` (`$XDG_CONFIG_HOME/yetack/config.toml`), or `%APPDATA%\yetack\config.toml` on Windows. The Machines page writes them there, and you can write them yourself, one `[[machines]]` table per server:

```toml
[[machines]]
name = "devbox"                                  # what the sidebar calls it
host = "devbox"                                  # as you type it after `ssh`
remote_command = "/home/you/.local/bin/yetack"   # the daemon's absolute path on the server
```

The daemon must already be installed there. The app reads the file when it starts. A config file that is a symbolic link, as from home-manager or a dotfiles repository, stays one when the app saves it, and a read-only one, such as a link into the Nix store, is never written.

## How the daemon runs Claude Code

By default, the daemon runs `claude` from its `PATH`, in the agent's folder. When `claude` must run inside the project's environment, give the server a **Claude command**: in the Machines page, in the form of **Add a server**, or with **Edit the server** in the **⋯** menu of the server's own page, which its row opens.

For example, `direnv exec . claude` runs `claude` with the agent's folder's direnv environment, such as a Nix dev shell and a token from a secrets file. The daemon runs the command's first word, here `direnv`, with the other words and then `claude`'s own arguments: `direnv exec . claude --output-format stream-json …`. It runs it in the agent's folder, so `.` is that folder.

- The daemon splits the command into words as a shell does: quotes and backslashes keep a word whole (`"/opt/my tools/wrap" claude`). It runs no shell, so `$VAR`, `~`, `*`, `|` and `&&` stay plain text. On a Windows daemon, quote a path with backslashes in single quotes.
- A change applies to the next `claude` the daemon starts: running agents keep theirs until they restart. It also applies to `claude mcp remove` and to the sign-in command the Profiles page shows.
- The daemon keeps the command in its state folder, not in the app's config file, so every app that connects to it shows the same one. An empty field gives the default back.
- Keep secrets out of the command, such as `env ANTHROPIC_API_KEY=… claude`: other users of the server can read a program's arguments while it runs. Load the secret from a file instead, as an `.envrc` can.
- The program runs before `claude`, so Claude Code's sandbox does not cover it. A wrapper that reads the agent's folder runs what the agent wrote there: with `nix develop -c claude`, an agent that edits `flake.nix` chooses what the next start runs. direnv runs a changed `.envrc` only after you allow it again.
- A daemon older than the command answers that it needs an update.

## Machines from a command

Some machines come and go: a cloud's workspaces, one per task, or a team's list of test machines. A machine source is a command, run on your computer, that prints those machines. The app runs it every minute, adds the machines it lists, and removes the ones it no longer lists, with what the app kept for them. In the Machines page, **Add a source** opens its form, whose **Test** runs the command once and shows what it found.

The command prints a JSON array of objects. Only `name` is needed:

```json
[{"name": "a1b2c", "state": "running"}, {"name": "d3e4f", "host": "d3e4f.example.com", "state": "stopped"}]
```

- `host` is what the app gives `ssh`. Without one, the source's SSH host template gives it, where `{name}` becomes the machine's name.
- `state` says whether the machine runs. The app reaches a machine whose state is `running`, or that has no state. It shows any other state and does not try the machine, which could wake a stopped cloud machine.
- A machine whose name another machine already has takes the source's name too: `a1b2c (Cloud)`.

When a run fails, the page shows why and the command's own output, and the machines of the last list that worked stay. A source's machine with no `yetack` gets one as "Add a server" installs it: at once with **Install yetack: Automatically**, or from the machine's **Install** button.

For example, with [Coder](https://coder.com) workspaces reached as `coder.<workspace>`, as `coder config-ssh` or a `Host coder.*` entry in your SSH config makes them:

```toml
[[machine_sources]]
name = "Coder"
list = "coder list -o json | jq -c '[.[] | {name, state: .latest_build.status}]'"
host = "coder.{name}"                                     # the SSH host of a machine
start = "coder start --yes {name}"                        # optional: a Start button on a stopped machine
stop = "coder stop --yes {name}"                          # optional: a Stop link on a running machine
install = "auto"                                          # or "ask", the default
update = "auto"                                           # or "ask", the default: an Update button
claude_command = "direnv exec . claude"                   # optional: how the daemons run claude
default_folder = "/home/you/work/app"                     # optional: where a new agent starts
ssh_environment = { CODER_SSH_DISABLE_AUTOSTART = "true" } # optional: added to each ssh's environment
```

`ssh_environment` reaches the `ProxyCommand` of your SSH config: there, it keeps `coder ssh` from starting a workspace you stopped when the app tries it again. `stop` gives a running machine a **Stop** beside its state in the Machines page. Stopping a machine ends its agents and their scheduled jobs: with an agent busy, or while the app is not connected to see them, the app asks first, and can wait until the agents are idle, as before an update. When the command fails, the app shows its output. `claude_command` is set on each machine's daemon when the app connects, as the Claude command of "Add a server" is. `default_folder` is where the new agent page starts on a machine of the source that has had no agent yet: a new workspace's checkout, for example. Once the machine has a recent folder, the page starts there, as for any machine.

## Servers without systemd

On a server without systemd, such as Gentoo with OpenRC, the app's install starts the daemon on its own, apart from your SSH session, so it keeps running after you log out. Nothing starts it again after the server restarts: the app shows the line it can add to your crontab for that, and adds it only when you click **Add it to my crontab**.

## Keep the agents running after you log out

Without linger, systemd stops your services when your last session on the server ends, and the agents stop with the services. Turn it on once, on the server:

```sh
loginctl enable-linger "$USER"
```

On some servers, this command needs `sudo`. After an install, the app checks linger and says when it is off.

## Disconnect a server

When a server does not answer, the app keeps trying to reach it. **Disconnect** stops that, for example for a server you will not use for a while. The app does not try the server again until you press **Connect**, even after a restart of the app. Its agents keep running there, and the server keeps its settings in the app. Each app has its own choice: the phone still reaches a server that you disconnected on the desktop.

On the desktop:

- **Disconnect** is on the line of a server that does not answer, in the sidebar. It is also in the ⋯ menu of the server's own page, which its row in the Machines page opens. A machine from a command has no such menu, so you can disconnect it only from its line.
- **Connect** is on the server's row in the Machines page and in the same ⋯ menu. It is also over the chat of an agent of that server, and in the header of the server's panel when the sidebar groups the agents by machine.

On the phone, both are on the server's card in the Machines screen.

Just after you disconnect a server, a note offers **Undo**, which connects it again.

You can also hide the lines of the machines in the desktop's sidebar without disconnecting any. When the sidebar groups the agents by machine, fold the machine's panel. Otherwise, click the row above the lines, at the top of the sidebar. The row then sums them up, as in "1 not connected, 1 to update", and stays folded until you click it again.

## Updating the daemon

The app and the daemon must speak the same protocol. If the protocols differ, the machine's line in the sidebar says "Runs an older version", unless you folded it. The machine's row in the Machines page says "Older version".

For a server, the app's "Update" button sends the app's own daemon to the server, checks it there, then restarts the daemon. The server needs no Rust and no checkout of this repository. The update runs beside the window, and the sidebar shows its progress under the server.

The button replaces only a daemon in `~/.local/share/yetack/bin` or `~/.local/bin`. A daemon from Nix or from a package is updated by its package manager, and the app gives the steps. The app sends the daemon for the server's CPU, x86_64 or ARM: from its own files, or downloaded from the release when the app is that release's build. Otherwise, such as for an app built from source without that daemon, or a server with another CPU, the daemon is built on the server. That server needs Rust and a checkout of this repository, as [development.md](./development.md) says.

For the background service on this computer, the Machines page offers **Update**, which restarts the service with the app's own version.

Before an update, the app names the agents a restart would interrupt, and can wait until they are idle.

A machine source with `update = "auto"` (**Update yetack: Automatically** in its form) updates the daemons of its machines by itself. On a machine the app reaches, it waits until the agents are idle, then updates. On a machine whose daemon refuses the app for an older protocol, the app sees no agent: the update starts, and the script refuses it while an agent is busy. The app replaces a given daemon version at most once while it runs. After a failure, you start the next update from the machine's line.

Claude Code updates apart from Yetack. The page of a machine, which its row in the Machines page opens, shows the version of Claude Code there. **Update** runs `claude update` on the machine. Agents that already run keep the old version: **Restart … idle** starts the idle ones again on the new version, on the same conversation. When something else installs Claude Code there, such as Homebrew or Nix, update it that way: the page then shows what `claude update` answered.

## Install by hand

From the [releases page](https://github.com/Henauxg/yetack/releases), download `yetack-<version>-x86_64-linux` (`yetack-<version>-aarch64-linux` for an ARM server) and `yetack.service`. On Ubuntu and Debian, the `.deb` also put the daemon at `/usr/bin/yetack`.

1. On your computer, copy the two files to the server. Replace `devbox` with the server's name in your SSH config:

   ```sh
   ssh devbox 'mkdir -p ~/.local/bin ~/.config/systemd/user'
   scp yetack-<version>-x86_64-linux devbox:.local/bin/yetack
   scp yetack.service devbox:.config/systemd/user/
   ssh devbox 'chmod +x ~/.local/bin/yetack'
   ```

2. On the server, start the daemon as a service:

   ```sh
   systemctl --user daemon-reload
   systemctl --user enable --now yetack
   systemctl --user status yetack
   ```

   Then turn linger on, as [Keep the agents running after you log out](#keep-the-agents-running-after-you-log-out) says.

3. In the app, open **Machines** at the bottom left, and add the server:
   - **SSH host**: `devbox`, as you type it after `ssh`.
   - **Path of yetack on the server**: `/home/<you>/.local/bin/yetack`.

## Update by hand

Copy the new daemon over the old one, then restart the service. The restart stops the agents, and the daemon resumes the agents when the daemon starts again. Restart while the agents are idle:

```sh
scp yetack-<version>-x86_64-linux devbox:.local/bin/yetack.new
ssh devbox 'chmod +x ~/.local/bin/yetack.new && mv ~/.local/bin/yetack.new ~/.local/bin/yetack && systemctl --user restart yetack'
```
