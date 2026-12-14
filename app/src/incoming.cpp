#include "incoming.h"

#include "outgoing.h"
#include "selftest.h"
#include "serviceclient.h"

#include <QBuffer>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QImage>
#include <QImageReader>
#include <QJsonArray>
#include <QMimeData>
#include <QStandardPaths>

Incoming::Incoming(ServiceClient *service, QObject *parent) : QObject(parent), m_service(service) {
    connect(service, &ServiceClient::announced, this, &Incoming::heard);
    // "Added…" stays a few seconds; what failed stays until dismissed.
    m_fade.setSingleShot(true);
    m_fade.setInterval(4000);
    connect(&m_fade, &QTimer::timeout, this, [this] {
        if (m_busy)
            return;
        m_status.clear();
        emit changed();
    });
}

Incoming::~Incoming() {
    for (const QString &path : m_cleanup)
        QFile::remove(path);
    for (const Drop &drop : m_queue)
        for (const QString &path : drop.cleanup)
            QFile::remove(path);
}

bool Incoming::ownCopy(const QString &path) {
    const QString own = QDir::cleanPath(Outgoing::stagingFolder()) + '/';
    return QDir::cleanPath(QFileInfo(path).absoluteFilePath()).startsWith(own);
}

QStringList Incoming::accepts() const {
    QStringList takes;
    for (const QJsonValue &v : m_service->source().value("accepts").toArray())
        takes.append(v.toString());
    return takes;
}

QString Incoming::place() const {
    const QJsonObject source = m_service->source();
    // An Apple ID's source is named after its owner, which reads wrong here.
    return source.value("kind").toString() == QLatin1String("icloud") ? QStringLiteral("iCloud")
                                                                        : source.value("name").toString();
}

QVariantMap Incoming::wanted(const QList<QUrl> &urls) const {
    const QStringList takes = accepts();
    int files = 0, folders = 0;
    for (const QUrl &url : urls) {
        if (takes.isEmpty() || !url.isLocalFile() || ownCopy(url.toLocalFile()))
            continue;
        const QFileInfo info(url.toLocalFile());
        if (info.isDir())
            ++folders;
        else if (takes.contains(info.suffix().toLower()))
            ++files;
    }
    return {{"files", files}, {"folders", folders}};
}

void Incoming::enqueue(const Drop &drop) {
    if (m_busy) {
        m_queue.append(drop);
        return;
    }
    start(drop);
}

void Incoming::note(const QString &status) {
    if (m_busy)
        return;
    m_problems.clear();
    m_failed = 0;
    m_status = status;
    m_fade.start();
    emit changed();
}

void Incoming::add(const QList<QUrl> &urls) {
    QStringList paths;
    for (const QUrl &url : urls) {
        if (url.isLocalFile() && !ownCopy(url.toLocalFile()))
            paths.append(QFileInfo(url.toLocalFile()).absoluteFilePath());
    }
    if (paths.isEmpty())
        return;
    // For the source shown when they were dropped: one switched to while
    // they wait their turn is not where they go (the service refuses).
    enqueue(Drop{paths, m_service->source().value("id").toString(), place(), {}});
}

