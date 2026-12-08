#include "runtime/UpdateChecker.h"

#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QRegularExpression>
#include <QTimer>

namespace {
constexpr int DefaultInitialDelayMs = 2 * 60 * 1000;
constexpr int DefaultRepeatIntervalMs = 24 * 60 * 60 * 1000;
constexpr int DefaultTimeoutMs = 2 * 60 * 1000;
}

bool UpdateCheckResult::isStrictVersion(const QString &version)
{
    static const QRegularExpression pattern(QRegularExpression::anchoredPattern(
        QStringLiteral("(0|[1-9][0-9]{0,8})\\.(0|[1-9][0-9]{0,8})\\.(0|[1-9][0-9]{0,8})")));
    return pattern.match(version).hasMatch();
}

UpdateCheckResult UpdateCheckResult::fromJson(const QByteArray &json)
{
    UpdateCheckResult result;
    QJsonParseError error;
    const QJsonDocument document = QJsonDocument::fromJson(json.trimmed(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        result.message = QStringLiteral("The update check returned unreadable output.");
        return result;
    }
    const QJsonObject object = document.object();
    const QString status = object.value(QStringLiteral("status")).toString();
    result.installedVersion = object.value(QStringLiteral("installed")).toString();
    result.latestVersion = object.value(QStringLiteral("latest")).toString();
    result.method = object.value(QStringLiteral("method")).toString();
    result.fingerprint = object.value(QStringLiteral("fingerprint")).toString();
    result.message = object.value(QStringLiteral("message")).toString();
    if (status == QLatin1String("available")) {
        // Only a well-formed version may reach the menu or the install command.
        result.status = isStrictVersion(result.latestVersion) ? Status::Available : Status::Error;
    } else if (status == QLatin1String("current")) {
        result.status = Status::Current;
    } else if (status == QLatin1String("unknown")) {
        result.status = isStrictVersion(result.latestVersion) && result.method == QLatin1String("source")
            ? Status::Unknown : Status::Error;
    } else if (status == QLatin1String("unsupported")) {
        result.status = Status::Unsupported;
    }
    return result;
}

UpdateChecker::UpdateChecker(QString program, QStringList arguments, QObject *parent)
    : QObject(parent)
    , m_program(std::move(program))
    , m_arguments(std::move(arguments))
    , m_initialTimer(new QTimer(this))
    , m_repeatTimer(new QTimer(this))
    , m_timeoutTimer(new QTimer(this))
{
    m_initialTimer->setSingleShot(true);
    m_timeoutTimer->setSingleShot(true);
    setIntervals(DefaultInitialDelayMs, DefaultRepeatIntervalMs, DefaultTimeoutMs);
    connect(m_initialTimer, &QTimer::timeout, this, &UpdateChecker::checkNow);
    connect(m_repeatTimer, &QTimer::timeout, this, &UpdateChecker::checkNow);
    connect(m_timeoutTimer, &QTimer::timeout, this, [this]() {
        if (m_process) {
            m_process->kill();
        }
    });
}

UpdateChecker::~UpdateChecker()
{
    if (m_process) {
        m_process->disconnect(this);
        m_process->kill();
        m_process->waitForFinished(1000);
    }
}

void UpdateChecker::setIntervals(int initialDelayMs, int repeatIntervalMs, int timeoutMs)
{
    m_initialTimer->setInterval(initialDelayMs);
    m_repeatTimer->setInterval(repeatIntervalMs);
    m_timeoutTimer->setInterval(timeoutMs);
}

void UpdateChecker::setEnabled(bool enabled)
{
    if (enabled == m_enabled) {
        return;
    }
    m_enabled = enabled;
    if (enabled) {
        m_initialTimer->start();
        m_repeatTimer->start();
    } else {
        m_initialTimer->stop();
        m_repeatTimer->stop();
    }
}

bool UpdateChecker::isEnabled() const
{
    return m_enabled;
}

bool UpdateChecker::isRunning() const
{
    return m_process != nullptr;
}

void UpdateChecker::checkNow()
{
    if (m_process) {
        return;
    }
    m_process = new QProcess(this);
    m_process->setProgram(m_program);
    m_process->setArguments(m_arguments);
    m_process->setStandardInputFile(QProcess::nullDevice());
    connect(m_process, &QProcess::finished, this, [this](int, QProcess::ExitStatus exitStatus) {
        UpdateCheckResult result;
        if (exitStatus == QProcess::NormalExit) {
            result = UpdateCheckResult::fromJson(m_process->readAllStandardOutput());
        } else {
            result.message = QStringLiteral("The update check did not finish.");
        }
        finish(result);
    });
    connect(m_process, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
        if (error == QProcess::FailedToStart) {
            UpdateCheckResult result;
            result.message = QStringLiteral("Could not run the update check.");
            finish(result);
        }
    });
    m_timeoutTimer->start();
    m_process->start();
}

void UpdateChecker::finish(const UpdateCheckResult &result)
{
    m_timeoutTimer->stop();
    if (m_process) {
        m_process->disconnect(this);
        m_process->deleteLater();
        m_process = nullptr;
    }
    emit checkFinished(result);
}
