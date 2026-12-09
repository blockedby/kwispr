#include "ui/TrayApp.h"

#include "config/KwisprSettings.h"
#include "config/EnvFile.h"
#include "models/ModelCatalog.h"
#include "models/ModelManager.h"
#include "runtime/KwisprController.h"
#include "runtime/LocalSttClient.h"
#include "runtime/ProcessRunner.h"
#include "runtime/RetryState.h"
#include "ui/GlobalShortcut.h"
#include "ui/SettingsDialog.h"
#include "ui/MeetingDialog.h"

#include <KStatusNotifierItem>

#include <QAction>
#include <QApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QMessageBox>
#include <QStandardPaths>
#include <QUrl>

namespace {
QString configFilePath()
{
    const QString overridePath = qEnvironmentVariable("KWISPR_CONFIG_FILE").trimmed();
    if (!overridePath.isEmpty()) {
        return QFileInfo(overridePath).absoluteFilePath();
    }
    return QDir(QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation))
        .filePath(QStringLiteral("kwispr/config.env"));
}

// install.sh writes the unit to ~/.config/systemd/user; native packages ship
// it in the system user-unit directories, where systemctl --user finds it too.
bool localSttServiceInstalled()
{
    const QString unit = QStringLiteral("systemd/user/kwispr-local-stt.service");
    const QStringList candidates{
        QDir(QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation)).filePath(unit),
        QStringLiteral("/etc/") + unit,
        QStringLiteral("/usr/lib/") + unit,
    };
    for (const QString &path : candidates) {
        if (QFileInfo::exists(path)) {
            return true;
        }
    }
    return false;
}

void loadConfigWithLegacyMigration(EnvFile *env, const QString &configPath, const QString &legacyPath)
{
    if (env->load(configPath)) {
        return;
    }
    if (!QFileInfo::exists(legacyPath) || !env->load(legacyPath)) {
        return;
    }

    QDir().mkpath(QFileInfo(configPath).absolutePath());
    env->save(configPath);
}
}

TrayApp::TrayApp(QString repoRoot,
                 QString cacheDir,
                 QObject *parent,
                 std::unique_ptr<IGlobalShortcutBackend> shortcutBackend,
                 std::unique_ptr<ProcessRunner> recordingRunner)
    : QObject(parent)
    , m_repoRoot(std::move(repoRoot))
    , m_cacheDir(std::move(cacheDir))
    , m_recordingRunner(recordingRunner ? std::move(recordingRunner)
                                        : std::make_unique<ProcessRunner>())
    , m_globalShortcut(std::make_unique<GlobalShortcutManager>(this, std::move(shortcutBackend)))
    , m_controller(std::make_unique<TrayController>(this, m_cacheDir, this))
    , m_notifier(new KStatusNotifierItem(QStringLiteral("org.kwispr.KdeWhisper"), this))
{
    m_notifier->setTitle(QStringLiteral("KDE Whisper"));
    m_notifier->setIconByName(QStringLiteral("audio-input-microphone"));
    m_notifier->setCategory(KStatusNotifierItem::ApplicationStatus);
    m_notifier->setContextMenu(m_controller->menu());
    m_notifier->setStatus(KStatusNotifierItem::Active);

    connect(m_globalShortcut->action(), &QAction::triggered,
            this, &TrayApp::toggleRecording);
}

TrayApp::~TrayApp()
{
    delete m_meetingDialog;
}

void TrayApp::openMeetings()
{
    showTranscriptionDialog();
    m_meetingDialog->showMeetings();
}

void TrayApp::openAudioFiles()
{
    showTranscriptionDialog();
    m_meetingDialog->showAudioFiles();
}

