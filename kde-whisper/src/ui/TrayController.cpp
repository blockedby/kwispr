#include "ui/TrayController.h"

#include <QAction>
#include <QFileInfo>
#include <QMenu>

TrayController::TrayController(ITrayActions *actions, QString cacheDir, QObject *parent)
    : QObject(parent)
    , m_actions(actions)
    , m_cacheDir(std::move(cacheDir))
    , m_menu(new QMenu())
{
    addAction(QStringLiteral("Toggle Recording"), &ITrayActions::toggleRecording);
    m_menu->addSeparator();
    m_meetingsAction = addAction(tr("Meetings…"), &ITrayActions::openMeetings);
    addAction(tr("Audio && video files…"), &ITrayActions::openAudioFiles);
    m_menu->addSeparator();
    addAction(QStringLiteral("Settings"), &ITrayActions::openSettings);
    m_menu->addSeparator();
    m_startLocalSttAction = addAction(QStringLiteral("Start Local STT"), &ITrayActions::startLocalStt);
    m_stopLocalSttAction = addAction(QStringLiteral("Stop Local STT"), &ITrayActions::stopLocalStt);
    addAction(QStringLiteral("Manage Local Models"), &ITrayActions::openSettings);
    m_retryLastFailedAction = addAction(QStringLiteral("Retry Last Failed"), &ITrayActions::retryLastFailed);
    m_menu->addSeparator();
    addAction(QStringLiteral("Quit"), &ITrayActions::quitApplication);

    m_updateAction = new QAction(QIcon::fromTheme(QStringLiteral("system-software-update")), QString(), m_menu);
    m_updateAction->setVisible(false);
    connect(m_updateAction, &QAction::triggered, this, [this]() {
        if (m_actions) {
            m_actions->installUpdate();
        }
    });
    QAction *first = m_menu->actions().value(0);
    m_menu->insertAction(first, m_updateAction);
    m_updateSeparator = m_menu->insertSeparator(first);
    m_updateSeparator->setVisible(false);
    refreshState();
}

TrayController::~TrayController()
{
    delete m_menu;
}

QMenu *TrayController::menu() const
{
    return m_menu;
}

void TrayController::setMeetingState(const QString &state)
{
    const bool recording = state == QStringLiteral("recording") || state == QStringLiteral("starting") || state == QStringLiteral("stopping");
    m_meetingsAction->setText(recording ? tr("Meetings — Recording…") : tr("Meetings…"));
    m_meetingsAction->setIcon(recording ? QIcon::fromTheme(QStringLiteral("media-record")) : QIcon());
}

void TrayController::setAvailableUpdate(const QString &version)
{
    m_availableUpdate = version;
    m_updateAction->setText(version.isEmpty() ? QString() : tr("Update to v%1").arg(version));
    m_updateAction->setVisible(!version.isEmpty());
    m_updateSeparator->setVisible(!version.isEmpty());
}

QString TrayController::availableUpdate() const
{
    return m_availableUpdate;
}

void TrayController::refreshState()
{
    if (m_retryLastFailedAction) {
        m_retryLastFailedAction->setEnabled(hasLastFailed());
    }

    const bool localRunning = m_actions && m_actions->localSttState() == LocalSttState::Healthy;
    if (m_startLocalSttAction) {
        m_startLocalSttAction->setEnabled(!localRunning);
    }
    if (m_stopLocalSttAction) {
        m_stopLocalSttAction->setEnabled(localRunning);
    }
}

QAction *TrayController::addAction(const QString &text, void (ITrayActions::*method)())
{
    QAction *action = m_menu->addAction(text);
    connect(action, &QAction::triggered, this, [this, method]() {
        if (m_actions) {
            (m_actions->*method)();
            refreshState();
        }
    });
    return action;
}

bool TrayController::hasLastFailed() const
{
    return QFileInfo::exists(m_cacheDir + QStringLiteral("/last-failed.txt"));
}
