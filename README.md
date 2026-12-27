<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/wordmark-dark.svg">
    <img src="docs/wordmark-light.svg" alt="Zayla" height="56">
  </picture>
</p>

<p align="center"><strong>A self-hosted, open-source document archive, organized by AI.</strong></p>

<p align="center">
  Drop in your letters, bills, contracts, IDs and handwritten notes, and find any
  of them in seconds, whatever language they're in.
</p>

<p align="center">
  <a href="#how-it-works">How it works</a>
  ·
  <a href="#install-with-docker">Install</a>
  ·
  <a href="#install-from-a-release-binary">Binaries</a>
  ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/hero-dark.webp">
  <img src="docs/screenshots/hero-light.webp" alt="Scanned letters and bills in Zayla on a desktop and a phone">
</picture>

## How it works

1. **Drop in anything.** Letters, bills, contracts, IDs and handwritten notes,
   as PDFs or photos.
2. **Zayla reads it for you.** AI extracts a transcription, metadata, and
   generates a summary in all the languages you speak. You choose the model,
   hosted or on your own hardware.
3. **Find it by what you remember.** A name, a phrase, an amount. Search looks
   inside every document, even a photo of a handwritten note.
4. **See everything by who it's about.** Open a person or organization to find
   every document involving them.

**Your library stays yours.** It's plain files you can browse, grep and back up
without Zayla.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/search-dark.webp">
  <img src="docs/screenshots/search-light.webp" alt="Searching for contract in Zayla finds documents in English, Arabic and German">
</picture>

<p align="center"><em>Search for "contract" and find documents in English, Arabic and German.</em></p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/person-dark.webp">
  <img src="docs/screenshots/person-light.webp" alt="A person's page in Zayla, with the documents they received">
</picture>

<p align="center"><em>Everything involving one person, in one place.</em></p>

## Install with Docker

Zayla is published as `ghcr.io/ielashi/zayla` for amd64 and arm64.

```sh
mkdir zayla && cd zayla
curl -O https://raw.githubusercontent.com/ielashi/zayla/main/compose.yaml
mkdir library
docker compose up -d
docker compose logs zayla
```

Open `http://<your-server>:3000`. The first visit asks for the **Setup code**
printed in the logs; it makes you the owner, so nobody else who reaches the port
can claim Zayla first. Without Compose:

```sh
docker run -d --name zayla -p 3000:3000 -v "$PWD/library:/data" ghcr.io/ielashi/zayla:latest
```

### The library folder

Everything Zayla keeps is plain files in the folder mounted at `/data`: your
original files, what Zayla read out of them, and the people and organizations
they involve. You can browse it, grep it and back it up without Zayla.

The exception is `users/`, which holds how you sign in and your provider's key:
only the account Zayla runs as can open it. Run backups as that account or as
root, and keep the copies as private as the folder.

The image runs as uid 1000. Create the folder yourself before the first start
(Docker would otherwise create it owned by root, and Zayla couldn't write to
it). If your user isn't uid 1000, either `chown 1000:1000 library`, or keep it
yours and run the container as you, with `user: "<uid>:<gid>"` in
`compose.yaml` (`id -u` and `id -g` print them).

### Passkeys and HTTPS

You can always sign in with a password. Passkeys need two things: HTTPS (a
reverse proxy such as Caddy, Traefik or a Cloudflare tunnel in front of Zayla),
and Zayla knowing the address your browser opens:

```yaml
    environment:
      ZAYLA_URL: https://zayla.example.com
```

`ZAYLA_URL` is an origin, with no path: Zayla is served at the root of its own
domain or subdomain, not under `/zayla`. Once it's set, add a passkey under
Settings.

### If someone else got in

In Settings, under **Sign-in**, remove any passkey you don't recognize and
change your password. Either one signs out every other browser. Then check
**Connected apps**, which stay connected until you remove them there. If you
can't sign in yourself, stop Zayla and run `zayla auth-password`, which sets a
new password and signs out every browser. Then start Zayla, sign in and go
through the passkeys and connected apps, which it leaves as they are.

### Connecting an agent

An AI agent such as Claude can search your documents once you approve it. It
needs `ZAYLA_URL` set, and connects at that address followed by `/mcp`, for
example `https://zayla.example.com/mcp`; Settings shows it under **Connected
apps**, with a button to copy it. Add it to the agent as a connector, or for
Claude Code:

```sh
claude mcp add --transport http zayla https://zayla.example.com/mcp
```

The agent sends you to Zayla to sign in and approve it. Connected apps in
Settings lists every agent you approved, with when it was last used, and
removing one cuts it off at once.

claude.ai and the Claude apps connect from Anthropic's cloud, not from your
device, so Zayla must be reachable from the internet over HTTPS for them.
Agents that run on the same network as Zayla, such as Claude Code, don't need
it to be reachable from the internet.

## Install from a release binary

Without Docker, Zayla is one file with nothing else to install. Each
[release](https://github.com/ielashi/zayla/releases) has it for macOS (Apple
silicon) and Linux (amd64 and arm64; it runs on any distribution). Download
the archive for your machine, then:

```sh
tar -xzf zayla-*.tar.gz
cd zayla-*/
LIBRARY_DIR="$HOME/library" ./zayla serve
```

It serves at `http://localhost:3000` (`PORT` changes it) and prints the
**Setup code** on first start, as above. The library folder is created if it
doesn't exist, and holds the same plain files as with Docker. Every setting
above (`ZAYLA_URL` for passkeys and connected agents) is an environment
variable here too, and `./zayla help` lists the commands. On macOS, a
downloaded binary is quarantined until you allow it under System Settings →
Privacy & Security, or run `xattr -d com.apple.quarantine zayla`.

## License

Zayla is licensed under the [GNU Affero General Public License v3.0](LICENSE).