void TrayApp::showTranscriptionDialog()
{
    if (!m_meetingDialog) {
        m_meetingDialog = new MeetingDialog(m_repoRoot, configFilePath());
        connect(m_meetingDialog, &MeetingDialog::meetingStateChanged, this, [this](const QString &state) {
            m_controller->setMeetingState(state);
            const bool recording = m_meetingDialog && m_meetingDialog->recordingActive();
            m_notifier->setTitle(recording ? QStringLiteral("KDE Whisper — Meeting recording") : QStringLiteral("KDE Whisper"));
            m_notifier->setIconByName(recording ? QStringLiteral("media-record") : QStringLiteral("audio-input-microphone"));
        });
    }
    if (m_meetingDialog->isMinimized()) {
        m_meetingDialog->setWindowState(m_meetingDialog->windowState() & ~Qt::WindowMinimized);
    }
    m_meetingDialog->show();
    m_meetingDialog->raise();
    m_meetingDialog->activateWindow();
}

void TrayApp::toggleRecording()
{
    KwisprController controller(m_repoRoot, m_recordingRunner.get());
    const ProcessResult result = controller.toggleRecording();
    if (result.exitCode != 0) {
        QMessageBox::warning(nullptr, QStringLiteral("KDE Whisper"), result.stderrText.isEmpty() ? QStringLiteral("Toggle recording failed.") : result.stderrText);
    }
}

void TrayApp::openSettings()
{
    if (m_settingsDialog) {
        if (m_settingsDialog->isMinimized()) {
            m_settingsDialog->setWindowState(m_settingsDialog->windowState() & ~Qt::WindowMinimized);
        }
        m_settingsDialog->show();
        m_settingsDialog->raise();
        m_settingsDialog->activateWindow();
        return;
    }

    const QString envPath = configFilePath();
    EnvFile env;
    loadConfigWithLegacyMigration(&env, envPath, m_repoRoot + QStringLiteral("/.env"));
    KwisprSettings settings = KwisprSettings::fromEnv(env);
    const QString resolvedModelDir = settings.resolvedModelDir();
    settings.modelDir = resolvedModelDir;
    const QString catalogPath = m_repoRoot + QStringLiteral("/models/local-stt-catalog.json");
    const ModelCatalog catalog = ModelCatalog::load(catalogPath);

    ProcessRunner runner;
    ModelManager modelManager(m_repoRoot, catalogPath, resolvedModelDir, &runner);
    const QMap<QString, bool> statusById = modelManager.listInstalledStatus();
    QStringList installedModelIds;
    for (auto it = statusById.cbegin(); it != statusById.cend(); ++it) {
        if (it.value()) {
            installedModelIds.append(it.key());
        }
    }

    const bool localRuntimeInstalled = localSttServiceInstalled();
    QString previousLocalSttDevice = settings.localSttDevice;
    QString previousLocalSttHost = settings.localSttHost;
    int previousLocalSttPort = settings.localSttPort;
    SettingsDialog dialog(settings, catalog, installedModelIds, &env, &modelManager,
                          localRuntimeInstalled, m_globalShortcut.get());
    m_settingsDialog = &dialog;
    connect(&dialog, &SettingsDialog::settingsSaved, this,
            [this, &env, envPath, localRuntimeInstalled, previousLocalSttHost, previousLocalSttPort, previousLocalSttDevice](const KwisprSettings &savedSettings) mutable {
        QDir().mkpath(QFileInfo(envPath).absolutePath());
        if (!env.save(envPath)) {
            QMessageBox::warning(nullptr,
                                 QStringLiteral("KDE Whisper"),
                                 QStringLiteral("Could not save settings to %1: %2")
                                     .arg(envPath, env.errorString()));
            return;
        }
        const bool serverChanged = savedSettings.localSttHost != previousLocalSttHost
            || savedSettings.localSttPort != previousLocalSttPort
            || savedSettings.localSttDevice != previousLocalSttDevice;
        if (localRuntimeInstalled && serverChanged) {
            ProcessRunner restartRunner;
            const ProcessResult result = restartRunner.run(
                QStringLiteral("systemctl"),
                {QStringLiteral("--user"), QStringLiteral("restart"), QStringLiteral("kwispr-local-stt.service")});
            if (result.exitCode != 0) {
                QMessageBox::warning(nullptr, QStringLiteral("KDE Whisper"),
                                     result.stderrText.isEmpty() ? QStringLiteral("Local STT settings saved, but the service could not be restarted.")
                                                                  : result.stderrText);
            } else {
                QMessageBox::information(nullptr, QStringLiteral("KDE Whisper"),
                                         QStringLiteral("Local STT server settings applied and the service restarted."));
            }
        }
        previousLocalSttDevice = savedSettings.localSttDevice;
        previousLocalSttHost = savedSettings.localSttHost;
        previousLocalSttPort = savedSettings.localSttPort;
        m_controller->refreshState();
    });
    dialog.exec();
    m_settingsDialog.clear();
}

