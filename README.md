# ccyank

Claude Code's TUI hard-wraps and indents its output, so text yanked from it with
Neovim or tmux copy mode contains false newlines. `ccyank` takes such a selection
and returns the text as Claude wrote it, by finding it in the session transcript.

    selection on stdin -> original text on stdout
    exit 1             -> no match, the caller should fall back

It only reads local files and makes no network requests.

## Install

    cargo install --path .

## How it works

Claude's messages are rendered the way the TUI shows them, remembering where in the
source each character came from, and the selection is looked up in that. It looks
in the 3 newest `~/.claude/projects/<cwd slug>/*.jsonl` files (or under
`$CLAUDE_CONFIG_DIR`), newest first.

Only what the TUI itself changes may differ: wraps, indents, bullets, table borders and
hidden markdown markers. Any other difference in punctuation or spacing is no match, so
`rm -rf ./build` never comes back as `rm -rf /build`. A newline in the selection may
also be a long word that was split, but a match that does not need that wins.

Searched: assistant text, the `· summary` lines the TUI shows between tool calls,
and tool call inputs.

## Limits

- Run it from the directory Claude was started in.
- Matches return the markdown source (`**bold**`), not what is on screen. Markers
  are kept in pairs: `**bold** text` or `bold`, never `bold** text`.
- A selection that starts or ends inside a word is no match.
- Your own prompts and tool output are not searched. Text yanked from them is only
  matched if Claude wrote the same thing.
- The transcript format is internal to Claude Code and may change.

## Editor bindings

The Neovim and tmux bindings live in my [dotfiles](https://github.com/pfnilsson/dotfiles):

- Neovim: [`nvim/lua/fredrik/core/ccyank.lua`](https://github.com/pfnilsson/dotfiles/blob/main/nvim/lua/fredrik/core/ccyank.lua)
  unwraps ordinary yanks in [sidekick.nvim](https://github.com/folke/sidekick.nvim) windows.
- tmux: [`tmux/yank.sh`](https://github.com/pfnilsson/dotfiles/blob/main/tmux/yank.sh), bound to `y` and `Y` in
  [`tmux/tmux.conf`](https://github.com/pfnilsson/dotfiles/blob/main/tmux/tmux.conf), unwraps when the pane runs Claude Code.
