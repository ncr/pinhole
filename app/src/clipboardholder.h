#pragma once

class QMimeData;

// The clipboard for a command with no window: a Wayland client may set it
// only with the keyboard on a window of its own, so Outgoing's way
// (QClipboard) is not open to `pinhole copy`. The compositor's
// ext-data-control lets a program without one set it, in every form
// QMimeData has at once, which wl-copy (one form) does not.
namespace ClipboardHolder {
// `mime` on the clipboard, kept there by a process of its own, which
// outlives this one and ends when something else is copied. False when the
// compositor does not let it.
bool hold(const QMimeData &mime);
} // namespace ClipboardHolder
