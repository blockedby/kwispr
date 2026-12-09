#pragma once

#include "runtime/LocalSttClient.h"

#include <QObject>
#include <QString>

class QAction;
class QMenu;

class ITrayActions
{
public:
    virtual ~ITrayActions() = default;

    virtual void toggleRecording() = 0;
    virtual void openSettings() = 0;
    virtual void openMeetings() = 0;
    virtual void openAudioFiles() = 0;
    virtual void startLocalStt() = 0;
    virtual void stopLocalStt() = 0;
    virtual void retryLastFailed() = 0;
    virtual void quitApplication() = 0;
    virtual void installUpdate() = 0;
    virtual LocalSttState localSttState() const = 0;
};

class TrayController : public QObject
{
    Q_OBJECT
public:
    explicit TrayController(ITrayActions *actions, QString cacheDir, QObject *parent = nullptr);
    ~TrayController() override;

    QMenu *menu() const;
    void refreshState();
    void setMeetingState(const QString &state);
    // Shows "Update to vX.Y.Z" at the top of the menu; an empty version hides it.
    void setAvailableUpdate(const QString &version);
    QString availableUpdate() const;

private:
    QAction *addAction(const QString &text, void (ITrayActions::*method)());
    bool hasLastFailed() const;

    ITrayActions *m_actions;
    QString m_cacheDir;
    QMenu *m_menu = nullptr;
    QAction *m_startLocalSttAction = nullptr;
    QAction *m_stopLocalSttAction = nullptr;
    QAction *m_retryLastFailedAction = nullptr;
    QAction *m_meetingsAction = nullptr;
    QAction *m_updateAction = nullptr;
    QAction *m_updateSeparator = nullptr;
    QString m_availableUpdate;
};