void TrayApp::startLocalStt()
{
    ProcessRunner runner;
    const ProcessResult result = runner.run(
        QStringLiteral("systemctl"),
        {QStringLiteral("--user"), QStringLiteral("start"), QStringLiteral("kwispr-local-stt.service")});
    if (result.exitCode != 0) {
        QMessageBox::warning(
            nullptr,
            QStringLiteral("KDE Whisper"),
            result.stderrText.isEmpty()
                ? QStringLiteral("Failed to start local STT. Install the local runtime first.")
                : result.stderrText);
    }
    m_controller->refreshState();
}

void TrayApp::stopLocalStt()
{
    ProcessRunner runner;
    const ProcessResult result = runner.run(
        QStringLiteral("systemctl"),
        {QStringLiteral("--user"), QStringLiteral("stop"), QStringLiteral("kwispr-local-stt.service")});
    if (result.exitCode != 0) {
        QMessageBox::warning(nullptr,
                             QStringLiteral("KDE Whisper"),
                             result.stderrText.isEmpty() ? QStringLiteral("Failed to stop local STT.")
                                                         : result.stderrText);
    }
    m_controller->refreshState();
}

void TrayApp::retryLastFailed()
{
    const QString statePath = m_cacheDir + QStringLiteral("/last-failed.txt");
    QFile stateFile(statePath);
    if (!stateFile.open(QIODevice::ReadOnly | QIODevice::Text)) {
        QMessageBox::warning(nullptr, QStringLiteral("KDE Whisper"), QStringLiteral("No failed recording is available to retry."));
        return;
    }

    const QString wavPath = retryWavPathFromState(QString::fromUtf8(stateFile.readAll()));

    ProcessRunner runner;
    KwisprController controller(m_repoRoot, &runner);
    const ProcessResult result = controller.retry(wavPath);
    if (result.exitCode != 0) {
        QMessageBox::warning(nullptr, QStringLiteral("KDE Whisper"), result.stderrText.isEmpty() ? QStringLiteral("Retry failed.") : result.stderrText);
    }
    m_controller->refreshState();
}

void TrayApp::quitApplication()
{
    if (m_meetingDialog && m_meetingDialog->recordingActive()) {
        openMeetings();
        QMessageBox::information(m_meetingDialog, QStringLiteral("Meeting recording"),
                                 QStringLiteral("Stop the meeting recording before quitting Kwispr."));
        return;
    }
    if (m_meetingDialog && m_meetingDialog->audioFilesPending()) {
        openAudioFiles();
        QMessageBox::information(m_meetingDialog, QStringLiteral("Media transcription"),
                                 QStringLiteral("Audio or video files are still being transcribed. Wait for the queue to finish before quitting Kwispr."));
        return;
    }
    qApp->quit();
}

LocalSttState TrayApp::localSttState() const
{
    EnvFile env;
    KwisprSettings settings;
    const QString envPath = configFilePath();
    if (env.load(envPath)) {
        settings = KwisprSettings::fromEnv(env);
    }
    LocalSttClient client(settings.localSttHealthUrl());
    return client.checkHealth(500).state;
}
