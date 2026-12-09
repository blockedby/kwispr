#include "runtime/UpdateChecker.h"
#include "ui/UpdateDialog.h"

#include <QFile>
#include <QPushButton>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest/QtTest>
#include <algorithm>

// Every "update program" here is a local shell script: no test touches the network.
class UpdateCheckerTest : public QObject
{
    Q_OBJECT
private slots:
    void parsesCheckStatuses();
    void rejectsMalformedAvailableVersion();
    void checkRunsProgramAndReportsResult();
    void enabledCheckerRunsAfterInitialDelayAndDisabledDoesNot();
    void hungCheckIsKilledAfterTimeout();
    void missingProgramReportsError();
    void dialogStreamsProgressAndSuccess();
    void launchCommandUsesOwnSystemdScopeWhenAvailable();
    void dialogReportsUpdaterThatDiesWithoutResult();

private:
    QString writeScript(const QTemporaryDir &dir, const QString &name, const QByteArray &body);
};

QString UpdateCheckerTest::writeScript(const QTemporaryDir &dir, const QString &name, const QByteArray &body)
{
    const QString path = dir.filePath(name);
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly)) {
        return {};
    }
    file.write("#!/bin/sh\n" + body);
    file.close();
    file.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner | QFileDevice::ExeOwner);
    return path;
}

void UpdateCheckerTest::parsesCheckStatuses()
{
    auto available = UpdateCheckResult::fromJson(
        R"({"status":"available","installed":"1.2.0","latest":"1.10.0","method":"pacman","message":"m"})");
    QCOMPARE(available.status, UpdateCheckResult::Status::Available);
    QCOMPARE(available.latestVersion, QStringLiteral("1.10.0"));
    QCOMPARE(available.installedVersion, QStringLiteral("1.2.0"));
    QCOMPARE(available.method, QStringLiteral("pacman"));

    QCOMPARE(UpdateCheckResult::fromJson(R"({"status":"current","latest":"1.2.0"})").status,
             UpdateCheckResult::Status::Current);
    QCOMPARE(UpdateCheckResult::fromJson(R"({"status":"unsupported"})").status,
             UpdateCheckResult::Status::Unsupported);
    QCOMPARE(UpdateCheckResult::fromJson(R"({"status":"unknown","method":"source","latest":"1.2.0"})").status,
             UpdateCheckResult::Status::Unknown);
    QCOMPARE(UpdateCheckResult::fromJson(R"({"status":"unknown","method":"source","latest":"bad"})").status,
             UpdateCheckResult::Status::Error);
    QCOMPARE(UpdateCheckResult::fromJson(R"({"status":"error","message":"offline"})").status,
             UpdateCheckResult::Status::Error);
    QCOMPARE(UpdateCheckResult::fromJson("not json").status, UpdateCheckResult::Status::Error);
}

void UpdateCheckerTest::rejectsMalformedAvailableVersion()
{
    for (const char *version : {"1.2", "01.2.3", "1.2.3 --evil", "1.2.3\n", ""}) {
        const QByteArray json = QByteArray(R"({"status":"available","latest":")") + version + R"("})";
        QCOMPARE(UpdateCheckResult::fromJson(json).status, UpdateCheckResult::Status::Error);
    }
}

void UpdateCheckerTest::checkRunsProgramAndReportsResult()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString args = dir.filePath(QStringLiteral("args"));
    const QString script = writeScript(dir, QStringLiteral("kwispr.sh"),
        "printf '%s\\n' \"$@\" > '" + args.toUtf8() + "'\n"
        "echo '{\"status\":\"available\",\"installed\":\"1.0.0\",\"latest\":\"1.1.0\",\"method\":\"deb\"}'\n");
    UpdateChecker checker(script, {QStringLiteral("update"), QStringLiteral("--check"), QStringLiteral("--json")});
    QSignalSpy spy(&checker, &UpdateChecker::checkFinished);
    checker.checkNow();
    QVERIFY(checker.isRunning());
    QVERIFY(spy.wait(5000));
    const auto result = spy.at(0).at(0).value<UpdateCheckResult>();
    QCOMPARE(result.status, UpdateCheckResult::Status::Available);
    QCOMPARE(result.latestVersion, QStringLiteral("1.1.0"));
    QFile recorded(args);
    QVERIFY(recorded.open(QIODevice::ReadOnly));
    QCOMPARE(recorded.readAll(), QByteArray("update\n--check\n--json\n"));
    QVERIFY(!checker.isRunning());
}

void UpdateCheckerTest::enabledCheckerRunsAfterInitialDelayAndDisabledDoesNot()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString script = writeScript(dir, QStringLiteral("kwispr.sh"), "echo '{\"status\":\"current\"}'\n");

    UpdateChecker disabled(script, {});
    disabled.setIntervals(10, 60000, 5000);
    QSignalSpy disabledSpy(&disabled, &UpdateChecker::checkFinished);
    QVERIFY(!disabled.isEnabled());
    QTest::qWait(200);
    QCOMPARE(disabledSpy.count(), 0);

    UpdateChecker enabled(script, {});
    enabled.setIntervals(10, 60000, 5000);
    QSignalSpy enabledSpy(&enabled, &UpdateChecker::checkFinished);
    enabled.setEnabled(true);
    QVERIFY(enabledSpy.wait(5000));
    QCOMPARE(enabledSpy.at(0).at(0).value<UpdateCheckResult>().status, UpdateCheckResult::Status::Current);

    enabled.setEnabled(false);
    QVERIFY(!enabled.isEnabled());
}

