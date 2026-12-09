#pragma once

#include <QDialog>
#include <QString>
#include <QStringList>

class QLabel;
class QPlainTextEdit;
class QProgressBar;
class QPushButton;
class QTimer;

// Shows the progress of `kwispr update --yes --version X.Y.Z`.
//
// The update runs as a detached process that reports JSON lines to a status
// file, so it keeps going even if a source install replaces this tray.
class UpdateDialog : public QDialog
{
    Q_OBJECT
public:
    // systemdRun: path to systemd-run, or empty to start the updater directly.
    UpdateDialog(QString program, QString version, QString statusFile, QString systemdRun = QString(),
                 QWidget *parent = nullptr);

    // Arguments passed to the update program (after the program itself).
    static QStringList updateArguments(const QString &version, const QString &statusFile);
    // Full command line. With systemd-run the updater gets its own transient
    // scope, so stopping the tray's unit during a source install cannot kill it.
    static QStringList launchCommand(const QString &program, const QString &version,
                                     const QString &statusFile, const QString &systemdRun);

    bool start();
    void setSourceUpdate(bool source) { m_sourceUpdate = source; }
    void setExpectedInstall(const QString &value) { m_expectedInstall = value; }
    bool finished() const;
    bool succeeded() const;
    QString logText() const;
    QString statusText() const;

signals:
    void restartRequested();
    void updateFinished(bool ok, const QString &message);

private:
    void poll();
    void handleLine(const QByteArray &line);
    void complete(bool ok, const QString &message);

    QString m_program;
    QString m_version;
    QString m_statusFile;
    QString m_systemdRun;
    qint64 m_offset = 0;
    QByteArray m_pending;
    qint64 m_pid = 0;
    int m_idlePolls = 0;
    bool m_finished = false;
    bool m_ok = false;
    bool m_sourceUpdate = false;
    QString m_expectedInstall;
    QPushButton *m_restartButton = nullptr;
    QLabel *m_statusLabel = nullptr;
    QProgressBar *m_progress = nullptr;
    QPlainTextEdit *m_log = nullptr;
    QPushButton *m_closeButton = nullptr;
    QTimer *m_pollTimer = nullptr;
};
