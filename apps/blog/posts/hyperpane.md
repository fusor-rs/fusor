+++
title = "Hyperpane: iPhone apps from HTML and Rust, without an Xcode project"
date = 2026-12-02
summary = "Push notifications, Face ID and the system sign-in sheet for a web app written in HTML and Rust, and a dev loop that survives the app being killed."
authors = ["andres"]
banner = { image = "banners/hyperpane.png", alt = "hyperpane's logo above the line HTML and Rust in, an iPhone app out, and the command hyperpane run --ios. Beside them, two iPhones: a lock screen at 8:00 with a notification from a bot called Sous-chef, and the chat that notification opens." }
+++

hyperpane turns a web app written with fusor, our Rust web framework, into an iPhone app. One
command, `hyperpane run --ios`, builds the app, assembles the bundle iOS expects and launches
it in the Simulator. There's no Xcode project and no Swift to write. It's a `WKWebView` with a
native host around it, and it's out today.

Where it stands, before anything else:

- **Works:** the iPhone and iPad Simulators, and a window on the Mac.
- **Works by hand:** a real iPhone. hyperpane builds and packages the app, but getting ours
  onto a phone took a second signing step that it doesn't do yet.
- **Not built:** TestFlight and the App Store. Nothing made with it has been through review.
- **Only for fusor apps,** only on Apple's platforms, and version 0.1.

This is what it was built to do. A bot in the app has a routine at 8:00 every morning. The
phone shows its message, and a tap opens the app on that message.

![An iPhone's lock screen turns from 7:59 to 8:00 and a notification from Sous-chef drops in. A tap opens the Hughie app on Sous-chef's chat, at the message the notification carried. Beside the phone, the JSON the page received prints line by line.](media/hyperpane/push.mp4 "A notification arrives, and a tap opens the chat it came from. Redrawn from Hughie's iPhone app, with an invented family.")

The app is Hughie, which we're building at Fusor Labs, the small lab behind fusor. Every screen
in it is an HTML template, its logic is Rust compiled to WebAssembly, and its repository has no
Xcode project and no Swift file.

We've watched this happen in the Simulator: a notification arrives while Hughie is closed, and
a tap launches it straight onto the item. Hughie also runs on one physical iPhone, installed by
hand. The clip is a redrawing because the real app holds a real household.

One part of the clip is built but not yet seen end to end, and that is the sealing. The panel
on the left is what the page is told when it asks what launched it, and the words on the lock
screen aren't in it. Apple was handed the line "Hughie answered", a thread name and the ID of
what to open. The title and the body travel as `sealed`, encrypted for that one phone, and an
extension decrypts them before iOS shows the banner. The server's sealing and the phone's
opening have been checked against each other. What we haven't done is watch a real push from
Apple come out decrypted on a lock screen. The construction is further down.

## The app you start with

[fusor](https://github.com/fusor-rs/fusor) is ten weeks old and version 0.1, like everything
here. Components are `.html` templates with Rust expressions in them, state and logic are
ordinary Rust, and the result compiles to WebAssembly, with fine-grained signals and no
virtual DOM. A counter:

```html
<template rust:component="Counter">
  <div class="counter">
    <output>{{ state.count.get() }}</output>
    <button on:click="state.increment()">Increment</button>
  </div>
</template>
```

```rust
#[derive(FromInputs)]
pub struct Counter {
    #[local(init = signal(0))]
    count: Signal<i32>,
}

impl Counter {
    fn increment(&self) {
        self.count.update(|n| *n += 1);
    }
}

fusor::template!("web/components/counter.html");
```

`rust:component="Counter"` ties the template to the struct, which the template sees as
`state`.

hyperpane doesn't touch that app's code or its build. It runs `fusor build`, and the `dist/`
folder a web server would serve is what goes into the bundle. It is fusor-only on purpose: the
host reads the manifest that fusor's build writes (which routes fall back to the index,
whether the app needs shared memory), and the CLI drives `fusor build` and `fusor dev` itself.
A Leptos or Yew app won't run in it.

## Try it

You need a Mac with Apple silicon, Xcode 27 with an iOS 27 Simulator runtime, and Rust.

```sh
curl -fsSL https://fusor.build/install.sh | sh
curl -fsSL https://github.com/fusor-rs/hyperpane/releases/latest/download/install.sh | sh
export PATH="$HOME/.fusor/bin:$HOME/.hyperpane/bin:$PATH"

fusor new my-app
cd my-app
hyperpane doctor
hyperpane run --ios
```

