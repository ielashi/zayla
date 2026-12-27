# Changelog

Notable changes to Zayla, newest first. Versions follow
[Semantic Versioning](https://semver.org), and each one is published as a
Docker image at `ghcr.io/ielashi/zayla` and, from the Rust rewrite on, as
standalone binaries on GitHub Releases.

## [0.6.0] - 2026-12-27

### Upgrading

- **Your model has to accept images.** PDFs are now sent as images of their
  pages, so a model that reads only text or only PDF files can no longer read
  your Documents. Choose another in Settings if yours is one of those.
- **Nothing is read again on its own.** A Document whose text was never read
  now says so when you open it, and offers to read just that.
- **Only the account that runs Zayla can open `users/` now.** If you back up or
  sync the Library as another account, run that as Zayla's account or as root,
  or it will miss your user file. Everything else in the Library keeps the
  permissions it has.
- **`zayla auth-password` now signs the user out in every browser.** It used to
  leave them signed in.
- **Nobody is signed out by upgrading.** Going back to an older version works
  too, but every browser has to sign in again there.

### Changed

- **A Document is read in two separate steps**, one for its details (title,
  date, sender and so on) and one for its text, each a request of its own to
  the same model. Whatever works is saved: a Document whose text couldn't be
  read still gets its details, and one whose details couldn't be read can
  still be found by its text. Each can be retried without the other, in the
  Document's panel or with `zayla enrich <hash> --only details` or
  `--only text`.
- **An unusable answer is asked for once more**: details that aren't readable
  JSON, or text that came back empty. The cost Zayla reports covers every
  request, retries included.
- **PDFs are sent as page images, never as files.** The details come from the
  first 10 pages. The text comes from all of them, 10 at a time, so a long
  Document no longer has to fit in one answer. A PDF whose pages can't be drawn
  fails and says so, rather than being sent without them.
- **More OpenRouter models to choose from.** Settings now offers every model
  that reads images and answers in text, including those that don't take PDF
  files.
- **Processing a Document again replaces each half on its own.** If only the
  details or only the text can be read this time, the other stays as it was,
  and each records the model that made it. New text that is missing some pages
  never replaces text that is already there.
- **For connected agents**: `get_transcription` gives an empty `text` for a
  Document that was read and has no words, and a null one when its text hasn't
  been read yet. `get_document` says the same in `transcription.empty`.
- The recommended model for OpenRouter is now `google/gemini-3.5-flash-lite`
  instead of `google/gemini-3.6-flash`. In our tests on 50 demo documents it
  read about as well, for roughly a quarter of the cost and in a third of the
  time. A model you have already saved stays as it is; to switch, pick the new
  one in Settings.
- **The pages for approving an app and for a wrong address look like the rest
  of Zayla**, in light and dark.
- **Small tablets and phones held sideways get the phone layout**, up to 900px
  wide, where the header wrapped and a Document's pages were squeezed.

### Removed

- **Zayla no longer reads or shows deadlines.** A model is no longer asked for
  them, and they are gone from a Document's details and from `/api/documents`.
  A summary may still mention an important date. Deadlines already in your
  Library's files stay there, unused: processing a Document again, setting its
  date and `zayla reformat` all keep them.
- **For connected agents**: `get_document` no longer has a `deadlines` field.
  It is left out rather than returned empty, which would read as "nothing is
  due". An agent that relied on it can look for dates in the summary or the
  transcription.

### Fixed

- Setup and the sign-in page scroll when they are taller than the screen. On a
  small phone, or one held sideways, Finish and Skip could not be reached.
- **Arabic and other right-to-left text reads in its own direction**: titles,
  summaries, names and the passages a search finds. Its punctuation no longer
  lands at the wrong end of the line.
- **Searching from Organizations, People or anyone's page shows the Documents
  it finds**, where before nothing on the page changed. Going back returns to
  the page you searched from, and coming back to a search finds it as it was.
- On a narrow phone, every tab in Settings is in sight, "Separate" stays in one
  piece, and the small links and date controls are easier to tap.
- **The names in a document's details are links**, each to the page of the
  person or organization it names.
- **Plainer words**: a document's format and languages are named ("JPEG image",
  "Arabic") and its hash is gone, a provider that can't be reached is reported
  without the raw error, which goes to the server's log, and the browser's tab
  names the page.
- **"Same as…" opens with nobody chosen**, so saving can't merge someone with
  whoever happened to be first in the list.
