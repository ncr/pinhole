#include "clipboardholder.h"

#include <QByteArray>
#include <QHash>
#include <QMimeData>

#include "ext-data-control-v1-client-protocol.h"

#include <cerrno>
#include <csignal>
#include <cstring>
#include <fcntl.h>
#include <unistd.h>
#include <wayland-client.h>

namespace {

struct Held {
    QHash<QByteArray, QByteArray> forms; // MIME type -> its bytes
    wl_seat *seat = nullptr;
    ext_data_control_manager_v1 *manager = nullptr;
    bool replaced = false;
};

void write(int fd, const QByteArray &bytes) {
    // The reader's pipe may come non-blocking.
    fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) & ~O_NONBLOCK);
    for (qsizetype at = 0; at < bytes.size();) {
        const ssize_t n = ::write(fd, bytes.constData() + at, size_t(bytes.size() - at));
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            return;
        at += n;
    }
}

const ext_data_control_source_v1_listener kSource = {
    .send = [](void *data, ext_data_control_source_v1 *, const char *type, int32_t fd) {
        // Each reader in a process of its own: a slow one holds up no other.
        if (fork() == 0) {
            std::signal(SIGPIPE, SIG_DFL);
            write(fd, static_cast<Held *>(data)->forms.value(QByteArray(type)));
            _exit(0);
        }
        close(fd);
    },
    .cancelled = [](void *data, ext_data_control_source_v1 *) { static_cast<Held *>(data)->replaced = true; },
};

// What is on the clipboard is of no interest here.
const ext_data_control_device_v1_listener kDevice = {
    .data_offer = [](void *, ext_data_control_device_v1 *,
                     ext_data_control_offer_v1 *offer) { ext_data_control_offer_v1_destroy(offer); },
    .selection = [](void *, ext_data_control_device_v1 *, ext_data_control_offer_v1 *) {},
    .finished = [](void *, ext_data_control_device_v1 *) {},
    .primary_selection = [](void *, ext_data_control_device_v1 *, ext_data_control_offer_v1 *) {},
};

const wl_registry_listener kRegistry = {
    .global = [](void *data, wl_registry *registry, uint32_t name, const char *interface, uint32_t) {
        auto *held = static_cast<Held *>(data);
        if (!held->seat && std::strcmp(interface, wl_seat_interface.name) == 0)
            held->seat = static_cast<wl_seat *>(wl_registry_bind(registry, name, &wl_seat_interface, 1));
        else if (std::strcmp(interface, ext_data_control_manager_v1_interface.name) == 0)
            held->manager = static_cast<ext_data_control_manager_v1 *>(
                wl_registry_bind(registry, name, &ext_data_control_manager_v1_interface, 1));
    },
    .global_remove = [](void *, wl_registry *, uint32_t) {},
};

} // namespace

bool ClipboardHolder::hold(const QMimeData &mime) {
    wl_display *display = wl_display_connect(nullptr);
    if (!display)
        return false;
    Held held;
    wl_registry_add_listener(wl_display_get_registry(display), &kRegistry, &held);
    if (wl_display_roundtrip(display) < 0 || !held.seat || !held.manager) {
        wl_display_disconnect(display);
        return false;
    }
    auto *source = ext_data_control_manager_v1_create_data_source(held.manager);
    ext_data_control_source_v1_add_listener(source, &kSource, &held);
    for (const QString &format : mime.formats()) {
        const QByteArray type = format.toUtf8();
        held.forms.insert(type, mime.data(format));
        ext_data_control_source_v1_offer(source, type.constData());
    }
    auto *device = ext_data_control_manager_v1_get_data_device(held.manager, held.seat);
    ext_data_control_device_v1_add_listener(device, &kDevice, &held);
    ext_data_control_device_v1_set_selection(device, source);

    // Nothing is asked of the source until the holder reads the connection:
    // it alone answers from here on.
    if (wl_display_flush(display) < 0) {
        wl_display_disconnect(display);
        return false;
    }
    const pid_t holder = fork();
    if (holder != 0) {
        // The connection is the holder's: closed here, not said goodbye on.
        if (holder < 0) {
            wl_display_disconnect(display);
            return false;
        }
        close(wl_display_get_fd(display));
        return true;
    }

    // Only the connection is kept: with the service's socket open, pinholed
    // would think a window still needs it, and whoever reads this command's
    // output would wait for more.
    setsid();
    const int fd = wl_display_get_fd(display);
    const int nothing = open("/dev/null", O_RDWR);
    for (int stream = 0; stream < 3; ++stream)
        dup2(nothing, stream);
    if (fd > 3)
        close_range(3, unsigned(fd - 1), 0);
    close_range(unsigned(fd + 1), ~0U, 0);
    if (chdir("/") != 0) { /* a folder kept busy, no more */ }
    std::signal(SIGCHLD, SIG_IGN);
    while (!held.replaced && wl_display_dispatch(display) >= 0) {
    }
    _exit(0);
}