QString Incoming::stageImage(const QMimeData *mime, const QStringList &takes) const {
    auto acceptedExt = [&takes](const QStringList &candidates) -> QString {
        for (const QString &ext : candidates)
            if (takes.contains(ext))
                return ext;
        return {};
    };
    auto uniquePath = [](const QString &ext) -> QString {
        const QString root = QStandardPaths::writableLocation(QStandardPaths::CacheLocation) + QStringLiteral("/pasted");
        if (!QDir().mkpath(root))
            return {};
        const QString stamp = QDateTime::currentDateTime().toString(QStringLiteral("yyyy-MM-dd HH-mm-ss"));
        QString path = QStringLiteral("%1/Pasted %2.%3").arg(root, stamp, ext);
        for (int n = 2; QFileInfo::exists(path); ++n)
            path = QStringLiteral("%1/Pasted %2-%3.%4").arg(root, stamp).arg(n).arg(ext);
        return path;
    };

    // Preserve original encoded bytes when the source accepts them (animated
    // GIFs, original JPEGs, HEIC, WebP, lossless PNG screenshots).
    struct RawFormat {
        const char *mime;
        QStringList exts;
    };
    const RawFormat rawFormats[] = {
        {"image/gif", {QStringLiteral("gif")}},
        {"image/heic", {QStringLiteral("heic"), QStringLiteral("heif")}},
        {"image/heif", {QStringLiteral("heif"), QStringLiteral("heic")}},
        {"image/avif", {QStringLiteral("avif")}},
        {"image/webp", {QStringLiteral("webp")}},
        {"image/jpeg", {QStringLiteral("jpg"), QStringLiteral("jpeg")}},
        {"image/jpg", {QStringLiteral("jpg"), QStringLiteral("jpeg")}},
        {"image/png", {QStringLiteral("png")}},
        {"image/tiff", {QStringLiteral("tiff"), QStringLiteral("tif")}},
    };
    for (const RawFormat &fmt : rawFormats) {
        const QString mimeType = QString::fromLatin1(fmt.mime);
        if (!mime->hasFormat(mimeType))
            continue;
        const QString ext = acceptedExt(fmt.exts);
        if (ext.isEmpty())
            continue;
        const QByteArray bytes = mime->data(mimeType);
        if (bytes.isEmpty())
            continue;
        const bool isIsoBmff = ext == QLatin1String("heic") || ext == QLatin1String("heif") || ext == QLatin1String("avif");
        if (isIsoBmff) {
            if (bytes.size() < 12 || bytes.mid(4, 4) != "ftyp")
                continue;
        } else {
            QBuffer probe;
            probe.setData(bytes);
            if (!probe.open(QIODevice::ReadOnly) || !QImageReader(&probe).canRead())
                continue;
        }
        const QString path = uniquePath(ext);
        if (path.isEmpty())
            return {};
        QFile file(path);
        if (file.open(QIODevice::WriteOnly) && file.write(bytes) == bytes.size()) {
            file.close();
            return path;
        }
        QFile::remove(path);
    }

    if (!mime->hasImage())
        return {};
    const QImage image = qvariant_cast<QImage>(mime->imageData());
    if (image.isNull())
        return {};
    const QString ext = acceptedExt({QStringLiteral("png"), QStringLiteral("jpg"), QStringLiteral("jpeg")});
    if (ext.isEmpty())
        return {};
    const QString path = uniquePath(ext);
    if (path.isEmpty())
        return {};
    const bool ok = ext == QLatin1String("png") ? image.save(path, "PNG") : image.save(path, "JPEG", 95);
    if (!ok) {
        QFile::remove(path);
        return {};
    }
    return path;
}

bool Incoming::paste() { return pasteMime(clipboardNow()); }

bool Incoming::pasteMime(const QMimeData *mime) {
    const QStringList takes = accepts();
    if (takes.isEmpty()) {
        if (m_service->source().value("kind").toString() != QLatin1String("none"))
            note(tr("Nothing can be added to %1").arg(place()));
        return false;
    }
    if (!mime) {
        note(tr("No photo on the clipboard"));
        return false;
    }

    QList<QUrl> urls = mime->urls();
    if (urls.isEmpty() && mime->hasFormat(QStringLiteral("x-special/gnome-copied-files"))) {
        const QList<QByteArray> lines = mime->data(QStringLiteral("x-special/gnome-copied-files")).split('\n');
        for (int i = 1; i < lines.size(); ++i) {
            const QByteArray line = lines[i].trimmed();
            if (!line.isEmpty())
                urls.append(QUrl(QString::fromUtf8(line)));
        }
    }

    QList<QUrl> localUrls, foreignUrls;
    for (const QUrl &url : urls) {
        if (!url.isLocalFile())
            continue;
        localUrls.append(url);
        if (!ownCopy(url.toLocalFile()))
            foreignUrls.append(url);
    }
    // Pinhole's own Ctrl+C puts both its staging file URL and an image on the
    // clipboard: never re-add it as a pasted image.
    if (!localUrls.isEmpty() && foreignUrls.isEmpty()) {
        note(tr("%1 has them already").arg(place()));
        return false;
    }
    if (!foreignUrls.isEmpty()) {
        const QVariantMap check = wanted(foreignUrls);
        if (check.value("files").toInt() + check.value("folders").toInt() > 0) {
            add(foreignUrls);
            return true;
        }
        if (!mime->hasImage()) {
            note(tr("Nothing on the clipboard that %1 takes").arg(place()));
            return false;
        }
    }

    const QString staged = stageImage(mime, takes);
    if (staged.isEmpty()) {
        note(tr("No photo on the clipboard"));
        return false;
    }
    enqueue(Drop{{staged}, m_service->source().value("id").toString(), place(), {staged}});
    return true;
}

