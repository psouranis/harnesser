# Boxes

```sh
harn launch lean --box fix-login            # in a Git repository
harn launch lean ./api --box fix-login -- --continue
```

A box confines one agent to one Git worktree. The first launch creates the
worktree and a branch with the box's name; later launches reopen it. One
profile can run in several boxes at once, but each box runs one agent.

Boxes need Linux, `bwrap` (package `bubblewrap`) and `pasta` (package
`passt`). Nothing runs as root. If something a box needs is missing the launch
fails: it never falls back to an open one.

## What the agent gets

| | Inside the box |
|---|---|
| The worktree | writable |
| The repository's Git data | read-only: `git diff` works, `git commit` does not |
| Home folder | private and empty, kept between launches of the same box |
| Toolchains in your home (`~/.cargo/bin`, `~/.bun`, `~/.pyenv`, ...) | read-only |
| The profile, OpenCode's logins, and key files the config names with `{file:...}` | read-only |
| `/usr`, `/etc`, `/opt` | read-only |
| Everything else: other repositories, SSH keys, Docker, desktop session | absent |
| Environment variables | only the harmless ones (`PATH`, `TERM`, `LANG`, ...) |
| Services on your `127.0.0.1` | only the ports in the config's URLs, such as a local model server's |
| Internet and local network | open |
| Memory and processes | half of the RAM and 4096 tasks, with a systemd user session |

The agent edits and you commit. When it exits, harn prints the command that
shows the diff.

## What a box does not protect from

- **Leaks over the network.** The agent can read the logins it needs and reach
  the internet, so instructions hidden in a web page or a repository can still
  make it send them, or the code, somewhere.
- **Services on your network.** Other machines are reachable, and so is
  anything this machine offers on all its addresses, such as published Docker
  ports.
- **Credentials in the repository.** A token in a remote's URL in
  `.git/config` is readable.
- **Running its code yourself.** Tests, builds, editors and `make` run what the
  agent wrote, outside the box. Read the diff first.
- **Git repositories the agent makes in the worktree.** Git runs commands named
  in a repository's config, and many shell prompts call Git. When the agent
  exits, harn lists such repositories; check or delete them before you go there.
  Until then, do not open a shell in the worktree. If your repository has
  submodules, `git status` at the top looks into them too.
- **Kernel bugs.** The box shares your kernel. Use a virtual machine for code
  you expect to be hostile.

## Limitations

- Only the OpenCode harness.
- MCP servers that need files from your home folder, other than the toolchains
  above, do not start, so OpenCode reports them as failed.
- Everything after `--` goes to OpenCode, so `--box` must come before it.
- Sessions stay in the box's own home, so `harn usage` and the board do not
  count them yet.

## Files

```
~/.local/state/harnesser/worktrees/<repository>/<box>/   the worktree
~/.local/state/harnesser/boxes/<repository>/<box>/       private home and config
```

`HARNESSER_STATE_DIR` moves both, `HARNESSER_WORKTREES_DIR` only the worktrees.
To remove a box, commit or discard its changes first, then:

```sh
git worktree remove <worktree>      # refuses while there are changes
git branch -d fix-login             # refuses while it is not merged
rm -r ~/.local/state/harnesser/boxes/<repository>/fix-login
```
