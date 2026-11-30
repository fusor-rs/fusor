# CLI reference

Every `fusor` command, the options they share, the `Cargo.toml` settings they read, and the
exit codes scripts can rely on.

## Commands at a glance {#commands}

Run commands inside your application directory, or choose an application with
`--manifest-path` or `--package`.

`setup` is another name for `install`, and `serve` is another name for `preview`.

```sh title=Terminal
fusor new my-app      # create and prepare an application
fusor install         # fetch dependencies and matching tools
fusor doctor          # report problems; changes nothing
fusor add router      # add a first-party capability
fusor check           # type-check Rust and HTML
fusor build           # build a static site into dist/
fusor build --site    # build a workspace's applications as one site
fusor dev             # build, watch, serve and refresh
fusor preview         # serve an existing build
fusor expand          # print the Rust generated from HTML
fusor upgrade         # replace fusor with the latest release
```

## Create an application {#new}

`fusor new PATH` writes an ordinary Cargo project, resolves its lockfile, prepares the tools
and type-checks the starter. If preparation fails, the sources stay and `fusor install`
resumes it.

`--skip-install` writes the sources only. `--javascript` also adds a `package.json` with
esbuild and a starter `web/app.js`. `--framework-path` points the dependencies at a local
fusor checkout.

```sh title=Terminal
fusor new my-app
fusor new my-app --javascript
fusor new my-app --skip-install
```

## Prepare a fresh clone {#install}

`fusor install` fetches Cargo dependencies, adds the `wasm32-unknown-unknown` target if it
is missing, and installs the pinned wasm-bindgen. It also installs the pinned Tailwind CSS
when the application sets `tailwind`. When the application has a `package.json`, it restores
`node_modules` from `package-lock.json` with `npm ci`.

It may create or update `Cargo.lock`. Pass `--locked` to require the committed lock
unchanged.

`fusor doctor` checks the same things without changing, installing or downloading anything.
It runs even when Rust is not installed.

```sh title=Terminal
fusor install --locked
fusor doctor
```

> wasm-bindgen and Tailwind CSS are cached once per user, by version and host. Set `FUSOR_CACHE_DIR` to use
> another directory.

## Add a capability {#add}

`fusor add` adds the dependencies and browser features for `router`, `async`, `query`,
`forms`, `actions` or `javascript`. It edits `Cargo.toml` through `cargo add`, so your
comments and formatting stay. It never writes application source.

Every added package comes from the same place as `fusor`, whether that is the registry or a
local checkout. If a step fails, the files the command wrote are restored, unless you edited
them in the meantime.

`--dry-run` prints the changes without making them.

```sh title=Terminal
fusor add router
fusor add query --dry-run
```

> `query` also adds `async`, because its loaders receive a `CancellationToken` from
> `fusor-async`.

## Check and build {#check-build}

`fusor check` type-checks the Rust and the HTML without producing a site. Compiler errors
point at the HTML line they came from.

`fusor build` compiles a release build into the configured output directory, `dist/` by
default. `--debug` uses the debug profile. A failed build leaves the previous output in
place. The JavaScript and Wasm go under `__fusor/`, in a folder named by a hash of their
contents: a build that changed none of them keeps their URLs, so a host can let browsers
cache that folder forever.

Both need an existing `Cargo.lock` and never change it.

Browser builds with JavaScript modules, workers or islands need Node.js 22 or newer
for bundling or registration inspection. Native Cargo checks do not need Node.

```sh title=Terminal
fusor check
fusor build
fusor build --debug
```

## Develop with live refresh {#dev}

`fusor dev` prepares any missing tools, builds into `.fusor/dev`, serves the result and
rebuilds when you save. Your `dist/` directory is not touched.

An HTML or CSS change that leaves the generated Rust the same is patched into the open page,
which keeps its state. Any other change rebuilds and reloads the page. A failed build keeps
the last working one served and prints the error in the terminal.

