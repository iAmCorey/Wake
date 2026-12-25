# wake-wrapped

Your year with coding agents, drawn as one image.

```sh
npx wake-wrapped
```

It reads the sessions your coding agents already keep on this computer (Claude Code, Codex, Cursor and more), draws the year, saves the picture in the current folder and opens it. Takes a few seconds. You don't need [Wake](https://wake.cool) installed.

It also prints a link that starts a post on X. Attach the picture yourself; the link holds one fixed sentence and none of your numbers.

Pick a style:

```sh
npx wake-wrapped --style orbit
```

`sunburst`, `orbit`, `flow` or `heatmap`. The first three need 30 active days.

## Privacy

Nothing is uploaded and nothing is tracked. Its only requests go to [Wake's GitHub releases](https://github.com/iAmCorey/Wake/releases): it asks which release is the newest, then downloads that release's command line tool, which does the reading and drawing, and the hash published with it. A download that doesn't match its hash is not run.

It always draws with the newest Wake, so there is nothing to update. When the newest release can't be reached, it uses the newest one it already has.

The tool is kept for next time in `~/Library/Caches/wake-wrapped` (macOS), `~/.cache/wake-wrapped` (Linux) or `%LOCALAPPDATA%\wake-wrapped` (Windows). Only the newest copy stays.

## Works on

macOS (Apple silicon and Intel), Linux (x64 and arm64) and Windows, with Node.js 18 or newer.

---

Made by [Wake](https://wake.cool): every coding agent session on your computer, in one searchable place.
