#include "ui/TrayController.h"

#include <QtTest/QtTest>
#include <QAction>
#include <QMenu>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QFile>

class FakeTrayActions : public ITrayActions {
public:
    int toggleCalls = 0;
    int settingsCalls = 0;
    int meetingCalls = 0;
    int audioFileCalls = 0;
    int startCalls = 0;
    int stopCalls = 0;
    int retryCalls = 0;
    int quitCalls = 0;
    LocalSttState state = LocalSttState::Stopped;

    void toggleRecording() override { ++toggleCalls; }
    void openSettings() override { ++settingsCalls; }
    void openMeetings() override { ++meetingCalls; }
    void openAudioFiles() override { ++audioFileCalls; }
    void startLocalStt() override { ++startCalls; state = LocalSttState::Healthy; }
    void stopLocalStt() override { ++stopCalls; state = LocalSttState::Stopped; }
    void retryLastFailed() override { ++retryCalls; }
    void quitApplication() override { ++quitCalls; }
    void installUpdate() override { ++updateCalls; }
    int updateCalls = 0;
    LocalSttState localSttState() const override { return state; }
};

class TrayControllerTest : public QObject {
    Q_OBJECT
private slots:
    void menuContainsRequiredActions();
    void actionsCallInjectedServices();
    void retryEnabledOnlyWhenLastFailedExists();
    void localSttActionsReflectStatus();
    void recordingMeetingHasVisibleTrayLabel();
    void updateEntryAppearsOnlyWhenAvailable();
};

static QAction *actionByText(QMenu *menu, const QString &text)
{
    for (QAction *action : menu->actions()) {
        if (action->text() == text) {
            return action;
        }
    }
    return nullptr;
}

void TrayControllerTest::menuContainsRequiredActions()
{
    QTemporaryDir cacheDir;
    QVERIFY(cacheDir.isValid());
    FakeTrayActions actions;
    TrayController controller(&actions, cacheDir.path());
    QMenu *menu = controller.menu();

    QVERIFY(actionByText(menu, QStringLiteral("Toggle Recording")));
    auto *meetings = actionByText(menu, QStringLiteral("Meetings…"));
    auto *files = actionByText(menu, QStringLiteral("Audio && video files…"));
    QVERIFY(meetings);
    QVERIFY(files);
    const auto entries = menu->actions();
    const int meetingIndex = entries.indexOf(meetings);
    QVERIFY(meetingIndex > 0);
    QVERIFY(meetingIndex + 2 < entries.size());
    QVERIFY(entries.at(meetingIndex - 1)->isSeparator());
    QCOMPARE(entries.at(meetingIndex + 1), files);
    QVERIFY(entries.at(meetingIndex + 2)->isSeparator());
    QVERIFY(actionByText(menu, QStringLiteral("Settings")));
    QVERIFY(actionByText(menu, QStringLiteral("Start Local STT")));
    QVERIFY(actionByText(menu, QStringLiteral("Stop Local STT")));
    QVERIFY(actionByText(menu, QStringLiteral("Manage Local Models")));
    QVERIFY(!actionByText(menu, QStringLiteral("Download/Verify Models")));
    QVERIFY(actionByText(menu, QStringLiteral("Retry Last Failed")));
    QVERIFY(actionByText(menu, QStringLiteral("Quit")));
}

void TrayControllerTest::actionsCallInjectedServices()
{
    QTemporaryDir cacheDir;
    QVERIFY(cacheDir.isValid());
    QFile lastFailed(cacheDir.filePath(QStringLiteral("last-failed.txt")));
    QVERIFY(lastFailed.open(QIODevice::WriteOnly));
    lastFailed.write("retry");
    lastFailed.close();

    FakeTrayActions actions;
    TrayController controller(&actions, cacheDir.path());
    QMenu *menu = controller.menu();

    actionByText(menu, QStringLiteral("Toggle Recording"))->trigger();
    actionByText(menu, QStringLiteral("Meetings…"))->trigger();
    actionByText(menu, QStringLiteral("Audio && video files…"))->trigger();
    actionByText(menu, QStringLiteral("Settings"))->trigger();
    actionByText(menu, QStringLiteral("Start Local STT"))->trigger();
    actionByText(menu, QStringLiteral("Stop Local STT"))->trigger();
    actionByText(menu, QStringLiteral("Manage Local Models"))->trigger();
    actionByText(menu, QStringLiteral("Retry Last Failed"))->trigger();
    actionByText(menu, QStringLiteral("Quit"))->trigger();

    QCOMPARE(actions.toggleCalls, 1);
    QCOMPARE(actions.meetingCalls, 1);
    QCOMPARE(actions.audioFileCalls, 1);
    QCOMPARE(actions.settingsCalls, 2);
    QCOMPARE(actions.startCalls, 1);
    QCOMPARE(actions.stopCalls, 1);
    QCOMPARE(actions.retryCalls, 1);
    QCOMPARE(actions.quitCalls, 1);
}

