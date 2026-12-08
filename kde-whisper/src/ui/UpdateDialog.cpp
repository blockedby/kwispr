#include "ui/UpdateDialog.h"

#include <QDialogButtonBox>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QPlainTextEdit>
#include <QProcess>
#include <QProgressBar>
#include <QPushButton>
#include <QTimer>
#include <QVBoxLayout>

#include <csignal>

namespace {
constexpr int PollIntervalMs = 400;

bool processAlive(qint64 pid)
{
    // A detached child is reparented, so it cannot be waited for; probe it.
    if (pid <= 0 || ::kill(static_cast<pid_t>(pid), 0) != 0) {
        return false;
    }
    // An exited process that its new parent has not reaped yet is a zombie.
    QFile stat(QStringLiteral("/proc/%1/stat").arg(pid));
    if (stat.open(QIODevice::ReadOnly)) {
        const QByteArray text = stat.readAll();
        const qsizetype close = text.lastIndexOf(')');
        if (close >= 0 && close + 2 < text.size()) {
            const char state = text.at(close + 2);
            return state != 'Z' && state != 'X';
        }
    }
    return true;
}
}

UpdateDialog::UpdateDialog(QString program, QString version, QString statusFile, QString systemdRun, QWidget *parent)
    : QDialog(parent)
    , m_program(std::move(program))
    , m_version(std::move(version))
    , m_statusFile(std::move(statusFile))
    , m_systemdRun(std::move(systemdRun))
    , m_pollTimer(new QTimer(this))
{
    setWindowTitle(tr("Update Kwispr"));
    setObjectName(QStringLiteral("updateDialog"));
    auto *layout = new QVBoxLayout(this);
    m_statusLabel = new QLabel(tr("Updating Kwispr to v%1…").arg(m_version), this);
    m_statusLabel->setObjectName(QStringLiteral("updateStatusLabel"));
    m_statusLabel->setWordWrap(true);
    layout->addWidget(m_statusLabel);
    m_progress = new QProgressBar(this);
    m_progress->setRange(0, 0);
    layout->addWidget(m_progress);
    m_log = new QPlainTextEdit(this);
    m_log->setObjectName(QStringLiteral("updateLog"));
    m_log->setReadOnly(true);
    m_log->setMinimumSize(560, 260);
    m_log->setMaximumBlockCount(2000);
    layout->addWidget(m_log);
    auto *buttons = new QDialogButtonBox(QDialogButtonBox::Close, this);
    m_closeButton = buttons->button(QDialogButtonBox::Close);
    m_restartButton = buttons->addButton(tr("Restart Kwispr"), QDialogButtonBox::ActionRole);
    m_restartButton->hide();
    connect(m_restartButton, &QPushButton::clicked, this, &UpdateDialog::restartRequested);
    m_closeButton->setText(tr("Hide"));
    connect(buttons, &QDialogButtonBox::rejected, this, &QDialog::hide);
    layout->addWidget(buttons);

    m_pollTimer->setInterval(PollIntervalMs);
    connect(m_pollTimer, &QTimer::timeout, this, &UpdateDialog::poll);
}

QStringList UpdateDialog::updateArguments(const QString &version, const QString &statusFile)
{
    return {QStringLiteral("update"), QStringLiteral("--yes"), QStringLiteral("--version"), version,
            QStringLiteral("--status-file"), statusFile};
}

QStringList UpdateDialog::launchCommand(const QString &program, const QString &version,
                                        const QString &statusFile, const QString &systemdRun)
{
    QStringList command;
    if (!systemdRun.isEmpty()) {
        command << systemdRun << QStringLiteral("--user") << QStringLiteral("--scope") << QStringLiteral("--quiet")
                << QStringLiteral("--collect") << QStringLiteral("--");
    }
    command << program << updateArguments(version, statusFile);
    return command;
}

bool UpdateDialog::start()
{
    QDir().mkpath(QFileInfo(m_statusFile).absolutePath());
    QFile::remove(m_statusFile);
    QProcess process;
    QStringList command = launchCommand(m_program, m_version, m_statusFile, m_systemdRun);
    if (m_sourceUpdate) {
        command << QStringLiteral("--allow-package-install");
    }
    if (!m_expectedInstall.isEmpty()) {
        command << QStringLiteral("--expected-install") << m_expectedInstall;
    }
    process.setProgram(command.takeFirst());
    process.setArguments(command);
    process.setStandardInputFile(QProcess::nullDevice());
    process.setStandardOutputFile(QProcess::nullDevice());
    process.setStandardErrorFile(QProcess::nullDevice());
    if (!process.startDetached(&m_pid)) {
        complete(false, tr("Could not start the updater: %1").arg(process.errorString()));
        return false;
    }
    m_pollTimer->start();
    return true;
}

bool UpdateDialog::finished() const
{
    return m_finished;
}

bool UpdateDialog::succeeded() const
{
    return m_ok;
}

QString UpdateDialog::logText() const
{
    return m_log->toPlainText();
}

QString UpdateDialog::statusText() const
{
    return m_statusLabel->text();
}

void UpdateDialog::poll()
{
    QFile file(m_statusFile);
    if (file.open(QIODevice::ReadOnly)) {
        if (file.size() < m_offset) {
            m_offset = 0;
            m_pending.clear();
        }
        file.seek(m_offset);
        const QByteArray chunk = file.readAll();
        m_offset += chunk.size();
        m_pending += chunk;
        qsizetype newline;
        while (!m_finished && (newline = m_pending.indexOf('\n')) >= 0) {
            handleLine(m_pending.left(newline));
            m_pending.remove(0, newline + 1);
        }
    }
    if (m_finished) {
        return;
    }
    // Give a just-exited updater a few polls to flush its final line.
    if (!processAlive(m_pid) && ++m_idlePolls > 3) {
        complete(false, tr("The updater stopped without reporting a result. See the log above."));
    }
}

void UpdateDialog::handleLine(const QByteArray &line)
{
    const QJsonDocument document = QJsonDocument::fromJson(line);
    if (!document.isObject()) {
        return;
    }
    const QJsonObject event = document.object();
    if (event.contains(QStringLiteral("ok"))) {
        complete(event.value(QStringLiteral("ok")).toBool(), event.value(QStringLiteral("message")).toString());
        return;
    }
    if (event.contains(QStringLiteral("phase"))) {
        const QString message = event.value(QStringLiteral("message")).toString();
        m_statusLabel->setText(message);
        m_log->appendPlainText(message);
        return;
    }
    if (event.contains(QStringLiteral("log"))) {
        m_log->appendPlainText(event.value(QStringLiteral("log")).toString());
    }
}

void UpdateDialog::complete(bool ok, const QString &message)
{
    if (m_finished) {
        return;
    }
    m_finished = true;
    m_ok = ok;
    m_pollTimer->stop();
    m_progress->setRange(0, 1);
    m_progress->setValue(ok ? 1 : 0);
    m_statusLabel->setText(message);
    m_log->appendPlainText(message);
    m_closeButton->setText(tr("Close"));
    m_restartButton->setVisible(ok);
    emit updateFinished(ok, message);
}
