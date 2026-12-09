#pragma once

#include <QMetaType>
#include <QObject>
#include <QString>
#include <QStringList>

class QProcess;
class QTimer;

struct UpdateCheckResult
{
    enum class Status { Available, Unknown, Current, Unsupported, Error };

    Status status = Status::Error;
    QString installedVersion;
    QString latestVersion;
    QString method;
    QString fingerprint;
    QString message;

    // Parses `kwispr update --check --json` output.
    static UpdateCheckResult fromJson(const QByteArray &json);
    static bool isStrictVersion(const QString &version);
};

Q_DECLARE_METATYPE(UpdateCheckResult)

// Runs the CLI update check in the background: once shortly after start-up
// and then on a fixed interval. It never talks to the network itself.
class UpdateChecker : public QObject
{
    Q_OBJECT
public:
    explicit UpdateChecker(QString program, QStringList arguments, QObject *parent = nullptr);
    ~UpdateChecker() override;

    void setIntervals(int initialDelayMs, int repeatIntervalMs, int timeoutMs);
    void setEnabled(bool enabled);
    bool isEnabled() const;
    bool isRunning() const;

public slots:
    void checkNow();

signals:
    void checkFinished(const UpdateCheckResult &result);

private:
    void finish(const UpdateCheckResult &result);

    QString m_program;
    QStringList m_arguments;
    QProcess *m_process = nullptr;
    QTimer *m_initialTimer = nullptr;
    QTimer *m_repeatTimer = nullptr;
    QTimer *m_timeoutTimer = nullptr;
    bool m_enabled = false;
};