Refresh polling aborts requests after five seconds and retries on the next poll.
Source watchers stop and join when the dev server returns. An active build finishes
before a watcher exits.

A literal `include_str!` or `include_bytes!` can keep live refresh enabled when it reads a
watched file outside the app's HTML templates, published assets and Tailwind stylesheet.
Editing that file rebuilds the app. Embedding a template, a published asset or the Tailwind
stylesheet, custom Rust file includes, and include paths the CLI cannot resolve keep refresh
disabled.

In a workspace that declares a site, `fusor dev --site` does the same for every mounted
application at once, served from one address.

```sh title=Terminal
fusor dev
fusor dev --port 8090 --open
fusor dev --site
```

> Set `dev-refresh = false` when custom build logic reads your HTML or assets.

### Forward API requests to a backend {#dev-proxy}

Use a repeatable `--proxy PREFIX=URL` rule to keep the UI, API requests and cookies on the
development server's origin while a separate backend handles the API.

```sh title=Terminal
fusor dev --proxy /api=http://127.0.0.1:8080
fusor dev --proxy /api=http://127.0.0.1:8080 --proxy /rpc=http://127.0.0.1:8090
```

Or declare the rules in the application's manifest:

```toml title=Cargo.toml
[package.metadata.fusor.dev]
proxy = { "/api" = "http://127.0.0.1:8080" }
```

Prefixes are absolute browser paths: `/api` matches `/api` and `/api/...`, including query
strings, and does not match `/apiary`. The longest matching prefix wins. Command-line rules
override manifest rules with the same prefix. `--site` combines the applications' rules;
conflicting backends for the same prefix need a command-line override.

The backend must be an HTTP origin without a path, query or credentials. The proxy keeps
the request path and query unchanged, streams request and response bodies, preserves
methods, statuses, `Cookie`, `Origin` and separate `Set-Cookie` headers, and returns
redirects to the browser without following them. `Host` addresses the backend;
connection-specific headers are removed. An unavailable backend returns 502.

Other requests retain normal asset serving and HTML history fallback. Fusor's generated
files and refresh endpoints remain local even with a `/` proxy. Forwarding applies only
to `dev`; HTTPS backends and WebSocket upgrades are unsupported. Restart the development
server after changing proxy rules.

### Serve HTTPS on your network {#dev-https}

Passkeys, `Secure` and `__Host-` cookies and service workers need a secure context. A
passkey also belongs to one host name, so a passkey for `example.local` can't be used from
`localhost`. To develop at a name of your own, and open the app from a phone on the same
network, give `fusor dev` an address, a certificate and a name:

```sh title=Terminal
fusor dev --host 192.168.1.16 --port 443 \
  --tls-cert cert.pem --tls-key key.pem --name dev.example.local
```

- `--host ADDRESS` listens on that IP address instead of 127.0.0.1 and ::1. `0.0.0.0`
  listens on every IPv4 address of the machine. Ports below 1024, such as 443, need
  administrator rights, except on macOS with `--host 0.0.0.0`.
- `--tls-cert PATH` and `--tls-key PATH` are a PEM certificate chain and its private key.
  With both, the server speaks HTTPS instead of HTTP. One without the other is an error.
- `--name HOST` is the host name printed and opened, here `https://dev.example.local/`.
  Without it, the address is printed, or `localhost` for `0.0.0.0`. The port is left out
  when it is 443.

Or set them in the application's manifest, with paths relative to the package. Options on
the command line replace the manifest's values:

```toml title=Cargo.toml
[package.metadata.fusor.dev]
host = "192.168.1.16"
name = "dev.example.local"
tls-cert = "tls/cert.pem"
tls-key = "tls/key.pem"
```

An unreadable certificate or key, or a key that doesn't match the certificate, fails before
the first build. Live refresh and proxy rules work the same over HTTPS. Fusor doesn't make
or trust certificates, and doesn't announce the name on the network: create the certificate
with your own root, trust that root on each device, and make the name resolve to the address.
Any device that can reach the address can load the app.

With `--site`, every application that sets these keys must set the same values.