- **Password sign-in can no longer use up the server's memory.** Zayla checks
  at most two passwords at a time and asks you to try again in a few seconds
  when too many are waiting. After five wrong passwords in a row, each further
  try waits up to two seconds, until the right one is typed. There is no
  lockout, and passkeys and browsers already signed in are unaffected.
- **A very long, narrow PDF page no longer uses up the server's memory.** It is
  drawn whole at a smaller size. Ordinary pages look as they did.
- **Registering apps and starting passkey sign-ins can no longer use up the
  server's memory.** Zayla now limits how large an app's registration may be
  and how many registrations and unfinished sign-ins it remembers. An app that
  isn't connected may have to be added again after a week unused, or sooner if
  very many others register. Apps already connected keep working.
- **On macOS, Zayla no longer stalls when a connection is dropped early.** When
  an app dropped one before Zayla got to it, as some do when connecting to
  `localhost`, everybody else waited a second.

### Security

- **User files are readable by their owner only.** They hold your provider's
  API key, and other accounts on the same machine could usually read them.
  Zayla closes existing ones when the server starts, or a command that changes
  the Library runs. Where it can't, as on some network mounts, it says so and
  starts anyway.
- **Sessions are kept only as hashes**, so a copy of a user file can't be used
  to sign in. Existing sessions are converted at the same time. Copies made
  before the upgrade still hold the old form, which stops working 30 days after
  each sign-in, or sooner if you sign out in that browser.
- **Changing your password signs out your other browsers**, and so does setting
  a first one. The browser you change it in stays signed in. Connected apps
  stay connected: remove those under Connected apps.
- **Settings lists your passkeys**, with when each was added and last used, and
  can remove them. Removing one also signs out your other browsers. The only
  way left to sign in can't be removed.
- **Adding or removing a passkey asks for your current password**, if you have
  one, so a browser left signed in isn't enough.
- **"Sign out other browsers" in Settings** does just that, and leaves your
  password as it is.

## [0.5.0] - 2026-12-20

Zayla's server and `zayla` command are rewritten in Rust
([ADR 0005](docs/adr/0005-the-backend-is-rewritten-in-rust.md)). They do what
they did before, over the same Library: nothing to migrate, nobody to sign in
again, no app to reconnect.

### Upgrading

- **Pull the new image and restart.** `LIBRARY_DIR`, `PORT`, `ZAYLA_URL`, the
  `/data` volume, uid 1000 and the health check are as they were. The image is
  much smaller: it is the `zayla` binary on a distroless base, with no Bun,
  `node_modules`, poppler or shell. `docker exec zayla sh` no longer works;
  `docker exec zayla zayla <command>` does.
- **Then run `zayla reformat` once**, with Zayla stopped. The new version
  writes the Library's YAML files with small differences in formatting
  (quoting, for example), never in meaning, and only when it changes a file.
  `zayla reformat` rewrites every Document's record, `naming.yaml` and every
  user file at once, so those differences land in one change instead of
  trickling in, which matters if you keep the Library in git or diff its
  backups. It prints how many files it rewrote, and names any Document record
  it couldn't read, which it leaves as it is. Running it again rewrites
  nothing. With Compose:

  ```sh
  docker compose stop zayla
  docker compose run --rm zayla zayla reformat
  docker compose start zayla
  ```

- **Rolling back** is running the previous image (`ghcr.io/ielashi/zayla:0.4`)
  on the same Library folder, reformatted or not. Each version reads what the
  other writes; nothing has to be undone.

### Changed

- **Signing in with a passkey requires user verification**: a PIN, a
  fingerprint or Face ID. The browser used to be asked for it as preferred;
  now it is asked for it as required. Zayla already refused a sign-in without
  it, so every passkey that signs in today keeps working.
- **PDFs are drawn with MuPDF**, built into Zayla, instead of poppler, which
  no longer needs installing. New thumbnails and page images may differ a
  little in their pixels; ones already drawn are kept until `derived/` is
  deleted.
- The Docker image is a single, statically linked `zayla` binary on
  distroless, and its health check is `zayla healthcheck`.

### Added

- `zayla reformat` rewrites every Library file the way this version writes it.
- **Standalone binaries** for macOS (Apple silicon) and Linux (amd64 and arm64)
  are attached to each GitHub Release: Zayla without Docker, in one file with
  nothing else to install.
- `zayla healthcheck [<port>]` exits 0 when the server on this machine answers.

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

[0.6.0]: https://github.com/ielashi/zayla/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/ielashi/zayla/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/ielashi/zayla/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ielashi/zayla/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ielashi/zayla/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ielashi/zayla/releases/tag/v0.1.0
