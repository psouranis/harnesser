# Boxes

```sh
harn launch lean --box fix-login            # in a Git repository
harn launch lean ./api --box fix-login -- --continue
harn launch lean --box fix-login --allow rust,github.com

harn box                                    # every box, and what changed in it
harn box diff fix-login                     # review, new files included
harn box run fix-login -- make test         # run what the agent wrote, inside
harn box rm fix-login                       # clean up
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
| Toolchains in your home (`~/.cargo/bin`, `~/.bun/bin`, `~/.pyenv`, ...) | read-only |
| The profile | read-only, without its model keys |
| Other files the config names with `{file:...}`, such as an MCP server's key | read-only; harn lists them at launch |
| `/usr`, `/etc`, `/opt` | read-only |
| Everything else: other repositories, SSH keys, Docker, desktop session | absent |
| Environment variables | only the harmless ones (`PATH`, `TERM`, `LANG`, ...) |
| Your models | through harn, which adds the key |
| Internet | only the sites you allow, over HTTPS |
| Services on your `127.0.0.1` | only the ports in the config's URLs, such as a local MCP server's |
| Local network, Tailscale, everything else on this machine | absent |
| Memory and processes | half of the RAM and 4096 tasks, with a systemd user session |

## Reviewing

The agent edits and you commit.

- `harn box diff <name>` shows everything that differs from the last commit. A
  plain `git diff` leaves out new files. Files that `.gitignore` covers are not
  shown, so look at changes to that file too. Git's own options go after `--`,
  such as `-- --stat`.
- `harn box run <name> -- <command>` runs a command in the box, with the same
  limits as the agent and without your models. Use it for tests and builds:
  outside the box they would run the agent's code with all your access.
- `harn box rm <name>` removes the worktree and the box's home. It refuses while
  the agent runs or something is not committed, and keeps the branch. Files that
  `.gitignore` covers are deleted without asking, as `git worktree remove` does.

Run them in the repository, or add its folder after the name.

## Sites

A box reaches no sites until you allow some:

```sh
harn launch lean --box fix-login --allow rust          # a group
harn launch lean --box fix-login --allow github.com    # one exact name
harn launch lean --box fix-login --allow none          # start over
```

The groups are `go`, `node`, `python` and `rust`, each with the sites that
toolchain downloads packages from. `--allow` adds to a list that harn keeps for
the repository, in `~/.local/state/harnesser/allowed-sites.json`, where no
agent can write. When the agent exits, harn names the sites it blocked.

Programs find the way out through `HTTPS_PROXY`, which most tools follow; the
`fetch` built into Node does from version 22.21 and 24 on. Plain HTTP, SSH and
other protocols do not work. OpenCode's own list of models
(`models.opencode.ai`) is always allowed.

## Models

The box gets a key that only works for this launch, and only with harn. harn
swaps in the real one and passes the call on to the provider's address and
nowhere else. That covers:

- OpenCode's own models and OpenCode Go, with an API key or a browser sign-in.
  When a sign-in is about to expire, harn starts OpenCode outside the box for a
  moment, which renews it.
- Every provider with a `baseURL` in the profile's config, such as a local
  model server.

Other providers do not work in a box. Neither do Claude Agent models, which
need your Claude login.

## What a box does not protect from

- **Leaks through what you allow.** The model provider sees the code. A site
  that takes uploads, such as GitHub or a package registry, can be sent it too:
  instructions hidden in a repository can bring their own login for that.
- **Sites that share a server.** harn checks the site a connection asks for,
  but cannot see inside the encryption, where some hosting networks answer for
  any of their customers. Fastly does, and it serves the `rust` and `python`
  sites. An attacker who plans for that has a way out once you allow them.
- **Other keys in the profile.** An MCP server's key, whether in a file or
  written out in the config, is readable. From a model provider's settings harn
  takes out `apiKey`, `authToken`, `accessToken`, headers and `{file:...}`; a
  key written out under another name stays readable.
- **Use of your models.** The agent can spend your quota while it runs.
- **Credentials in the repository.** A token in a remote's URL in
  `.git/config` is readable.
- **Running its code yourself.** Tests, builds, editors and `make` run what the
  agent wrote, outside the box. Use `harn box run`, or read the diff first.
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
- `harn usage` and the board count a box's tool calls once its agent exits, not
  while it runs.

## Files

```
~/.local/state/harnesser/worktrees/<repository>/<box>/   the worktree
~/.local/state/harnesser/boxes/<repository>/<box>/       private home and config
~/.local/state/harnesser/box-sessions.db                 tool calls, for the usage counts
```

`HARNESSER_STATE_DIR` moves them all, `HARNESSER_WORKTREES_DIR` only the
worktrees.