## Preview a build {#preview}

`fusor preview` serves an existing build with no Cargo, Rust or npm. It uses the base path
and history fallback the build recorded. Pass a directory to serve something other than the
configured output.

```sh title=Terminal
fusor build
fusor preview
fusor preview dist --port 8092
```

> Servers use port 4173 unless you pass `--port`. A busy port fails before any build starts.
> Unless `fusor dev` is given a [`--host`](#dev-https), they listen on both loopback
> addresses, 127.0.0.1 and ::1, and print a `localhost` address, where passkeys and
> `localhost` cookies work.

## Publish several applications as one site {#site}

A workspace can publish several applications on one domain, each at its own URL path, such
as a homepage at `/` and documentation at `/docs/`. Declare the mounts in the workspace
`Cargo.toml`, then run `fusor build --site`.

`fusor preview` serves the result as one site.

```toml title=Cargo.toml · workspace root
[workspace.metadata.fusor.site]
output = "dist"

[workspace.metadata.fusor.site.mounts]
"/" = "homepage"
"/docs/" = "docs"
```

> `--site` builds every mounted application, so it cannot be combined with `--package`.

- [How a site is built and laid out](/docs/sites)

## Upgrade fusor {#upgrade}

`fusor upgrade` replaces the running fusor with the latest stable release from GitHub. It
installs the new version the same way the current one was installed:

| How fusor was installed | How it upgrades |
| --- | --- |
| `install.sh` or `install.ps1` | Runs that release's installer, which verifies the download's checksum |
| `cargo install fusor-cli` | Runs `cargo install fusor-cli --locked --version <new version>` |

It skips drafts and pre-releases. An installer upgrade also waits until the release has
attached the download for your system. After installing, it runs the new fusor to confirm the
version.

A fusor that isn't in an installer's or Cargo's `bin` directory, such as a copy built inside
the framework repository, is not replaced. `--offline` is refused, because an upgrade
downloads the release.

```sh title=Terminal
fusor upgrade
```

## Read the generated Rust {#expand}

`fusor expand` prints the Rust generated from one HTML module, without compiling Wasm. Name
the module, or give its path relative to the application. The default is `app`.

```sh title=Terminal
fusor expand
fusor expand --module web/components/counter.html
```

## Options every command accepts {#options}

Inside a workspace member's directory, that member is chosen. When several applications are
in scope, the command lists them and stops.

Progress goes to stderr and results go to stdout, so `fusor preview | head -1` prints only
the URL.

A failed stdout write, including a closed pipe, fails the command with exit code 3.
Progress output is best effort.

```text title=Text
--manifest-path PATH   Cargo.toml of the application or its workspace
-p, --package NAME     choose an application in a workspace
--features LIST        Cargo features to enable
--offline              no network for Cargo, npm or tool downloads
--locked               require Cargo.lock to stay unchanged
--frozen               --offline and --locked together
--quiet                silence progress; results still print
--verbose              print more detail
--color WHEN           auto, always or never
```

> `CARGO_NET_OFFLINE=true` also turns on `--offline`. With `--color auto`, color is off when
> `NO_COLOR` is set.

## Configure an application {#configuration}

An application declares `[package.metadata.fusor]` in its `Cargo.toml`. Paths are relative
to the package, and unknown keys are rejected.

The values below are the defaults, except `assets`, which new applications set to publish
`public/` at the site root, and `tailwind`, which is unset unless you add it.

```toml title=Cargo.toml
[package.metadata.fusor]
entry = "web/index.html"        # the HTML entry page
templates = ["web/components"]  # searched for reusable HTML; [] turns discovery off
assets = { "/" = "public" }     # files copied into the published site
assets-build = []               # a program and its arguments, run before assets are copied
tailwind = "web/app.css"        # optional: a Tailwind CSS stylesheet to compile and link
output = "dist"                 # where fusor build publishes
base-path = "/"                 # the URL path the site is served under
history-fallback = []           # prefixes that receive index.html, for client-side routes
dev-refresh = true              # false when build logic reads HTML or assets
```

> Restart `fusor dev` after changing `base-path`. Island and static sites also declare a
> `delivery` table.

A crate that sets `library = true` is a component library, not an application: its
templates join the page of each application that depends on it.

- [Set up island delivery](/docs/islands/setup)
- [Publish static pages](/docs/static-pages)
- [Style with Tailwind CSS](/docs/tailwind)
- [Share components from a library crate](/docs/component-libraries)

### Publish static files {#assets}

Each entry under `assets` maps a URL path, relative to `base-path`, to the files published
there. A URL ending in `/` is a directory; any other URL is a single file.

```toml title=Cargo.toml
[package.metadata.fusor.assets]
"/" = "public"
"/install.sh" = "../../install.sh"
"/source/" = { files = ["src/*.rs", "web/**/*.html"], suffix = ".txt" }
```

| Source | What it publishes |
| --- | --- |
| A directory, such as `"public"` | Every file beneath it, hidden files included, keeping its layout |
| A file, such as `"../../install.sh"` | That file, under the URL's file name |
| A pattern, such as `"src/*.rs"` | Each matching file, relative to the path before the first wildcard |
| A list | Everything each item publishes |
| `{ files = …, suffix = ".txt" }` | The same files, with the suffix added to each published name |

Patterns use `*`, `?`, `[…]` and `**` for any number of directories. `*` does not match a
leading dot, so write `.well-known/*` to publish hidden files. With the entry above,
`src/app.rs` becomes `/source/app.rs.txt` and `web/components/card.html` becomes
`/source/components/card.html.txt`. The `.txt` suffix makes browsers display source code
instead of running it or downloading it.

Paths are relative to the package and may start with `../`. A build fails when a pattern
matches no files, when a file URL matches more than one file, when two files would be
published at the same URL, or when a file would replace `index.html` or another name fusor
writes. A pattern must start with a directory so it cannot search the output directory.

`assets-build` must be an array: the first item is the executable, and each remaining
item is one argument. For example, to run an asset script from the package directory:

```toml title=Cargo.toml
[package.metadata.fusor]
assets = { "/" = "public" }
assets-build = ["node", "build-assets.mjs"]
```

The command runs without a shell. A string such as `"node build-assets.mjs"` is invalid;
`&&`, pipes (`|`), and environment variable expansion such as `$HOME` are not interpreted.
For more complex commands, put the build steps in a script and invoke it with the array
form. Use `[]` or omit `assets-build` to disable the hook.

During `fusor dev`, the files `assets` publishes are recorded after the hook
finishes, so generated files do not trigger a second build. Edits to other files
made during the hook, and any edits made afterward, remain watched. Write
generated files where an `assets` entry publishes them.

## Environment variables {#environment}

`FUSOR_WASM_BINDGEN` wins even when it points at the wrong version; the command then reports
the mismatch instead of using another copy. Builds never download `wasm-opt` or search for
it.

```text title=Text
FUSOR_CACHE_DIR          where downloaded tools are stored
FUSOR_WASM_BINDGEN       use this wasm-bindgen; it must be version 0.2.117
FUSOR_TAILWIND           use this tailwindcss; it must be version 4.3.3
FUSOR_WASM_OPT           run this Binaryen 132 wasm-opt on release builds
FUSOR_KEEP_WASM_NAMES=1  keep Wasm function names in release builds
FUSOR_NODE               the Node executable for bundling and island checks
```

## Exit codes {#exit-codes}

Scripts can tell a mistyped flag from a compile error without parsing messages. Errors print
on stderr, with a suggested fix on a `help:` line when there is one.

```text title=Text
0   success
2   usage: unknown flag, bad value, ambiguous or unknown application
3   project: the manifest, a lockfile or the output is not usable
4   tooling: a required tool is missing, the wrong version, or failed
5   compile: Rust or HTML compilation failed, or island registrations disagree
70  internal: a bug in fusor
```