void TrayControllerTest::retryEnabledOnlyWhenLastFailedExists()
{
    QTemporaryDir cacheDir;
    QVERIFY(cacheDir.isValid());
    FakeTrayActions actions;
    TrayController controller(&actions, cacheDir.path());

    QAction *retry = actionByText(controller.menu(), QStringLiteral("Retry Last Failed"));
    QVERIFY(retry);
    QVERIFY(!retry->isEnabled());

    QFile lastFailed(cacheDir.filePath(QStringLiteral("last-failed.txt")));
    QVERIFY(lastFailed.open(QIODevice::WriteOnly));
    lastFailed.write("retry");
    lastFailed.close();
    controller.refreshState();
    QVERIFY(retry->isEnabled());
}

void TrayControllerTest::localSttActionsReflectStatus()
{
    QTemporaryDir cacheDir;
    QVERIFY(cacheDir.isValid());
    FakeTrayActions actions;
    actions.state = LocalSttState::Stopped;
    TrayController controller(&actions, cacheDir.path());

    QAction *start = actionByText(controller.menu(), QStringLiteral("Start Local STT"));
    QAction *stop = actionByText(controller.menu(), QStringLiteral("Stop Local STT"));
    QVERIFY(start->isEnabled());
    QVERIFY(!stop->isEnabled());

    actions.state = LocalSttState::Healthy;
    controller.refreshState();
    QVERIFY(!start->isEnabled());
    QVERIFY(stop->isEnabled());
}

void TrayControllerTest::recordingMeetingHasVisibleTrayLabel()
{
    QTemporaryDir cacheDir;
    FakeTrayActions actions;
    TrayController controller(&actions, cacheDir.path());
    controller.setMeetingState(QStringLiteral("recording"));
    auto *meetingAction = actionByText(controller.menu(), QStringLiteral("Meetings — Recording…"));
    QVERIFY(meetingAction);
    meetingAction->trigger();
    QCOMPARE(actions.meetingCalls, 1);
    controller.setMeetingState(QStringLiteral("complete"));
    QVERIFY(actionByText(controller.menu(), QStringLiteral("Meetings…")));
}

void TrayControllerTest::updateEntryAppearsOnlyWhenAvailable()
{
    QTemporaryDir cacheDir;
    QVERIFY(cacheDir.isValid());
    FakeTrayActions actions;
    TrayController controller(&actions, cacheDir.path());
    QMenu *menu = controller.menu();
    QAction *first = menu->actions().first();
    QVERIFY(!first->isVisible());
    QVERIFY(!menu->actions().at(1)->isVisible());

    controller.setAvailableUpdate(QStringLiteral("1.4.0"));
    QAction *update = actionByText(menu, QStringLiteral("Update to v1.4.0"));
    QVERIFY(update);
    QCOMPARE(menu->actions().first(), update);
    QVERIFY(update->isVisible());
    QVERIFY(menu->actions().at(1)->isSeparator());
    QVERIFY(menu->actions().at(1)->isVisible());
    QCOMPARE(controller.availableUpdate(), QStringLiteral("1.4.0"));
    update->trigger();
    QCOMPARE(actions.updateCalls, 1);

    controller.setAvailableUpdate(QString());
    QVERIFY(!update->isVisible());
    QVERIFY(controller.availableUpdate().isEmpty());
}

QTEST_MAIN(TrayControllerTest)
#include "tray_controller_test.moc"
