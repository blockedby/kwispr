#pragma once

#include "runtime/ProcessRunner.h"
#include "ui/GlobalShortcut.h"
#include "ui/TrayController.h"

#include <QObject>
#include <QPointer>
#include <QString>
#include <memory>

class KStatusNotifierItem;
class KwisprController;
class SettingsDialog;
class MeetingDialog;
class ModelManager;
class UpdateChecker;
class UpdateDialog;
struct UpdateCheckResult;

class TrayApp : public QObject, public ITrayActions
{
    Q_OBJECT
public:
    explicit TrayApp(QString repoRoot,
                     QString cacheDir,
                     QObject *parent = nullptr,
                     std::unique_ptr<IGlobalShortcutBackend> shortcutBackend = {},
                     std::unique_ptr<ProcessRunner> recordingRunner = {});
    ~TrayApp() override;

    void toggleRecording() override;
    void openSettings() override;
    void openMeetings() override;
    void openAudioFiles() override;
    void startLocalStt() override;
    void stopLocalStt() override;
    void retryLastFailed() override;
    void quitApplication() override;
    void installUpdate() override;
    LocalSttState localSttState() const override;

    UpdateChecker *updateChecker() const;
    TrayController *controller() const;

private:
    void showTranscriptionDialog();
    void handleUpdateCheck(const UpdateCheckResult &result);

    QString m_repoRoot;
    QString m_cacheDir;
    std::unique_ptr<ProcessRunner> m_recordingRunner;
    std::unique_ptr<GlobalShortcutManager> m_globalShortcut;
    std::unique_ptr<TrayController> m_controller;
    KStatusNotifierItem *m_notifier = nullptr;
    QPointer<SettingsDialog> m_settingsDialog;
    QPointer<MeetingDialog> m_meetingDialog;
    UpdateChecker *m_updateChecker = nullptr;
    QPointer<UpdateDialog> m_updateDialog;
    QString m_notifiedUpdate;
    QString m_updateDetails;
    QString m_updateFingerprint;
    bool m_sourceUpdate = false;
};
