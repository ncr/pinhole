# The phone's camera

`ios/` is Pinhole's camera app for the iPhone. A photo it takes is on the
paired computers a moment later, not when iCloud has got round to it.

The app does two things with each photo, the very same file:

1. saves it in Photos, so it goes to iCloud and the person's other devices as
   any photo does;
2. sends it to every computer paired, over Tailscale. One that is asleep or
   out of reach gets it when it is back: the app keeps the file up to three
   days, and iOS goes on sending when the app is closed.

## Pairing

`pinhole phone` on a computer shows a QR code. Point the app's camera at it (or the
iPhone's own Camera). Once per computer. `pinhole phone --forget` lets
no phone paired so far in any more.

The code holds a link, `pinhole-camera://pair?name=…&address=…&token=…`: the
computer's Tailscale address and a random token, both in
`~/.local/state/pinhole/phone.json`, which only this account reads. The app
keeps them in the keychain.

## The way in

Until a phone is paired pinholed listens for none (`core/src/phone.rs`).
After that it takes HTTP on the Tailscale address alone, port 8747. Tailscale
encrypts it, and only a request with the token is answered:

| Request | Answer |
|---|---|
| `GET /hello` | `200` `{"name": "…"}` |
| `PUT /photo`, the file as its body, `X-Pinhole-Photo` its description | `201` `arrived`, `200` `had` (it is there already), `409` `no_place` (the source shown is not one a phone's photos come to) |

`401` is a token not known. The description is one line of JSON: `id` (Photos'
own for it), `name`, `taken` (milliseconds since 1970), and `width`, `height`,
`latitude`, `longitude` where known. HEIC and JPEG only, up to 200 MB.

## One photo, not two

The photo is in the library ahead of its source, in the index's `arrivals`
as well as `assets`. The source says what its key for the file will be
(`Source::key_of`): for iCloud, Apple's checksum, which can be worked out from
the file. So:

- when iCloud's change feed brings an asset whose original has that key, it
  takes the place of the one here (`Index::put`);
- the original is in the cache under that key already and is not downloaded;
- one that iCloud had first is not added again.

A photo iCloud never brings (deleted on the phone before it was uploaded)
goes after seven days. Until iCloud has a photo, it cannot be made a
favourite or edited in Pinhole.

## Building it

The Xcode project is made of `ios/project.yml` by
[XcodeGen](https://github.com/yonaskolb/XcodeGen). `.github/workflows/ios.yml`
builds the app, runs its tests and takes its screenshots on a simulator, which
has no camera.

## On your own iPhone

Without Apple's paid membership and without a Mac: `ios/install` takes the
newest unsigned build of `main` from GitHub, signs it with a free Apple
account (`plumesign`, of [Impactor](https://github.com/claration/Impactor))
and installs it over the USB cable. The account that signs need not be the
phone's own; as `plumesign` signs in to Apple in a way Apple does not
document, one made for this is safer.

The first time the iPhone asks two things more: Settings, General, VPN &
Device Management, trust the account; Settings, Privacy & Security, Developer
Mode, on. Apple lets a free signature stand for seven days. Run `ios/install`
again before then; the app keeps its pairings.

Not there yet: Live Photos, video, raw.
