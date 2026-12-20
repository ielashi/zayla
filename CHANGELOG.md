# Changelog

Notable changes to Zayla, newest first. Versions follow
[Semantic Versioning](https://semver.org), and each one is published as a
Docker image at `ghcr.io/ielashi/zayla`.

## [Unreleased]

### Changed

- **Signing in with a passkey requires user verification**: a PIN, a
  fingerprint or Face ID. Sign-in used to ask for it as preferred, though it
  was already checked; every passkey that signs in today already verifies.

## [0.4.0] - 2026-12-20

### Upgrading

- **Connected apps need `ZAYLA_URL`.** Set it to the address you open Zayla at,
  as passkeys already require. Without it, Settings explains that connected apps
  are unavailable.
- **claude.ai and the Claude apps need Zayla reachable from the internet over
  HTTPS**, because they connect from Anthropic's cloud. Agents on your own
  network, such as Claude Code, don't.
- **HTML, SVG and XML files are refused on Import**, from the web and from
  `zayla import`. Ones already in a Library are downloaded instead of opened.
  HEIC, TIFF and other image types that browsers don't show safely now download
  from Open original instead of opening in place.
- **Going back to an older version:** older versions drop the `connections:`
  field from the user file the next time they write it, so every connected app
  has to be approved again. They also drop a Document's `owner:` date the next
  time they write that Document.

### Added

- Connect an AI agent to your Library over MCP: claude.ai, the Claude apps,
  Claude Code, or any other MCP client. Add the address Settings shows
  (`ZAYLA_URL/mcp`) as a connector, sign in to Zayla, and approve the agent on a
  page that names it and says what it will be able to read. See "Connecting an
  agent" in the README.
- A connected agent can search your Library with Zayla's own search, open a
  Document's details, Transcription and Original, list Documents by date, and
  look up Persons and Organizations as your Merges leave them, with Me marked. It
  can't add, change or delete anything.
- Settings has a Connected apps tab. It shows the address to give an agent, with
  a Copy button, and each app you approved, with when it was last used. Remove
  cuts an app off at once.
- Connected apps stay connected across restarts and upgrades. Only a hash of
  each app's refresh token is kept in the user file, so a copy of the Library
  folder can't be used to read it.
- Set a Document's date yourself when the model got it wrong or found none. Use
  Edit next to Date under Details. Processing the Document again keeps the date
  you set, and Use the model's date goes back to what the model read.

### Fixed

- A date such as 4 March no longer shows as 3 March in time zones behind UTC.

### Security

- An HTML, SVG or XML file in the Library could run as you, with your session,
  when you opened it. Zayla now refuses these files on Import. Every Original
  that isn't a PDF, JPEG, PNG, GIF or WebP is downloaded instead of opened, under
  a sandboxing security policy.

## [0.3.0] - 2026-11-01

### Upgrading

- **Zero retention is on for existing OpenRouter users.** Documents now go only
  to hosts that keep nothing once they have answered. A saved model that no such
  host offers stops reading until you pick another model or turn Zero retention
  off in Settings.
- **OpenRouter now needs a key to save.** To remove a key, use Clear provider.
- **Reference details are gone.** The rows they filled under Details no longer
  appear. The values are still in the Transcription, so search still finds them.
  An existing `document.yaml` still loads, and loses its `ref:` block the next
  time that Document is written.
- **Going back to an older version:** once a Provider is saved again, the user
  file gains `kind` and `zero_retention`, which older versions don't read.

### Added

- Provider is now either OpenRouter or Custom. OpenRouter comes with Zero
  retention, on by default, which you can turn off in Settings and in Setup.
- Process a Document, or process it again, from its detail panel. Reprocessing
  asks first and names the model being replaced and the one replacing it.
- A recommended model, `google/gemini-3.6-flash`, is filled in for OpenRouter in
  Setup and Settings. A saved model always wins.
- The Model field has its own list, with typing to narrow and arrow keys.

### Changed

- List models offers only OpenRouter models that can read Documents, which takes
  the list from 452 models to 110, or 73 with Zero retention on. Custom listings
  are unfiltered.
- Languages are a list you add to, remove from and reorder, instead of four fixed
  slots. A gap or a language picked twice can no longer happen.
- The interface uses plain words instead of Zayla's internal terms, for example
  Languages for Reading languages, and Separate for Unmerge.
- The interface has a tighter set of sizes, radii and icons, with Add as the one
  filled accent.
- The page's security policy no longer allows inline styles.

### Fixed

- The person card no longer sticks to the top of the page while their Documents
  scroll underneath it.
- Processing a Document again no longer erases its Transcription when the model
  returns none. It now counts as a failed attempt, in `zayla enrich` too, and the
  Document keeps its reading.

## [0.2.0] - 2026-10-29

### Changed

- Settings is split into Provider, Reading languages and Sign-in tabs, with one
  Close button in the header that stays in reach.
- The Docker image serves a minified production build, 48 KB instead of 150 KB.

### Security

- Frontend markup is escaped by default, so text a model read out of a Document
  can't run as a script in the page.

## [0.1.0] - 2026-10-29

First release.

### Added

- Install with Docker from a published image for amd64 and arm64, with a
  `compose.yaml` and a guide in the README.

[0.4.0]: https://github.com/ielashi/zayla/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ielashi/zayla/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ielashi/zayla/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ielashi/zayla/releases/tag/v0.1.0