void UpdateCheckerTest::hungCheckIsKilledAfterTimeout()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString script = writeScript(dir, QStringLiteral("kwispr.sh"), "exec sleep 30\n");
    UpdateChecker checker(script, {});
    checker.setIntervals(60000, 60000, 200);
    QSignalSpy spy(&checker, &UpdateChecker::checkFinished);
    checker.checkNow();
    QVERIFY(spy.wait(5000));
    QCOMPARE(spy.at(0).at(0).value<UpdateCheckResult>().status, UpdateCheckResult::Status::Error);
}

void UpdateCheckerTest::missingProgramReportsError()
{
    UpdateChecker checker(QStringLiteral("/nonexistent/kwispr.sh"), {});
    QSignalSpy spy(&checker, &UpdateChecker::checkFinished);
    checker.checkNow();
    QVERIFY(spy.count() == 1 || spy.wait(5000));
    QCOMPARE(spy.at(0).at(0).value<UpdateCheckResult>().status, UpdateCheckResult::Status::Error);
    QVERIFY(!checker.isRunning());
}

void UpdateCheckerTest::dialogStreamsProgressAndSuccess()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString args = dir.filePath(QStringLiteral("args"));
    // Arguments: update --yes --version V --status-file FILE
    const QString script = writeScript(dir, QStringLiteral("kwispr.sh"),
        "printf '%s\\n' \"$@\" > '" + args.toUtf8() + "'\n"
        "status=\"$6\"\n"
        "echo '{\"phase\":\"downloading\",\"message\":\"Downloading kwispr\"}' >> \"$status\"\n"
        "sleep 0.3\n"
        "echo '{\"log\":\"pacman output\"}' >> \"$status\"\n"
        "echo '{\"ok\":true,\"message\":\"Kwispr 1.1.0 installed.\",\"version\":\"1.1.0\"}' >> \"$status\"\n");
    const QString statusFile = dir.filePath(QStringLiteral("cache/update-status.jsonl"));
    UpdateDialog dialog(script, QStringLiteral("1.1.0"), statusFile);
    dialog.setSourceUpdate(true);
    dialog.setExpectedInstall(QStringLiteral("test-fingerprint"));
    QSignalSpy spy(&dialog, &UpdateDialog::updateFinished);
    QVERIFY(dialog.start());
    QVERIFY(spy.wait(10000));
    QVERIFY(dialog.finished());
    QVERIFY(dialog.succeeded());
    const auto buttons = dialog.findChildren<QPushButton *>();
    auto restart = std::find_if(buttons.begin(), buttons.end(), [](const QPushButton *button) {
        return button->text() == QStringLiteral("Restart Kwispr");
    });
    QVERIFY(restart != buttons.end());
    QVERIFY(!(*restart)->isHidden());
    QSignalSpy restartSpy(&dialog, &UpdateDialog::restartRequested);
    (*restart)->click();
    QCOMPARE(restartSpy.count(), 1);
    QCOMPARE(spy.at(0).at(0).toBool(), true);
    QVERIFY(dialog.logText().contains(QStringLiteral("Downloading kwispr")));
    QVERIFY(dialog.logText().contains(QStringLiteral("pacman output")));
    QCOMPARE(dialog.statusText(), QStringLiteral("Kwispr 1.1.0 installed."));
    QFile recorded(args);
    QVERIFY(recorded.open(QIODevice::ReadOnly));
    QCOMPARE(QString::fromUtf8(recorded.readAll()).split(QLatin1Char('\n'), Qt::SkipEmptyParts),
             UpdateDialog::updateArguments(QStringLiteral("1.1.0"), statusFile)
                 + QStringList({QStringLiteral("--allow-package-install"), QStringLiteral("--expected-install"), QStringLiteral("test-fingerprint")}));
}

void UpdateCheckerTest::launchCommandUsesOwnSystemdScopeWhenAvailable()
{
    const QStringList direct = UpdateDialog::launchCommand(QStringLiteral("/p/kwispr.sh"), QStringLiteral("1.2.3"),
                                                           QStringLiteral("/c/s.jsonl"), QString());
    QCOMPARE(direct, QStringList({QStringLiteral("/p/kwispr.sh"), QStringLiteral("update"), QStringLiteral("--yes"),
                                  QStringLiteral("--version"), QStringLiteral("1.2.3"),
                                  QStringLiteral("--status-file"), QStringLiteral("/c/s.jsonl")}));
    const QStringList scoped = UpdateDialog::launchCommand(QStringLiteral("/p/kwispr.sh"), QStringLiteral("1.2.3"),
                                                           QStringLiteral("/c/s.jsonl"), QStringLiteral("/usr/bin/systemd-run"));
    QCOMPARE(scoped.mid(0, 6), QStringList({QStringLiteral("/usr/bin/systemd-run"), QStringLiteral("--user"),
                                            QStringLiteral("--scope"), QStringLiteral("--quiet"),
                                            QStringLiteral("--collect"), QStringLiteral("--")}));
    QCOMPARE(scoped.mid(6), direct);
}

void UpdateCheckerTest::dialogReportsUpdaterThatDiesWithoutResult()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString script = writeScript(dir, QStringLiteral("kwispr.sh"),
        "echo '{\"phase\":\"checking\",\"message\":\"Checking\"}' >> \"$6\"\nexit 1\n");
    UpdateDialog dialog(script, QStringLiteral("1.1.0"), dir.filePath(QStringLiteral("status.jsonl")));
    QSignalSpy spy(&dialog, &UpdateDialog::updateFinished);
    QVERIFY(dialog.start());
    QVERIFY(spy.wait(10000));
    QVERIFY(!dialog.succeeded());
    QVERIFY(dialog.logText().contains(QStringLiteral("Checking")));
    QVERIFY(dialog.statusText().contains(QStringLiteral("without reporting")));
}

QTEST_MAIN(UpdateCheckerTest)
#include "update_checker_test.moc"
