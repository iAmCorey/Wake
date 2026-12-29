# Changelog

## [Unreleased]

- Fix: Clean Up no longer refuses Pi sessions written by Pi 0.86 or later, or sessions that were compacted, named or used by an extension
- Fix: Pi sessions show the name given with `/name`, mark where a session was compacted or a branch was summarized, and show the commands you ran with `!`

## [0.11.8] — 2026-12-28

- Fix: Claude Code sessions started from a project all showed as "Local session (from a project)". They now use the title Claude gave them, or the first thing you said, and your messages no longer show the markup around them
- Fix: Messages passed along by a project's coordinator no longer count as prompts you sent

## [0.11.7] — 2026-12-25

- Update: Token figures now count tokens on the day they were spent. "Tokens this week" on the home page includes what older sessions used this week, and Last 7 days in Insights shows Tokens too
- Update: The Models board in Insights credits each model with the tokens spent on it. A session that switched models used to count entirely toward the last one
- New: Your numbers stay when a transcript is gone. When Claude Code deletes an old session, or you delete or hide one in Wake, Insights and the year in review still count its sessions, prompts, tokens and active days. Only the numbers are kept, not the conversation
- Update: The year in review counts tokens in the year they were spent, so a session that runs past New Year is split between the two years
- Update: Insights and the numbers on the home page count archived sessions too
- Update: Last 7 days in Insights shows increases in green and decreases in red
- Update: `npx wake-wrapped` always draws with the newest Wake, so its numbers stay right without updating anything
- Fix: Token counts for some long Codex sessions were too low

## [0.11.6] — 2026-12-25

- Fix: Token counts for Claude Code sessions were too high, because a reply saved as several lines was counted once per line. This also affected Insights and the year in review
- Update: Token counts now include tokens read from cache for every agent, so agents can be compared with each other. Totals for Claude Code, OpenCode, Kilo Code and MiMo Code go up
- Fix: Command output and Codex's own markers no longer count as prompts you sent

## [0.11.5] — 2026-12-24

- Fix: Sessions from recent OpenCode versions show the assistant's replies again, not only what you typed (#97)

## [0.11.4] — 2026-12-23