If you'd rather build it than pipe a script into a shell, `cargo install hyperpane-cli --locked`
replaces the second line. `hyperpane doctor` checks Xcode, the Simulator runtime, the Rust
targets and the fusor CLI, and prints the command that fixes whatever is missing.
`hyperpane run --ios` does the rest, and without `--ios` the same app opens in a Mac window.

![A terminal types hyperpane run --ios. The steps print one by one: building with fusor, assembling Hughie.app, linking the host, booting the iPhone 18 Pro Max simulator, installing, launching. The phone beside it lights up and Hughie's home screen arrives.](media/hyperpane/hero.mp4 "One command, from source to a running app. This is Hughie's app and a reconstruction: the lines are the CLI's, and the timings are left out.")

A measured run is in our README: an app named My App, a warm cache, a Simulator that was
already running, and a CLI built from source (the installer ships the host prebuilt, so it
skips the second step).

```text
○ Building my-app with fusor ...
✓ Built my-app in 4.2s
○ Building hyperpane-host for aarch64-apple-ios-sim ...
✓ Built hyperpane-host in 1.3s
○ Assembling My App.app ...
✓ Assembled My App.app in 7ms
○ Linking hyperpane-host for aarch64-apple-ios-sim ...
✓ Linked hyperpane-host in 531ms
○ Booting iPhone 18 Pro Max (iOS 27.0) ...
✓ Booted iPhone 18 Pro Max (iOS 27.0) in 94ms
○ Installing My App.app ...
✓ Installed My App.app in 673ms
✓ Launched My App on iPhone 18 Pro Max (iOS 27.0)
✓ Loaded hyperpane://localhost/
```

Your first build compiles every dependency and takes far longer than that 4.2 seconds. We
haven't published a cold build time, a rebuild time after a Rust edit, or an app size yet. The
one size we can point to is fusor's own hello world, about 54 KiB gzipped.

## Calling iOS from the page

A page inside a `WKWebView` can't receive a push notification by itself: it has no service
worker to receive one with. So the host does the native half and hands the page the result
through `window.hyperpane`, a small JavaScript object we call the bridge. You say what the app
uses in its `Cargo.toml`:

```toml
[package.metadata.hyperpane]
name = "Orders"
bundle-id = "com.example.orders"

[package.metadata.hyperpane.ios]
capabilities = ["push", "haptics", "biometrics"]

[package.metadata.hyperpane.ios.usage]
face-id = "Unlocks your saved cards."
```

Then the page calls it:

```js
if (window.hyperpane) {
  const { granted } = await hyperpane.call('push.requestPermission', {
    alert: true,
    sound: true,
  });
  const { token } = await hyperpane.call('push.register');
  sendToServer(token);

  // A tap on a notification: an event while the app runs, and the answer
  // to app.launch when the tap is what started the app.
  hyperpane.on('push.opened', ({ userInfo }) => navigate(userInfo.route));
  const launch = await hyperpane.call('app.launch');
  if (launch?.notification) navigate(launch.notification.userInfo.route);
}
```

The second of those is the call in the first clip.

`window.hyperpane` doesn't exist in a browser, so the same build still works on the web. The
declaration is what gives the app its entitlement, and calling something you didn't declare
fails with an error that names the line to add.

That example is JavaScript because the bridge is. A fusor app is Rust, so in practice you
reach it through `wasm-bindgen`, and there is no typed crate for it yet. Hughie wraps it in
one module. Two of its methods, with their comments shortened:

```rust
/// Calls `name` with `options` and waits for the host's answer.
pub async fn call(&self, name: &str, options: &Object) -> Result<JsValue, ApiError> {
    let started = self.call.call2(&self.bridge, &name.into(), options)?;
    Ok(JsFuture::from(started.dyn_into::<Promise>()?).await?)
}

/// Opens `url` in iOS's sign-in sheet and answers the URL it ends at.
pub async fn sign_in_sheet(&self, url: &str) -> Result<String, ApiError> {
    let options = object(&[(URL, url.into()), (CALLBACK_SCHEME, APP_SCHEME.into())]);
    let ended = self.call(WEB_AUTH, &options).await?;
    Ok(Reflect::get(&ended, &URL.into())?
        .as_string()
        .ok_or_else(|| JsValue::from_str("webAuth.start answered no URL"))?)
}
```

There are sixteen capabilities, declared by these names: `push`, `widget`, `clipboard`,
`haptics`, `keychain`, `device`, `settings`, `location`, `biometrics`, `share`, `photos`,
`files`, `web-auth`, `proxy`, `signing-key` and `trust`. The ones that need a sentence:

- `push` covers APNs tokens, local notifications, the badge, actions with a text reply, images
  and sealed text.
- `widget` is one small home-screen widget whose text the page writes.
- `biometrics` asks for Face ID or Touch ID. `signing-key` is a P-256 key in the Secure Enclave
  that signs only after one of them.
- `web-auth` opens the system's sign-in sheet, `ASWebAuthenticationSession`, which has Safari's
  cookies, passwords and passkeys.
- `share`, `photos` and `files` are the share sheet and the system's two pickers.
- `trust` and `proxy` are for an app that talks to a server of its own. One pins that server's
  certificate. The other sends the web view through a tunnel the app carries. Hughie uses both
  to reach a Mac at home.

Every call, argument and event is in the
[capabilities guide](https://github.com/fusor-rs/hyperpane/blob/main/docs/capabilities.md).

### Sealed notifications

The phone makes a 32-byte key with `SecRandomCopyBytes`, keeps it in its keychain, and hands it
to the page to give your server. The server encrypts each notification's title and body with
AES-256-GCM under that key, with a random 12-byte nonce, and sends the result as `sealed`.
hyperpane adds a notification service extension to the app, and the extension decrypts on the
phone before iOS shows anything.

So Apple's servers carry a generic line, a thread name, whatever IDs you put beside them, and
ciphertext. If the extension can't decrypt, the phone shows the generic line. The
[extension](https://github.com/fusor-rs/hyperpane/blob/main/crates/hyperpane-xcode/src/bundle/notification_service/NotificationService.swift)
is a hundred lines of Swift, and the
[guide](https://github.com/fusor-rs/hyperpane/blob/main/docs/capabilities.md#sealed-notifications)
has the format.

## The app it was built for

[Hughie](https://hughie.si/) is a private cloud for a family, with AI that runs on a Mac at
home: photos, notes, files, a calendar, and bots that can be given a routine, like the one that
sent the 8:00 message. It isn't out yet. hyperpane was written for its iPhone app.

![Three iPhones side by side. The first shows Hughie's home: Good morning, Valentina, with Gallery, Notes, Files and Days and a field that says Ask Hughie. The second lists bots: Hughie, Sous-chef, School run, Plant watch and Budget, each with a face drawn in stripes. The third is Sous-chef's profile, with its instructions and one routine: What's for dinner, every day at 8:00 AM.](media/hyperpane/hughie.png "Home, the bots, and the routine behind that notification. Redrawn from the app, with an invented family.")

Its interface is a little over two hundred HTML templates, and it declares twelve of the
sixteen capabilities. Three of them at work:

- **The notification.** As above. A tap carries an ID, and the page opens that chat, note or
  reminder.
- **Signing in.** Hughie's web view can't use the household's passkeys for a server at a
  `.local` name, so the page asks for Safari's sheet, the person confirms there, and the sheet
  hands the app a one-time code.
- **Small things.** Locked notes open with Face ID, photos come from the system picker, and
  pickers tick through the Taptic Engine.

![A code card with six lines of JavaScript: a call to webAuth.start with a URL on hughie.local and the callback scheme hughie. Beside it, an iPhone with Safari's sign-in sheet over the app, showing the page Unlock the Hughie app and an Unlock button.](media/hyperpane/sign-in.png "One call opens Safari's sheet. The phone is redrawn from the app.")

## The dev loop

```sh
hyperpane run --ios --dev
```

![An editor beside an iPhone showing Hughie's home. A colour is added to a CSS rule and the greeting on the phone changes colour in place. A string changes in a Rust file, the app reloads, and the line under the greeting reads 2 left today. Then the app is closed from the app switcher, the terminal prints that fusor dev keeps serving, and the app reopens from its icon with both edits.](media/hyperpane/dev-loop.mp4 "A style edit, a Rust edit, and an app that is closed and comes back. A reconstruction, with the rebuild cut short.")

This starts `fusor dev` and points the app in the Simulator at it. Save an HTML or CSS file and
the change is patched into the open page, which keeps its state. Save a Rust file and the app
rebuilds and reloads. Native calls keep working in dev, because the bridge answers pages on the
app's own origin, and in dev that origin is the dev server.

The part we cared about most is that the server outlives the app. Force-quit the app, crash
it, open it again from the Home Screen, and it loads the current build. If the server is the
one that's down, the app says so and tries again every two seconds. Only Ctrl+C stops it. The
loop is Simulator only: a development build is never made for a device.

## How it works

It is a web view. Layout, text and scrolling are WebKit's, and nothing is redrawn with native
controls. We chose that because Hughie already existed as a web app: its phone screens are the
same framework and the same Rust as its web ones, laid out for a phone. What hyperpane adds is
everything around the web view.

- **It is Rust,** about 9,400 lines for the host and the CLI together, on the `wry` and `tao`
  crates that Tauri is also built on. The host serves your files from `hyperpane://localhost`,
  a scheme only its own web view can reach, so nothing listens on a port. Apps that use fusor's
  threaded worker pools are the exception: WebKit gives them shared memory only over HTTP, so
  those are served from the phone's own loopback.
- **The CLI assembles the app itself.** It writes the bundle, the `Info.plist` and the
  entitlements, compiles the icon, links the host with `swiftc` and drives the Simulator with
  `simctl`. It generates no project, so there is none to keep in sync. Your WebAssembly ships
  inside the bundle, and nothing is downloaded when the app starts.
- **The bridge is a few dozen lines of JavaScript** that post JSON. On the other side, each
  capability is Rust calling UIKit through `objc2`.
- **Swift is used in two places,** 160 lines in all, inside hyperpane and not in your app. The
  widget and the notification extension are templates the CLI compiles, because WidgetKit has
  no Objective-C interface and the extension decrypts with CryptoKit.

The host also removes what gives a web view away: the tap highlight, link previews, the
long-press callout, and the bar with arrows and Done that WebKit puts above the keyboard.
Removing that bar means replacing a method on `WKContentView`, a private WebKit class, which
is the kind of thing App Store review can object to. There is no switch to keep the bar, and
you should know that before you ship. When iOS ends the page's process in the background, the
host reloads the route you were on.

### Why not Tauri

[Tauri](https://tauri.app) runs on iPhones too, and hyperpane is built on Tauri's own `wry` and
`tao`. Three things made us write a second host anyway.

Tauri generates an Xcode project and builds through it, and we wanted none to keep in sync.
Tauri's model is a web frontend talking to a Rust backend across an IPC boundary, and a fusor
app's Rust is already in the page, so there is no backend of yours for it to talk to. And we
wanted fusor's own rules handled without configuration: its route fallbacks, and its worker
pools' need for shared memory.

If you aren't writing fusor, none of that applies. Use Tauri or
[Capacitor](https://capacitorjs.com), which are general and far more mature.

## What it can't do yet

- **Put the app on a real iPhone in one step.** `hyperpane bundle --ios --device` with
  `--identity` and `--profile` builds the app, embeds your provisioning profile and signs it,
  but with entitlements that lack the team prefix a device insists on. We got Hughie onto an
  iPhone by signing that bundle again with `codesign` and entitlements that carry the prefix,
  then `xcrun devicectl device install app`. Doing that for you, and uploading to TestFlight,
  are the next milestone in the docs.
- **Run on anything that isn't Apple's.** No Android, Windows or Linux, and nothing in the
  repository works toward them.
- **Make native calls on the Mac.** The Mac app is a window. Capabilities are iOS only for now.
- **Reach the rest of iOS.** No in-app purchase, universal links, background tasks or Live
  Activities. The sixteen above are the whole list.
- **Test push end to end by itself.** Tokens and foreground delivery are tested in CI, and
  banners, actions and opening from a tap by hand in the Simulator. Background notifications,
  images and sealed text need a real APNs push, which the checks don't send.
- **Promise anything below iOS 27.** The bundle declares iOS 17, and only iOS 27 simulators
  are tested.

Commands and the bridge may change between minor releases, and the
[README](https://github.com/fusor-rs/hyperpane#status-and-known-limitations) keeps the table
of what is tested and how.

The code of hyperpane and fusor is written with a lot of help from AI tools, mainly Claude
Code, under the review rules we ask of every contributor. Both READMEs say so.

## Where to go

- [hyperpane on GitHub](https://github.com/fusor-rs/hyperpane), MIT licensed.
- [The iOS guide](https://github.com/fusor-rs/hyperpane/blob/main/docs/ios.md): declaring an
  app, the bundle, every `Info.plist` key, devices.
- [The host's contract](https://github.com/fusor-rs/hyperpane/blob/main/docs/consumption.md):
  what it serves, the bridge, the events it prints.
- [fusor](https://fusor.build/docs/), if you want to write the app first.
- [Hughie](https://hughie.si/), if you want to see where this is going.

If you run it and it breaks, open an issue and tell us what you ran.
