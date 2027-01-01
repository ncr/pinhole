# The phone's camera

A photo taken with an iPhone is on the paired computers a moment later, not
when iCloud has got round to it. It goes to iCloud and the person's other
devices as any photo does. Two ways, both over Tailscale:

- **Shortcuts**, with the iPhone's own Camera: an automation the person makes
  once sends the last hour's photos each time the Camera is closed. Nothing to
  install, nothing to sign. One already here is told by its key and not added
  again.
- **Pinhole's camera app**, `ios/`: each photo as it is taken. It saves the
  file in Photos and sends the very same file to every computer paired. One
  that is asleep or out of reach gets it when it is back: the app keeps the
  file up to three days, and iOS goes on sending when the app is closed. Apple
  lets an app on an iPhone only signed, which takes a Mac with Xcode or a paid
  membership.

## Pairing

`pinhole phone` on a computer shows a QR code. Point the iPhone's camera at it.
It opens a page of the computer's (`core/src/phone.html`) with the automation's
steps and what goes into them to copy, and a link that pairs the camera app
instead; the app's own camera reads the code too. Once per computer.
`pinhole phone --forget` lets no phone paired so far in any more.

The code holds `http://<address>/pair#name=…&address=…&token=…`: the computer's
Tailscale address and a random token, both in
`~/.local/state/pinhole/phone.json`, which only this account reads. What is
after the `#` never leaves the phone's browser, so the page itself holds no
secret. The app keeps them in the keychain, Shortcuts in the automation.

## The way in

Until a phone is paired pinholed listens for none (`core/src/phone.rs`).
After that it takes HTTP on the Tailscale address alone, port 8747. Tailscale
encrypts it, and all but the page wants the token,
`Authorization: Bearer <token>`:

| Request | Answer |
|---|---|
| `GET /pair` | the page that sets the phone up |
| `GET /hello` | `200` `{"name": "…"}` |
| `PUT /photo`, the file as its body, `X-Pinhole-Photo` its description if there is one | `201` `arrived`, `200` `had` (it is there already), `409` `no_place` (the source shown is not one a phone's photos come to) |

`401` is a token not known. The description is one line of JSON: `id` (Photos'
own for it), `name`, `taken` (milliseconds since 1970), and `width`, `height`,
`latitude`, `longitude` where known. Without it, as from Shortcuts, the file's
EXIF says all that but the name. HEIC and JPEG only, up to 200 MB.

## One photo, not two

The photo is in the library ahead of its source, in the index's `arrivals`
as well as `assets`. The source says what its key for the file will be
(`Source::key_of`): for iCloud, Apple's checksum, which can be worked out from
the file. So:

- when iCloud's change feed brings an asset whose original has that key, it
  takes the place of the one here (`Index::put`), in a viewer open on it too;
- the original is in the cache under that key already and is not downloaded;
- one that iCloud had first is not added again.

A photo added on this computer is shown the same way while it is sent
([service.md](service.md), Adding).

A photo iCloud never brings (deleted on the phone before it was uploaded)
goes after seven days. Until iCloud has a photo, it cannot be made a
favourite or edited in Pinhole.

## Building it

The Xcode project is made of `ios/project.yml` by
[XcodeGen](https://github.com/yonaskolb/XcodeGen). `.github/workflows/ios.yml`
builds the app, runs its tests and takes its screenshots on a simulator, which
has no camera.

Not there yet: Live Photos, video, raw.