- New: Wake tells you before Claude Code deletes old sessions. A notice above the session list counts the sessions due in the next 7 days; open it to see which ones, and the one setting that keeps them longer (#80, thanks @yifengingit)

## [0.11.3] — 2026-12-23

- New: Finch sessions are indexed from `~/.finch/pi/sessions`. Wake follows the conversation as it stands now, so answers you regenerated and prompts you edited aren't listed twice, and a session you branched inside Finch is listed under the original. No Open In, since Finch has no command line (#92, thanks @yangmingyuan380)
- Fix: Long Antigravity replies and tool output are no longer cut off: Wake reads the full transcript when Antigravity keeps one (#91, thanks @humgent)
- Fix: The Resume button keeps its rounded corners when you hover over it (#96, thanks @jacobmichels)

## [0.11.2] — 2026-12-23

- New: Kiro CLI 3 and Kiro IDE sessions, with sub-agents listed under the session that started them (#94, thanks @0x1301FDF)
- New: Open In resumes Kiro sessions with `kiro-cli` (#94, thanks @0x1301FDF)
- New: Open In → Rex on macOS (#94, #95, thanks @0x1301FDF)
- New: `npx wake-wrapped` draws your year as an image on a computer without Wake. Nothing to install, nothing uploaded
- New: `wake-cli wrapped` works before Wake has built its index, and `--style` picks Sunburst, Orbit, Flow or Heatmap
- Update: The year in review styles are now called Sunburst, Orbit, Flow and Heatmap
- Fix: Success messages such as "Image copied" now show a check mark on the left instead of a blank space

## [0.11.1] — 2026-12-22

- New: Share on X from the year in review: Wake copies the picture and opens a new post for you to paste it into
- Fix: Messages such as "Image copied" are no longer partly hidden behind an open dialog

## [0.11.0] — 2026-12-21

- New: In December and January, Wake turns your year with AI into an image to share: your tokens, sessions, active days, longest streak, top model and each agent's share. Pick one of three posters drawn from your days (Ring, Wake and Stream) or a card with a heatmap of the year, then copy or save it. Open it from the card on the empty Sessions page or from Insights. It's made on your computer and nothing is uploaded; `wake-cli wrapped` saves the card from the terminal
- New: One filter button on Sessions, Memory and Skills picks a project or an agent, and shows what's selected as a removable tag
- New: "My prompts" in a session shows only what you typed
- New: Tool calls show what each one did: the files it changed, the command it ran, and whether it failed
- New: With no session open, Wake shows this week's sessions, tokens and day streak, and the projects you worked on
- Update: New app icon: a stack of conversations from different agents
- Update: Redesigned main window: a narrow icon rail on the left, search at the top, and a one-line session header with a details panel on the right
- Update: Open In defaults to where the session was started: the desktop app for desktop sessions, your terminal for the rest
- Update: Insights and Clean up follow the new layout

## [0.10.5] — 2026-12-16

- New: Alma chats are indexed from the Alma desktop app (`chat_threads.db`, read-only), showing the version you're looking at after editing or regenerating. Chats you branch off a message are listed under the original, and threads Alma opens for scheduled tasks and background runs are marked as the agent's own. Incognito chats are left out. On macOS, Open In opens the chat in Alma (#93, thanks @Felictycf)
- New: When Alma runs Codex for you, the copies Codex saves are hidden behind the Alma chat instead of being listed twice; they come back if Alma is removed
- New: Droid (Factory) sessions are indexed from `~/.factory/sessions`. Sub-agents, forks and `/btw` side questions are listed under the session they came from, and Open In resumes a session with `droid --resume` (#89, thanks @toddyu)
- Update: Claude Code, Cursor, Antigravity, Qoder, Kimi Code and CodeBuddy sessions show whether you started them from the CLI, the desktop app or the IDE, and Hermes and OpenClaw mark their command-line sessions too
- Fix: On Linux, the copies Wake makes to read other apps' databases are kept in a folder only you can open

## [0.10.4] — 2026-11-25

- New: Qwen Work (千问办公) sessions are indexed from `~/.qwenworkcn/projects`, together with the ones its predecessor QoderWork CN left in `~/.qoderworkcn/projects`; a session that exists in both is listed once. Prompts and titles show what you typed, not the system reminder the app puts in front of it, and the app's background memory-compaction and command-check runs are left out. No Open In, since it has no command line (#81, thanks @245678000000)
- New: Tasks you ran in the Qoder IDE or Qoder CN (`~/.qoder/projects/*/transcript`) are listed under Qoder (formerly Qoder CLI) with their full messages and tool calls (#81, thanks @245678000000)
- New: The transcript shows where system messages such as injected context and hook output were hidden; open the note to read them
- Fix: The `[Request interrupted by user]` line Claude Code writes when you stop it no longer shows as a question you asked or counts in Insights (#81, thanks @245678000000)
- Fix: Questions you sent from the Claude app's Code tab no longer disappear when the app puts a status note in front of them; they show in the transcript, search and Insights again
- Fix: CodeBuddy Code no longer hides a question that arrives with editor context in front of it, and no longer counts teammate reports, hook follow-ups or compaction summaries as your messages (#88, thanks @XYZliang)
- Fix: CodeBuddy Code shows the images you pasted, and sessions where nothing was said are no longer listed (#88, thanks @XYZliang)

## [0.10.3] — 2026-11-24

- New: Doubao Work tasks you run on your computer are indexed from the Doubao desktop app (`Doubao/<profile>/.doubao/agent_mode/workspace/.sessions`, read-only), with every request you made and the agent's tool calls. The organizer and helpers a task hands work to are listed under it, and the tool call that started one opens it. Tasks and helpers that run on Doubao's cloud computer aren't stored on your computer, so they aren't listed. There is no Open In, since Doubao Work has no command line, and deleting a session in Wake only hides it (#86, thanks @WingSky2022)
- New: `wake://session/<key>` links open that session in Wake, so other tools can send you straight to it; add `#<seq>` to jump to a message, and `wake://memory/<key>` opens a memory file. The references Wake's MCP server and `wake-cli` print are these links, so you can click them. A link opened while Wake is running goes to the open window (#82, thanks @suiyun08)
- Fix: Open In → Warp resumes the session in a new Warp window instead of doing nothing (#84, thanks @adnabb)
- Fix: Open In resumes Codex sessions from another Codex folder you added in Session locations (one you start Codex with through `CODEX_HOME`) using that folder, instead of Codex not finding them. Codex Desktop isn't offered for these sessions, since it only opens its own folder (#83, thanks @adnabb)
- Fix: On Windows, Open In no longer breaks on folder names with a curly apostrophe (’) when it opens PowerShell

## [0.10.2] — 2026-10-25

- New: ⌘K / Ctrl+K searches your memory files and skills too, each in its own tab next to sessions; press Tab to switch. The Memory and Skills pages get the same search box in the sidebar

## [0.10.1] — 2026-10-23

- New: MiMo Code sessions are indexed from its local database (`~/.local/share/mimocode/mimocode.db`, read-only) — titles, models, thinking, tool calls and token counts included. Sub-agents are listed under the session that started them, and the tool call that started one opens it. A session you imported into MiMo Code from Claude Code, Codex or OpenCode is listed only once you continue it there, and only the new part is indexed. Open In continues a session with `mimo --session` in its project directory. Not mirrored from remote hosts, since the database also holds MiMo Code's sign-in tokens (#77, thanks @lin-code-world)
- Update: Two-character Chinese, Japanese and Korean words such as 部署 now search fast and rank by relevance, alone or mixed with other words like `部署 docker` (#79, thanks @yifengingit)

## [0.10.0] — 2026-10-23

- New: A Skills page lists the skills your agents have installed, which agents share each one, and where copies of the same skill have drifted apart (#62, thanks @ICEY4040727)

## [0.9.6] — 2026-10-22

- Fix: Claude Code sessions take the title Claude Code gave them instead of their first message (#74, thanks @hoixding)
- Fix: Codex sessions that Codex has compressed show up again, with their titles and archived status (#72, thanks @suiyun08)
- Fix: Sessions recorded by older Codex versions show their messages and titles instead of appearing empty
- Fix: Clean Up no longer refuses Codex and Claude Code sessions written by recent versions
- Fix: Open In → iTerm resumes the session in a new iTerm window instead of failing with an AppleScript error (#73, thanks @quintus-lab)
- Fix: Conversations from the Antigravity CLI show their full messages, not just a summary (#71, thanks @dingtwo)

## [0.9.5] — 2026-10-16

- New: Sessions you start from another session in the Claude desktop app are listed under that session, as they are in the app
- Fix: Claude Code sessions you archive in the Claude desktop app are archived in Wake too
- Fix: Claude Code sessions left as "New session" take the name you gave them in the Claude desktop app, or else their first message

## [0.9.4] — 2026-10-15

- Fix: Refresh picks up sessions you deleted in OpenCode while it was still running, instead of listing them until Wake restarts (#70, thanks @lin-code-world)
- Fix: On Windows and Linux, adding a memory location offers a file picker next to the folder picker, so a single file no longer has to be typed in by hand (#68, thanks @lin-code-world)
- New: A memory location can be written as `<project>/CODEBUDDY.md`, like the built-in project files, to read that file or folder in every project (#67, thanks @lin-code-world)
- Fix: Clean Up no longer refuses CodeBuddy and WorkBuddy sessions written by recent versions (#66, thanks @lin-code-world)
- Fix: On Windows, buttons at the top of pages and sessions, such as Back, Refresh and Open In, respond to clicks (#65, thanks @lin-code-world)

## [0.9.3] — 2026-10-13

- New: Sessions you hide in Wake can be brought back: Settings → Data lists them, and Unhide puts each one back with the sessions hidden along with it
- Fix: Confirming that you want to hide or delete a session, or remove a remote host, now offers a Cancel button

## [0.9.2] — 2026-10-12

- New: Subagents started by Claude Code, Cursor, CodeBuddy, WorkBuddy, Qoder and Kimi Code are sessions of their own, listed under the session that started them, so you can search and open them like any other
- New: A tool call that started a subagent has a button that opens the subagent's session, and a subagent's session links back to the one that started it
- New: Grok Bot conversations show up in Wake, read from what the Grok Bot desktop app keeps on this computer — the latest messages of your recent conversations; in group chats each message shows which bot sent it. A conversation the app no longer keeps stays listed with its last message, and deleting one in Wake only hides it, since the conversation itself lives in Grok Bot's cloud
- New: You can have agents use Wake only when you ask, not on their own; "Only when you ask" in the MCP guide shows how (#64, thanks @ItsRyanWu)
- Update: Subagent sessions from OpenCode, Kilo Code, ZCode, Antigravity and OpenClaw are listed under the session that started them. ZCode side chats and workflow steps sit under their task too, and ZCode workflow tasks are listed
- Update: Insights no longer counts subagent sessions, or the prompts in them, as yours; their tokens still count
- Fix: DeepSeek Harness subagent sessions are indexed and listed under the session that started them, titled with their task; a subagent or forked session no longer repeats the conversation it started from, and its tokens are its own. Existing indexes are re-read once after upgrading (#63, thanks @ztcngadget888)
- Fix: ZCode forks no longer repeat the task they were forked from, and their tokens are their own; side chats are titled with their first question instead of "Selection side chat"
- Fix: Claude Code workflow steps no longer show up as separate sessions while they run and vanish on the next refresh
- Fix: The Settings sidebar lines up with the main window's: its title sits under the window buttons, and its icons and labels start where the main sidebar's do. The refresh status at the bottom of the main sidebar lines up with the icons above it too, and the Agents and Projects headers are spaced like All Sessions and Starred above them

## [0.9.1] — 2026-10-10

- New: Codex gets the Wake plugin too: one command adds it to the Codex CLI and the Codex app, and every new Codex session then starts knowing where your agents left off in the project, with Wake's MCP tools to read earlier sessions. Settings → Connect shows it in place of the Codex hooks setup; if you added that hook to ~/.codex/config.toml, remove it so new sessions don't get the context twice
- Update: The Claude Code plugin's install command in Settings → Connect downloads only the plugin, not all of Wake's source

## [0.9.0] — 2026-10-10

- New: New Claude Code and Codex sessions can start knowing where your agents left off in the project — the latest sessions from Claude Code, Codex, Cursor and the rest, each with its last question and reply. For Claude Code, install the Wake plugin with one command (it adds Wake's MCP tools too); Codex gets it through Codex hooks. Both are in Settings → Connect
- Update: Wake's search index stays compact: a refresh no longer rewrites conversations that haven't changed, and the index is compacted after refreshes, so searches are faster and it takes far less disk space (one index went from 661 MB to about 160 MB)
- Update: Copy buttons in Settings → Connect are icons now; hover one to see what it copies
- Fix: Claude Code sessions branched from an earlier conversation no longer repeat that conversation: the copied part is folded away, the branch is listed under the session it came from, and its title, token count and start time come from what was said after the branch. When the original is deleted, in Wake or by Claude Code's own cleanup, its branches stay and show the whole conversation. Existing indexes are re-read once after upgrading
- Fix: Search results show the text around each match, with every search term highlighted, instead of a dozen characters
- Fix: A session you delete in Wake shows up again when you put its file back from the Trash; sessions that live in an agent's own database are now hidden from Wake instead of claiming to go to the Trash
- Fix: A failed search, star or pin change, or a list that stops loading now says so instead of failing silently
- Fix: The notices Claude Code adds when a background task or sub-agent finishes are no longer shown or counted as prompts you typed
- Fix: Looking up a project's sessions from a folder that has no history of its own no longer returns sessions started in your home folder or at the filesystem root

## [0.8.8] — 2026-10-09

- Fix: Grok Build sessions closed before the first message no longer show up as empty Untitled sessions (#55, thanks @yangmingyuan380)
- Fix: Open In offers Codex Desktop when the app is installed as Codex.app (#55, thanks @yangmingyuan380)

## [0.8.7] — 2026-10-09

- New: Kilo Code sessions are indexed — from the database the VS Code extension, the `kilo` CLI and the JetBrains plugin share (`~/.local/share/kilo/kilo.db`, read-only), and from the legacy extension's task folders in VS Code and other VS Code-based editors. Titles, models, thinking, tool calls and token counts included; legacy sub-tasks are listed under the task that started them, and a legacy task the new extension has imported is listed once. Open In continues a session with `kilo --session` in its project directory (legacy tasks have no Open In). On remote hosts only the legacy tasks are mirrored, since `kilo.db` also holds Kilo's credentials (#59, thanks @ICEY4040727)
- New: Enlarge the whole interface to 110%, 125% or 150% with ⌘+ / ⌘− / ⌘0 (Ctrl on Linux and Windows), the new View menu, or the new Settings → Appearance page, which also takes over the light / dark choice from General; the level is remembered (#51, thanks @kyomind)
- New: Antigravity conversations are read in full from the plain-text transcripts recent versions of the desktop app and the IDE save — messages, thinking, tool calls with their output, the model and pasted images — and conversations from the IDE carry an IDE badge. Conversations without a transcript are still listed from Antigravity's index, as before. The agent is now called Antigravity instead of Antigravity CLI (#52, thanks @iroha3)
- Fix: OpenCode sessions show the slash command that started a sub-agent instead of an empty message, and on Windows they are grouped under the same project as other agents' sessions
- Fix: Kimi Code sessions are listed on Windows, and sessions from the Kimi Code desktop app show the assistant's replies and thinking instead of only your prompts (#61, thanks @noohpyt)
- Fix: Kimi Code CLI sessions show the assistant's replies, thinking and tool calls too, and background-task notifications and other system messages no longer appear as things you typed
- Fix: Forked Kimi Code sessions are listed under the session they came from without repeating its history, archived Kimi sessions are marked archived, renaming or archiving a session in Kimi shows up in Wake right away, sessions imported from the old kimi-cli are listed, and `KIMI_CODE_HOME` is respected
- Fix: On Windows, Cursor and Gemini CLI sessions update live again, and Claude Code sub-agent transcripts no longer flash up as empty sessions
- Fix: A session file that can't be read (on a disconnected drive, for example) no longer stalls a refresh; Wake keeps what it already had and tries again next time. One agent whose data can't be read also no longer stops the others from refreshing

## [0.8.6] — 2026-10-01

- Fix: Remote sync on Windows now accepts local cache paths with drive letters, avoiding the "source and destination cannot both be remote" error before any files transfer (#56, thanks @zhyg).

## [0.8.5] — 2026-09-27

- Fix: Devin CLI sessions stored under `%APPDATA%\devin` are now discovered automatically on Windows (#53, thanks @yougeqiu).
- Fix: Closing the main window on Linux requests application shutdown, with a timeout fallback if shutdown stalls. Settings windows close independently, and pending window geometry is saved before quitting (#54, thanks @bet4it).

## [0.8.4] — 2026-09-25

- Fix: Remote sync skips Unix sockets and FIFOs in agent directories, preventing long cache paths from causing `mkstempsock: Invalid argument` and a persistent Sync failed status on macOS (#47).
- Fix: Open In validates session IDs before opening terminals or desktop apps and before copying SSH commands, preventing IDs from being interpreted as CLI options. Windows Command Prompt also rejects inputs it cannot safely quote before launching or copying a fallback command (#49, #50).

## [0.8.3] — 2026-09-25

- Fix: DeepSeek Harness sessions from dsh 0.1.6 and later are indexed again, and sessions dsh has upgraded to its newer log format show their latest conversation instead of an outdated copy (#45, thanks @z1HwanG)

## [0.8.2] — 2026-09-25

- New: Craft Agents sessions are indexed from its workspaces — titles, models, tool calls and token counts, with archived sessions, sub-tasks and branches, whether the session ran on a Claude connection or on ChatGPT, Copilot or Google. The copy that a Claude connection also leaves in Claude Code's history is hidden while the Craft session exists, so each conversation is listed once. Workspaces kept outside `~/.craft-agent/workspaces` can be added in Settings → Session locations. Read-only, and no Open In (#44, thanks @qiajue)
- New: Devin CLI sessions are indexed from its local database — titles, models, thinking, tool calls and token counts included; when a reply was retried or edited, only the version the conversation kept is shown, and Devin's hidden helper sessions are left out. Open In resumes a session with `devin --resume` in its project directory (#46, thanks @BUKOWSKIREAL for the report and the implementation in #48)
- Update: Cursor sessions now show the model they used, and their token usage where Cursor recorded it — sessions from late 2025 to early 2026; newer Cursor versions no longer keep token counts on disk. Existing indexes are re-read once after upgrading

## [0.8.1] — 2026-09-23

- New: `wake-cli refresh` updates an existing index from the terminal, so a scheduled task (launchd, systemd timer) keeps search and session lists fresh while Wake is closed; it steps aside while Wake has its window open, and Wake waits for a running refresh before opening the index (#43, thanks @aka-kika)

## [0.8.0] — 2026-09-22

- New: Memory page — the notes coding agents keep for themselves (Claude Code's auto-memory, Codex's memories and per-session summaries, ZCode's project memory) and the instruction files you write for them (CLAUDE.md, AGENTS.md, GEMINI.md, `.cursor/rules`, `.kiro/steering`, `copilot-instructions.md`, global and per project) in one read-only place, searchable, filtered by agent, project or user memory
- New: Settings → Memory locations shows every source the Memory page reads, with a switch per source, your own folders or files, and Restore defaults
- New: `wake_list_memories` and `wake-cli memories` list those files for other agents; `wake_get_session` reads one by its `wake://memory/…` reference and `wake_search` also surfaces memory files that mention the query
- New: Insights ends with an "Agents asking Wake" board — how often each agent used Wake's MCP tools or `wake-cli` in the last 7 days, switchable between All / MCP / CLI
- New: Copy Handoff in the session detail's more menu — a ready-to-paste note with the session id and both ways to read it (MCP and `wake-cli`), for handing a conversation to another agent
- Update: docs/cli.md shows a Claude Code SessionStart hook that puts the project's recent sessions into context at startup
- Update: the sidebar switches between Sessions, Memory, Insights and Clean Up from an icon strip at the bottom; Refresh moved into each page header, and on the Memory page it re-reads only the memory locations
- Update: sidebar polish — a spinner and progress bar while a refresh runs, collapse arrows in front of the Agents and Projects headers, and one consistent gap between icons and labels throughout the app
- Fix: a search term of one or two characters no longer crashes Wake when a matching message contains characters such as Ω, İ or K before the match
- Update: Codex sub-agents started with `spawn_agent` are indexed again, nested under the session that spawned them and titled with their task name; the parent conversation Codex copies into each one is folded away so it is indexed once, and the guardian auto-review, `/review`, compaction and memory-consolidation threads stay excluded. In the MCP tools and `wake-cli`, a session now names its parent and lists its child sessions (#42, thanks @ShadowySpirits). Existing indexes are re-read once after upgrading
- New: ZCode (Z.ai's GLM-5.3 desktop harness) sessions are indexed from its local database — titles, models, tool calls and token counts included; forks and side chats are listed, sub-agent runs and conversations imported from Claude Code are left out. Read-only, and no Open In: the app has no command line to resume from

## [0.7.0] — 2026-09-16

- New: session cleanup from the sidebar — filter by date, agent or project, sort by size, and preview before moving session files to the system trash. Includes cleanup history.
- New: Copy Session Path in the session detail toolbar copies the source file path directly, with inline confirmation. Database-backed sessions copy the shared database path; remote sessions copy the local mirror path, as indicated in the tooltip (#33, thanks @ItsRyanWu)
- Fix: Pi and Oh My Pi token usage now adds up each assistant call instead of keeping only the last one, including calls with no visible reply. The shared OpenClaw reader also adds up the calls in its active transcript. Existing indexes are recalculated once after upgrading (#34, thanks @AwadYoo for the report and proposed fix in #35)
- Fix: Cursor transcript sessions preserve spaces in project paths, using workspace metadata and filesystem matching. Git roots no longer override subdirectory workspaces, and later metadata updates refresh project grouping even when the transcript is unchanged (#38, based on #39 by @YTwsy)

## [0.6.7] — 2026-09-15

- New: Cursor's IDE chats — the Chat / Composer panel — are indexed from Cursor's own database next to the CLI transcripts, so chats Wake never showed before are listed and searchable like any other session; a chat that also has a full transcript keeps being read from the transcript, so it stays under the right project. Older chats that Cursor stored without a workspace show under Unknown project (#32, thanks @junqingyongyuanbusi)

## [0.6.6] — 2026-09-15

- Fix: Codex's background threads — the guardian auto-review, `/review`, compaction, memory consolidation and spawned sub-agents — no longer show up as sessions; they were listed as `Untitled` or as a copy of their parent, and reached search, project counts and the MCP tools too. Existing indexes drop them on the next scan

## [0.6.5] — 2026-09-14

- New: `wake_get_session` and `wake-cli show` can read a subagent transcript — the main transcript now lists their ids; pass one as `subagent` / `--subagent`, or `*` to list them all
- Update: search favours recently active sessions a little — an equally good match from last week now outranks one from last year, in ⌘K / Ctrl+K, `wake_search` and `wake-cli search`
- Update: search now matches session titles too, in ⌘K / Ctrl+K, `wake_search` and `wake-cli search` — title hits come first and open the session at its start
- Fix: "Copy SSH command" for a remote session now starts a login shell on the remote, so agents installed with nvm or another version manager are found
- Fix: ⌘K / Ctrl+K results show the `@host` badge for sessions mirrored from a remote host
- Fix: Insights no longer counts a session twice when it is mirrored from more than one host
- Fix: Settings → Data includes the remote mirrors in the storage size
- Fix: an agent's own Wake lookups (the `wake_*` tools, `wake-cli` commands) no longer show up as search hits in its session; existing indexes are re-derived once on the first launch after upgrading

## [0.6.4] — 2026-09-14

- New: CodeBuddy and WorkBuddy support — sessions from Tencent's CodeBuddy Code CLI and the WorkBuddy desktop agent now show up alongside every other agent, with search and the transcript view, plus one-click resume for CodeBuddy
- Update: `wake-cli index` shows its progress in the terminal while it scans; when piped or run by an agent it stays quiet until the summary

## [0.6.3] — 2026-09-13

- New: `wake-cli index` builds Wake's index from the terminal, so an agent that finds Wake installed but never launched can get itself working instead of stopping to ask you — it only ever builds a missing index, never touches one the app is already keeping current

## [0.6.2] — 2026-09-12

- Fix: On macOS, conversation file links open in Finder instead of showing an application error. Directories open directly, files are selected, and unavailable or remote paths show an in-app notice (#28, #29).
- Fix: Bare relative file links with line numbers, such as `main.rs:11`, resolve against the session project and respect remote-session restrictions.

## [0.6.1] — 2026-09-11

- New: Settings → Connect now covers all three ways in — the MCP server, the `wake-cli` command line and the Wake skill each get their own block, with the path to copy, the command that puts `wake-cli` on your PATH (where one applies — not on Windows, and not when an installer already put it there), and the one-liner that installs the skill; the MCP and command-line blocks link straight to their reference docs
- Fix: Settings → Connect is fully translated — the per-client hints and the Copy buttons were showing English next to Chinese headings, and a Copy button flipped back to English after confirming

## [0.6.0] — 2026-09-11

- New: `wake-cli` — search your session history, list what you worked on in a project and read a transcript straight from the terminal, so any agent that can run a shell command gets the same answers a connected MCP client does; run `wake-cli setup` for the path and how to point an agent at it (see docs/cli.md)
- New: a Wake skill, so agents reach for your session history on their own — `npx skills add iAmCorey/Wake` teaches Claude Code, Codex and anything else that reads skills when to look back at earlier conversations, decisions and errors instead of guessing from git

## [0.5.2] — 2026-09-10

- New: Wake speaks your language — Simplified Chinese included, and the UI follows your system language on first launch; pick a fixed language under Settings → General
- New: adding a language takes one JSON file — drop it in Wake's config folder to use it right away, or send it as a pull request; anything left untranslated stays English (see crates/wake/locales/README.md)

## [0.5.1] — 2026-09-08

- Update: the MCP tools now tell agents when to use Wake — earlier conversations, decisions, where work stopped, "have we seen this error" — so a fresh session reaches for session history instead of answering from git log
- Fix: Copy buttons on Settings → Connect confirm inline with a brief "Copied" instead of a notification that could stay on screen

## [0.5.0] — 2026-09-08

- New: Connect your coding agents to Wake over MCP — the bundled read-only `wake-mcp` server lets Claude Code, Codex, Cursor and any other MCP client search your session history, list recent sessions per project and read transcripts page by page
- New: Settings → Connect shows the server path and one-click copy of the Claude Code / Codex / Cursor setup, with Show to peek at each snippet; `wake-mcp setup` prints the same from a terminal
- New: a guide and full reference for the MCP server at docs/mcp.md — how to connect, what to ask, every tool and parameter, troubleshooting

## [0.4.3] — 2026-09-03

- New: Insights shows a "Last 7 days" row — sessions, prompts and active days with the change against the previous 7 days
- New: Insights "Over time" chart — prompts per week for the past year stacked by agent in brand colors, aligned with the activity heatmap

## [0.4.2] — 2026-09-03

- Fix: the Hermes Agent icon is readable in dark mode instead of showing as a white blob

## [0.4.1] — 2026-09-03

- New: Hermes Agent sessions — Wake reads `~/.hermes/state.db` (and every `profiles/*/state.db`), including tool calls, reasoning and the channel a session came from; `HERMES_HOME` is respected
- New: OpenClaw sessions — both the current per-agent SQLite store and legacy `sessions/*.jsonl` transcripts are scanned, showing only the active branch of each conversation; `OPENCLAW_STATE_DIR` is respected
- Update: remote hosts mirror Hermes session databases and OpenClaw legacy transcripts too — OpenClaw's SQLite store stays on the remote machine because it also holds credentials

## [0.4.0] — 2026-09-03

- New: remote hosts — mirror agent sessions from other machines over SSH into the index. Add a host in Settings → Remote hosts (an alias from `~/.ssh/config` or `user@host`); sessions sync on launch, refresh, and Sync now, then browse and search them alongside local ones with an `@host` badge
- New: remote sessions offer "Copy SSH command" — a ready-to-paste `ssh -t` command that resumes the session in its original project directory on the remote machine
- Update: remote mirroring is strictly read-only — only session data is synced (never credentials), nothing on the remote host is ever written, and remote sessions can't be deleted from Wake
- Fix: the blue focus outline on text fields is no longer clipped inside dialogs and settings pages
- Credits: remote sessions over SSH were requested in [issue #21](https://github.com/iAmCorey/Wake/issues/21). Thanks to [@megrxu](https://github.com/megrxu) for the proposal and workflow sketch

## [0.3.6] — 2026-09-02

- New: standard macOS Edit and Window menus, so Cut, Copy and Paste work inside system dialogs and Hide, Minimize, Zoom and Full Screen shortcuts do what they should
- New: Window → Main Window brings the main window back when only Settings is left open
- Fix: Close Window in the File menu and ⌘W reliably close the window
- Fix: About, Settings and Check for Updates stay usable in the menu bar after the main window is closed
- Fix: new sessions no longer go missing until the next refresh when the system drops file change notifications
- Fix: the Settings window now opens on the same screen as the Wake window instead of always on the primary display
- New: Wake remembers which screen its window was on, its position and size, and whether it was maximized or full screen, and opens it there next time, including after a restart or a Dock reopen
- Fix: your own messages in the conversation view no longer collapse into a one-character-wide column
- Fix: the close button in the Add location and Edit location dialogs is visible again
- Fix: clicking outside the Add / Edit location dialog or the search palette closes it again
- New: Export as Markdown and Save image ask where to save the file and start from the folder you used last time

## [0.3.5] — 2026-09-02

- New: Open in now offers Claude Desktop for Claude Code sessions and Codex Desktop for Codex sessions, jumping straight to that session in the desktop app
- New: Open in remembers your last choice per agent and keeps it across restarts
- Fix: opening a session in Claude Desktop no longer creates a duplicate copy when the conversation already lives there
- Update: Codex Desktop now shows the Codex brand icon in Open in instead of the ChatGPT app icon

## [0.3.4] — 2026-09-01

- New: inline images from every readable agent transcript format now appear with compact thumbnails, full-window zoom, copy, and collision-safe save-to-Downloads actions; unsupported image formats can still be saved in their original bytes
- Performance and privacy: image bytes are decoded only when a transcript is opened, each image is capped at 12 MiB with a 64 MiB transcript budget, remote URLs and transcript-supplied local paths are never dereferenced, and background indexing keeps lightweight `[image]` placeholders instead of base64 payloads
- Fix: global search now closes reliably when clicking outside its panel while remaining open when switching to another application
- Credits: inline-image support was inspired by [PR #14](https://github.com/iAmCorey/Wake/pull/14). Thanks to [@Tespera](https://github.com/Tespera) for investigating the Claude Code and Codex formats; the final implementation generalized that work across all agent sources that expose readable image blocks

## [0.3.3] — 2026-09-01

- New: Grok Build `execute-plan` and subagent sessions now nest under their root parent, with expandable child counts, root-level sidebar totals, source-project recovery for worktrees, flat Starred/search results, and cascading Trash deletion
- Credits: Grok subagent nesting was inspired by [PR #3](https://github.com/iAmCorey/Wake/pull/3). Thanks to [@syanbo](https://github.com/syanbo) for mapping Grok's parent metadata and worktree behavior; the final implementation was independently rebuilt on the current codebase

## [0.3.2] — 2026-09-01

- Fix: in a Codex branch or subagent thread, the parent conversation's transcript is injected as a `user` message — its assistant replies were being shown as if you had typed them, and were indexed for search. They are now treated as injected context, like the other `<environment_context>`-style blocks
- Update: sessions sorted by newest creation or update time are grouped into Pinned, Today, Yesterday, Earlier this week, and month sections
- Fix: the session list now loads additional pages near the bottom instead of stopping after the first batch, and search hits beyond that batch are loaded and selected correctly
- Fix: long mixed-language titles now end with a Unicode-width-aware ellipsis in the session list while wrapping in full in the detail header
- Update: the project badge in session detail opens its folder, while empty, `HEAD`, and detached branch labels stay hidden
- Fix: session detail now shows the concrete missing-adapter or transcript parsing error instead of a blank reader, with an action to reveal the source file
- Update: conversation Markdown now has clearer h1–h4 hierarchy and framed code blocks with language labels, copy actions, and immediate light/dark syntax colors
- Update: conversation text has roomier line spacing and window-level selection, including Shift extension across messages and edge auto-scroll while dragging a selection
- Update: the destructive session action in the detail overflow menu now uses the danger color for both its trash icon and label
- Fix: Codex code-review results now render as a readable review with findings, locations, and confidence instead of exposing the structured JSON payload
- Update: Thinking attached to assistant replies is now a collapsible panel with a one-line summary and full expanded content, independently of tool-call expansion
- Update: tool calls now use expandable cards with Unicode-width-aware summaries, complete available inputs, successful and failed outputs, and full-content copy actions beyond the 600-character preview
- Update: Insights uses 28px overview values, 24px leaderboard rows, 32px section spacing, and one shared 2px radius for chart and heatmap cells
- Credits: Several UI and interaction improvements were inspired by [PR #12](https://github.com/iAmCorey/Wake/pull/12). Thanks to [@Tespera](https://github.com/Tespera) for the thoughtful exploration and contribution; the final implementations were independently rebuilt on the current codebase

## [0.3.1] — 2026-08-30

- Fixed: agent CLI detection now ignores login-shell rc output, including unterminated ANSI title escapes, by parsing only newline-framed Wake probe records
- Fixed: agent CLIs installed while Wake is running are detected on the next resume attempt; successful lookups remain cached while misses are re-probed
- Fixed: resume errors now identify the missing agent CLI and agent instead of appearing to blame the selected terminal app

## [0.3.0] — 2026-08-27

- New: Insights page — a new sidebar entry showing your coding agent activity at a glance: sessions, tokens, prompts, agents, projects, and active days
- New: a GitHub-style heatmap charts your prompts day by day across the past year, with your current streak, longest streak, and busiest day
- New: activity breakdowns by hour, weekday, or month — flip between views with the arrows
- New: Agents, Projects, and Models leaderboards, each switchable between sessions, tokens, and prompts

## [0.2.11] — 2026-08-26

- Update: Update UI
- New: Add Intel Mac support

## [0.2.10] — 2026-08-26

- New: Qoder CLI support — sessions under `~/.qoder/projects` are searchable, branch-aware, and resumable with `qoder --resume`; `QODER_CONFIG_DIR` and custom locations are supported
- New: Settings has a dedicated Updates page that checks the latest GitHub Release on demand and opens the release page when an update is available; the macOS Wake menu can start the same check
- Update: the View Update action now uses a taller primary button so available releases are easier to spot
- Fix: update checks run outside GPUI's async runtime instead of getting stuck at Checking

## [0.2.9] — 2026-08-25

- Update: Session location management now lives in a dedicated Settings window, available from the sidebar gear, the Wake menu, or `⌘,`
- Update: locations are grouped by agent, undetected agents stay collapsed by default, and row actions move into a compact overflow menu
- New: Settings now includes General, Locations, Data, and About pages, with a persistent System / Light / Dark appearance choice
- New: About Wake mirrors the Kooky/Birth information hierarchy with Wake's icon, version, tagline, GitHub link, license, and author credit; the Wake menu opens the same page
- New: the Data page shows Wake's local storage path and size and opens it in the file manager; session refresh remains in the main sidebar
- Update: Settings buttons and the appearance selector now share Wake's compact sizing, corner radius, and quiet secondary treatment
- Fix: location scans continue to reach their terminal state when the main window closes while Settings remains open

## [0.2.8] — 2026-08-25

- New: every Session location has its own on/off switch — disabled paths stop scanning and disappear from browse/search results without losing their configuration
- Update: Remove is reserved for custom locations; built-in locations can be disabled and re-enabled in place
- Fix: disabled locations remain part of duplicate-path validation, and Restore defaults updates immediately as switches change

## [0.2.7] — 2026-08-25

- New: experimental Windows support — browse, search and resume sessions on Windows desktops; build from source with `scripts/make-windows.ps1`, or grab a prebuilt zip from the manual "Windows artifact" workflow
- New: on Windows, resume opens sessions in Windows Terminal, PowerShell, Windows PowerShell, Command Prompt, Alacritty or WezTerm; deleted sessions go to the Recycle Bin
- New: `WAKE_HOME` environment variable redirects where Wake looks for agent data (portable installs and testing)
- Update: platform-correct wording and paths throughout — File Explorer / Recycle Bin naming, drive-letter paths in Session locations, Wake's index in `%LOCALAPPDATA%\wake` on Windows

## [0.2.6] — 2026-08-25

- Fix: OpenCode 2 next-channel sessions are discovered in `opencode-next.db` and parsed from the real `session` + `session_message` schema, while the original `opencode.db` path remains enabled
- Fix: OpenCode stable and next database paths can be scanned, edited, and removed independently in Session locations

## [0.2.5] — 2026-08-25

- New: experimental Linux support — browse, search and resume sessions on Linux desktops; prebuilt arm64 packages (.deb and tar.gz) attached to the release
- New: on Linux, resume opens sessions in GNOME Terminal, Console, Konsole, Ghostty, kitty, Alacritty, WezTerm, Xfce Terminal or XTerm
- New: keyboard shortcuts follow the platform — ⌘ on macOS, Ctrl on Linux
- Fix: resume failure notices only say "copied to clipboard" when the copy really happened; otherwise the command is shown in the message

## [0.2.4] — 2026-08-24

- New: Session locations is now a full manager — every location, built-in or custom, can be edited, removed, or pointed at a different folder
- New: add custom session folders for any agent, like backups, synced copies, or non-standard installs
- New: Restore defaults brings all locations back to the built-in paths in one click
- Update: location rows open an edit form on click, with an agent picker and a folder browser
- Update: refined spacing, dialog styling and button alignment across the app
- Fix: the delete confirmation now shows real buttons — before, it could only be confirmed with the Enter key
- Fix: a session that exists in two locations no longer flips between copies; the newest copy wins
- Fix: deleted sessions stay deleted even when another location holds a copy of them
- Fix: sessions from a removed location leave the list right away

## [0.2.3] — 2026-08-24

- New: Session locations — a sidebar button listing every folder Wake reads, with per-location session counts; click a row to open it in Finder
- New: custom data locations are respected — `CODEX_HOME` for Codex, `XDG_DATA_HOME` for OpenCode
- Update: the refresh button moved to the sidebar footer
- Update: sidebar counts are now badges
- Fix: an agent installed while Wake is running now appears after a refresh, no relaunch needed

## [0.2.2] — 2026-08-22

- New: DeepSeek Harness (`dsh`) support — 13 agents total, resumable, with its compressed session logs read transparently
- Update: sidebar agent order
- Update: the Open In button now names the app it will open

## [0.2.1] — 2026-08-20

- Fix: resuming OpenCode sessions in your terminal now works (broken in the 0.2.0 build)

## [0.2.0] — 2026-08-20

- New: 5 new supported agents — Pi, Oh My Pi, Grok Build, Kimi Code, Antigravity CLI (12 total), all resumable from the terminal
- New: OpenCode 2 (beta) support, with an `opencode2` badge and correct resume
- New: session detail shows the session file path — click to reveal in Finder
- New: Kiro sessions show the model used
- Fix: sidebar agent list keeps a fixed order, no more reshuffling on refresh
- Fix: "Reveal in Finder" for database-backed agents (Copilot, OpenCode, Antigravity)
- Update: README supported-agents table now lists data source, model and via per agent

## [0.1.0] — 2026-08-18

- Initial release: browse and search local sessions from 7 coding agents (Claude Code, Codex, Copilot CLI, Cursor, OpenCode, Kiro, Gemini CLI)
- Full-text search with jump-to-message
- Session detail with tool calls, thinking and markdown rendering
- Resume sessions in your terminal; star, pin, export, delete to Trash
- Live updates and light & dark themes