void Incoming::start(const Drop &drop) {
    m_problems.clear();
    m_failed = 0;
    m_busy = true;
    m_progress = 0;
    m_place = drop.place;
    m_cleanup = drop.cleanup;
    // Files dropped as they are; a folder's are not counted here (a big
    // folder on a slow disk must not hold the window still before anything
    // is sent), and the service counts assets, a Live Photo's two files as
    // one, where "Added" counts files: the folder is said as photos and
    // videos until they are in.
    const QStringList takes = accepts();
    m_files = 0;
    bool folders = false;
    for (const QString &path : drop.paths) {
        const QFileInfo info(path);
        if (info.isDir())
            folders = true;
        else if (takes.contains(info.suffix().toLower()))
            ++m_files;
    }
    m_status = folders ? tr("Adding the photos and videos to %1…").arg(m_place)
                         : tr("Adding %n file(s) to %1…", "", std::max(1, m_files)).arg(m_place);
    m_fade.stop();
    emit changed();
    m_service->call(QStringLiteral("add"), {{"files", QJsonArray::fromStringList(drop.paths)}, {"source", drop.source}},
                    [this](bool ok, const QJsonObject &result, const QString &code) {
                        if (ok) {
                            finished(result);
                            return;
                        }
                        m_problems = {reason(code, {})};
                        m_failed = std::max(1, m_files);
                        finished({});
                    });
}

void Incoming::heard(const QString &name, const QJsonObject &details) {
    if (name != QLatin1String("adding") || !m_busy)
        return;
    const double bytes = details.value("bytes").toDouble();
    m_progress = bytes > 0 ? details.value("sent").toDouble() / bytes : 0;
    emit changed();
}

void Incoming::finished(const QJsonObject &result) {
    int added = 0, duplicates = 0;
    for (const QJsonValue &v : result.value("files").toArray()) {
        const QJsonObject file = v.toObject();
        const QString state = file.value("state").toString();
        const QString name = QFileInfo(file.value("file").toString()).fileName();
        const int files = std::max<int>(1, file.value("files").toArray().size());
        if (state == QLatin1String("added")) {
            added += files;
            if (file.contains("note"))
                m_problems.append(tr("%1: added as a still photo, since iCloud on the web does not take a Live Photo's motion").arg(name));
        } else if (state == QLatin1String("duplicate")) {
            duplicates += files;
            m_problems.append(tr("%1: already in %2").arg(name, m_place));
        } else {
            m_failed += files;
            const QJsonObject error = file.value("error").toObject();
            m_problems.append(QStringLiteral("%1: %2").arg(name, reason(error.value("code").toString(), error.value("message").toString())));
        }
    }
    m_busy = false;
    m_progress = 1;
    for (const QString &path : m_cleanup)
        QFile::remove(path);
    m_cleanup.clear();
    m_status = added > 0 ? tr("Added %n file(s) to %1", "", added).arg(m_place)
             : duplicates > 0 && m_failed == 0 ? tr("%1 has them already").arg(m_place)
                                               : QString();
    m_fade.start();
    emit changed();
    if (!m_queue.isEmpty()) {
        const QStringList before = m_problems;
        const int failed = m_failed;
        start(m_queue.takeFirst());
        // The problems of the drop before stay in view with these.
        m_problems = before + m_problems;
        m_failed += failed;
        emit changed();
    }
}

QString Incoming::reason(const QString &code, const QString &message) const {
    if (code == QLatin1String("other_source"))
        return tr("%1 is no longer the library shown, so nothing was added to it").arg(m_place);
    if (code == QLatin1String("unsupported"))
        return tr("not a photo or a video that %1 takes").arg(m_place);
    if (code == QLatin1String("too_large"))
        return tr("too large for %1").arg(m_place);
    if (code == QLatin1String("over_quota"))
        return tr("%1 storage is full").arg(m_place);
    if (code == QLatin1String("protected"))
        return tr("Advanced Data Protection keeps iCloud.com out of the library, so nothing can be added from here");
    if (code == QLatin1String("needs_sign_in"))
        return tr("not signed in to %1").arg(m_place);
    if (code == QLatin1String("unavailable"))
        return tr("%1 could not be reached").arg(m_place);
    if (code == QLatin1String("read_only"))
        return tr("this library is only being looked at here: nothing can be added to it");
    return message.isEmpty() ? tr("could not be added") : message;
}

QString Incoming::problemsTitle() const {
    if (m_failed > 0)
        return tr("%n file(s) not added", "", m_failed);
    return m_problems.isEmpty() ? QString() : tr("Added, with a note");
}

void Incoming::dismiss() {
    if (m_busy)
        return;
    m_problems.clear();
    m_failed = 0;
    m_status.clear();
    emit changed();
}
