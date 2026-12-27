# Yetack (Yet another agents cockpit)

Orchestrator to control multiple agents over multiple machines and accounts.

![The app with the agents grouped by project, then by machine in each project. The agents run Claude Code, Codex and opencode, each with its logo. The middle shows one agent's conversation with a reply under way that quotes three passages, each with its comment beside the text. The right column shows the agent's tasks and subagents, and a terminal under the chat shows the agent's tests passing](docs/images/main.png)

Features:

- Multiple machines (local & remotes)
- Claude Code and Codex agents side by side
- Multiple accounts
- Multiple apps on one daemon
- Persistent sessions via daemons
- Daemons installed and updated from the app
- Steering, questions, plans, approvals, MCPs, notifications
- CPU & GPU local voice dictation
- Scheduled tasks
- Terminal, file explorer, find, diffs
- Projects organization
- Intuitive quotes & replies
- Messages timeline
- Usage, context and machine load at a glance
- Subagent views

## Quick look

| ![The agents grouped by machine: one agent asks three questions, the machine's load is open under the header with each agent's cores and memory, the file view shows the changelog that the agent edited, and the files pane lists the agent's folder](docs/images/machines.png) | ![The Machines page beside a chat: this computer and two servers, then a cloud source that lists four machines, three connected and one stopped, whose agents also show in the sidebar](docs/images/machine_list.png) | ![A task that runs every day in an existing agent: the list of scheduled tasks is open, the chat shows the agent's answers to two runs of the task, and the task's page is open beside the chat](docs/images/tasks.png) |
| --- | --- | --- |

## Install

Each machine that runs agents needs [Claude Code](https://claude.com/claude-code) or [Codex](https://github.com/openai/codex) installed.

Download the app from the [releases page](https://github.com/Henauxg/yetack/releases):

| Your computer | File |
| --- | --- |
| Ubuntu 24.04 or newer, Debian 13 | `yetack_<version>_amd64.deb`: `sudo apt install ./yetack_<version>_amd64.deb` |
| Fedora, openSUSE | `yetack-<version>-1.x86_64.rpm`: `sudo dnf install` or `sudo zypper install` |
| Any other Linux x86_64 | `yetack-desktop-<version>-x86_64-linux.tar.gz`: see [docs/install.md](docs/install.md#any-other-linux) |
| Windows 10 or 11 | `yetack-desktop-<version>-windows-x64.zip`: unzip it and run `yetack-desktop.exe` |
| NixOS, or Linux with Nix | See [docs/install.md](docs/install.md#with-nix) |
| macOS (untested), or Linux on ARM | Build the app: [docs/install-from-source.md](docs/install-from-source.md) |

The app signals each new release. The Windows app updates itself, and the other installs show the steps to update.

## First start

The app asks where local agents run:

- **In this app**: agents stop when the app closes, and resume when it opens again.
- **In a background service** (Linux only): agents keep running after the app closes.

You can change it later in Settings › Local.

## Codex

Install Codex, then open **Profiles** at the bottom left and click **Add a profile**.
Pick Codex, and give the folder `~/.codex` to use the sign-in you already have, or leave it empty for a new one.
**Sign in with a code** signs a new profile in from any browser.
An agent runs in the program of the profile you pick for it.

## Other programs

Yetack also runs programs that speak the [Agent Client Protocol](https://agentclientprotocol.com), such as opencode, Qwen Code and goose.
Install the program, add a profile and pick it from the list. **Another program** takes any other command.
The program keeps its own models, modes and settings, and shows them in the composer's menus.
You can resume its past conversations and fork one in its folder, when the program has a way to.

## A model on your own machine

Yetack can start your local model server, such as llama.cpp, when an agent needs it, and stop it when no agent uses it.

1. Open **Profiles** and click **Add a model server**. Give the command that starts it and the address that answers once the model is ready, such as `http://127.0.0.1:8080/health`.
2. Pick the server in a profile. Yetack then starts it for the first message.
3. Tell the program where the model is, in its own settings. For Claude Code, set `ANTHROPIC_BASE_URL` under `env` in the `settings.json` of the profile's folder.

A Claude Code profile with a model server sends a made-up token there, so your Claude login stays on your machine.

## Add a server

A server needs Linux on x86_64 or ARM, SSH access with a key, and Claude Code or Codex installed.

1. In the app, open **Machines** at the bottom left, and click **Add a server**.
2. Type the **SSH host**, as you type it after `ssh`, and leave **Path of yetack on the server** empty.
3. The app finds `yetack` on the server, or offers to install it.
4. The app then says what is left to do on the server, such as turning linger on so the agents keep running after you log out.

When `claude` must run inside the project's environment, such as a Nix dev shell loaded by direnv, fill in **Claude command** in the same form: for example, `direnv exec . claude`. See [docs/servers.md](docs/servers.md#how-the-daemon-runs-claude-code).

You can also list your servers in the app's config file: see [docs/servers.md](docs/servers.md#in-the-config-file).

When a daemon is older than the app, its row in the sidebar offers **Update**. [docs/servers.md](docs/servers.md) has the details, and the steps without the app.

## How it works

The daemon runs the official `claude` program without its terminal interface: the daemon writes JSON messages to the program's standard input and reads JSON messages from its standard output. Claude Code runs unmodified and signs in with your own account. The app never sees your credentials.
Codex runs the same way, through its `codex app-server`, and the other programs through the Agent Client Protocol.

The app reaches a server with your SSH key, and the daemon opens no network port.

## Help and contributing

When something goes wrong, see [docs/troubleshooting.md](docs/troubleshooting.md). To build Yetack or work on it, read [docs/development.md](docs/development.md). [CONTRIBUTING.md](CONTRIBUTING.md) says how contributions are licensed.

## License

Yetack is under the [Mozilla Public License 2.0](LICENSE).
