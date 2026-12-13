# Contributing to Cruxy

Thanks for wanting to help! Bug reports, ideas, fixes, Cruxy plugins and pull requests are all
welcome. This page explains what Cruxy cares about and what a change needs before it's
merged.

Please follow the [code of conduct](CODE_OF_CONDUCT.md). Security problems go through the
private form in [SECURITY.md](SECURITY.md), never into a public issue.

## Ways to help

- **Report a bug** with the [bug report form](https://github.com/saifothelegend/Cruxy/issues/new?template=bug_report.yml).
  The log file it asks for helps the most.
- **Point out a difference from Discord.** Anything that looks or behaves differently from
  Discord's web client is a bug too. A screenshot of both side by side is the best report.
- **Ask for a feature** with the [feature request form](https://github.com/saifothelegend/Cruxy/issues/new?template=feature_request.yml).
  Search the open issues first: a 👍 on an existing one helps more than a new one.
- **Fix something.** Issues labelled
  [good first issue](https://github.com/saifothelegend/Cruxy/labels/good%20first%20issue) and
  [help wanted](https://github.com/saifothelegend/Cruxy/labels/help%20wanted) are a good start.
- **Port a Vencord plugin** to [Cruxy](#plugins-plugins).

For anything big, such as a new feature, a new dependency or a change across many files, open an
issue first, so nobody spends a weekend on something that can't be merged.

## Getting set up

The README's [Build from source](README.md#%EF%B8%8F-build-from-source) has the tools and
commands for Windows. The short version:

```sh
cargo run -- --demo        # simulated servers and messages, no account needed
cargo test --workspace     # the unit tests
cargo clippy --workspace   # lints
```

Use demo mode for UI work: it needs no account and comes with servers, channels, messages and
embeds to try things on. Debug builds also turn on the developer switches (`CRUXY_DEV_*`, `CRUXY_DUMP_*`).

Build failing? Check the tools in the README's [Build from source](README.md#%EF%B8%8F-build-from-source) section.

Every pull request is built and tested on Windows by GitHub Actions
([windows.yml](.github/workflows/windows.yml)). A first pull request from a new contributor waits
until the maintainer approves its run.

## What Cruxy cares about

**1. Light and fast.** Using less RAM and CPU than the official app is the whole point. Avoid
needless allocations, clones, polling and work done every frame that could be done once. If a
change could cost memory or CPU, measure before and after (Settings → Performance → Process
Viewer, or Task Manager) and put the numbers in the pull request.

**2. Looks and works like Discord.** Sizes, colours, icons, strings and behaviour are taken from
Discord's web client and rebuilt natively with egui. The interface is never a web page: the only
embedded browser is Discord's own login page (and its captcha), and it closes as soon as you're
in. For a UI change, attach screenshots of Cruxy and of Discord's web client side by side.
Don't copy Discord's code; reimplement what it does.

**3. Private.** No telemetry, analytics or crash uploads. The token goes to discord.com only, and
never into logs, the cache or error messages. If a change contacts a new host, say why in the pull
request and add it to "Everything Cruxy connects to" in the README.

**4. Blends in with the web client.** Discord flags clients that stand out, so requests should
match what the web client sends: the same endpoints, headers, payloads and pacing (see
`crates/discord/src/ratelimit.rs`). No automation, no self-bot features, no bulk actions. Test
changes with demo mode or ordinary use, never with loops or scripts against a real account:
Discord suspends accounts for that kind of traffic.

**5. Accessible.** New screens and settings should respect zoom, chat text size, High Contrast,
Reduced Motion and saturation. See [ACCESSIBILITY.md](ACCESSIBILITY.md).

**6. Clean code for strangers.** Match the style of the code around your change. Leave no dead
code, commented-out blocks, debug output, experiments or personal paths behind. Comments explain
*why*, not what. Logic that can be tested, such as parsing, markdown and permissions, gets a test.

## Wording

- Cruxy's own text calls it "Cruxy", never "we", "our" or "I". That covers the interface,
  docs, comments and release notes: "Cruxy couldn't load this channel", not "We couldn't…".
- Text that exists in Discord uses Discord's exact wording. Cruxy's own text is short and
  plain.
- British spelling, as in the rest of Cruxy: colour, licence, favourite.

## Cruxy plugins

The plugins already there are the best guide to the plugin API. A plugin lives in
`crates/plugins/src/plugins/` and is registered in `plugins::builtin()`.

- Plugins start switched off (`default_enabled: false`). Anything that relaxes a safety prompt,
  like AlwaysTrust, must stay off by default.
- A port keeps the Vencord plugin's name and, where they make sense, its settings, and sets
  `vencord_equivalent`.
- Credit yourself in `authors`, after "Cruxy".
- Plugins don't send requests the web client wouldn't send. Opening a page in the user's browser
  (like Translate does) is fine.
- Add the plugin to the Cruxy table in the README.

## Pull requests

- One topic per pull request. Small ones are reviewed faster.
- Keep **Allow edits by maintainers** ticked: small fixes can then go straight onto your branch
  instead of another round of review.
- Pull requests are squash-merged, so the title becomes the commit message. Describe the change
  plainly, for example "MemberCount and PlatformIndicators Cruxy plugins".
- Leave the version number and release notes alone; they change when a release is made.
- A new dependency needs a reason: download size and build time matter. Its licence must allow
  use in Cruxy, and code adapted from other projects is credited in
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Licence

Cruxy is released under the [PolyForm Noncommercial License 1.0.0](LICENSE) (the voice crate
under MIT OR Apache-2.0, see its [NOTICE](crates/voice/NOTICE.md)). By opening a pull request you
agree that your contribution is released under the same licence as the code it changes.
