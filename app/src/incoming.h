#pragma once

#include <QJsonObject>
#include <QObject>
#include <QStringList>
#include <QTimer>
#include <QUrl>
#include <QVariantMap>

class QMimeData;
class ServiceClient;

// Photos and videos dropped on the window, added to the library of the
// source shown: copied into a folder, uploaded to iCloud, by the service's
// `add` (docs/service.md), one at a time. What a drop would bring, how far
// adding has got, and what could not be added. The photos then show the
// usual way, as the service tells of the library's change.
class Incoming : public QObject {
    Q_OBJECT
    // Files are being added now.
    Q_PROPERTY(bool busy READ busy NOTIFY changed)
    // "Adding 3 files to iCloud…", then "Added 3 files to iCloud" a while.
    Q_PROPERTY(QString status READ status NOTIFY changed)
    // While busy, how much has gone, 0 to 1.
    Q_PROPERTY(double progress READ progress NOTIFY changed)
    // What could not be added, a line each ("notes.txt: not a photo or a
    // video iCloud takes"), until dismissed or the next drop.
    Q_PROPERTY(QStringList problems READ problems NOTIFY changed)
    // "1 file not added", over them, and how many that is (none when
    // they are only notes on files added).
    Q_PROPERTY(QString problemsTitle READ problemsTitle NOTIFY changed)
    Q_PROPERTY(int failed READ failed NOTIFY changed)
    // Files saved for the shown source while signed out or offline, waiting
    // to sync once it is reachable again.
    Q_PROPERTY(int pendingCount READ pendingCount NOTIFY changed)
public:
    explicit Incoming(ServiceClient *service, QObject *parent = nullptr);
    ~Incoming() override;

    // What a drop of these would take: `files` on this computer of a kind
    // the source takes, and `folders` (looked into only when dropped: a
    // drag hovering must not walk a whole disk). Neither: the drop is not
    // for this window. Pinhole's own copies of its photos count as neither.
    Q_INVOKABLE QVariantMap wanted(const QList<QUrl> &urls) const;
    // Add them, after anything still being added.
    Q_INVOKABLE void add(const QList<QUrl> &urls);
    // Paste photos, videos or files from the clipboard into the source shown.
    Q_INVOKABLE bool paste();
    bool pasteMime(const QMimeData *mime);
    Q_INVOKABLE void dismiss();

    bool busy() const { return m_busy; }
    QString status() const { return m_status; }
    double progress() const { return m_progress; }
    QStringList problems() const { return m_problems; }
    QString problemsTitle() const;
    int failed() const { return m_failed; }
    int pendingCount() const;

    // A file Pinhole itself made to hand a photo over (a drag out of this
    // window or the bar's panel): the library has it already.
    static bool ownCopy(const QString &path);
    static QString pendingDir();

    // What the source takes, by extension, as the service says.
    QStringList accepts() const;
    // A file's problem in words, from the service's code for it.
    QString reason(const QString &code, const QString &message) const;

signals:
    void changed();

private:
    void heard(const QString &name, const QJsonObject &details);
    void finished(const QJsonObject &result);
    QString place() const;
    // Files dropped or pasted, with the source shown then (its id, what to
    // call it), and any staged clipboard files to remove once finished.
    struct Drop {
        QStringList paths;
        QString source, place;
        QStringList cleanup;
        bool fromPending = false;
    };
    // One file or folder persisted across sign-out/offline (and restarts)
    // until the source is reachable again.
    struct PendingItem {
        QString source, place, path;
        bool owned = false;
    };
    static QString pendingFile();
    static bool isDeferrableHealth(const QString &health);
    static bool isDeferrableError(const QString &code);
    static QString persistStaged(const QString &path);
    void loadPending();
    void savePending() const;
    void deferDrop(const Drop &drop, const QString &reasonCode);
    QString deferredNote(const QString &source, const QString &placeName, const QString &reasonCode) const;
    void scheduleFlush();
    void flushPending();
    void enqueue(const Drop &drop);
    void start(const Drop &drop);
    void note(const QString &status);
    QString stageImage(const QMimeData *mime, const QStringList &takes, const QString &rootDir = {}) const;

    ServiceClient *m_service;
    bool m_busy = false;
    QString m_status;
    double m_progress = 0;
    QStringList m_problems;
    int m_failed = 0;
    // Files dropped while others are being added, sent after them.
    QList<Drop> m_queue;
    // The active drop being added now.
    Drop m_active;
    // Items saved on disk for sources that were signed out or offline.
    QList<PendingItem> m_pending;
    // The drop being added: what its source is called, how many files it
    // has (a folder's once the service has counted them).
    QString m_place;
    int m_files = 0;
    QTimer m_fade;
    QTimer m_flush;
};
