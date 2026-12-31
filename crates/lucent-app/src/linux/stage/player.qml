// Lucent Stage's window on Linux: Qt's own browser over every screen, or behind the windows.
// Lucent writes the words between @ signs, starts this file and answers it over a local address only the two know.
import QtQml
import QtQuick
import QtQuick.Window
import QtWebEngine
import org.kde.layershell as Shell

QtObject {
    id: root
    readonly property string lucent: "http://127.0.0.1:@PORT@/@KEY@/"
    readonly property bool wall: @WALL@
    property string page: ""
    property var said: []
    property bool saying: false

    readonly property WebEngineProfile kept: WebEngineProfile {
        storageName: "lucent-stage"
        persistentStoragePath: "@STORE@"
        cachePath: "@STORE@/cache"
        offTheRecord: false
    }

    // The same page on every screen; what Lucent tells goes to all of them.
    readonly property Instantiator screens: Instantiator {
        model: root.page ? Qt.application.screens : []
        delegate: Window {
            id: one
            required property var modelData
            property bool ready: false
            // The screen the pointer was on has the keyboard first.
            readonly property bool first: modelData.name === "@SCREEN@"

            title: "Lucent Obsidian"
            color: "transparent"
            visible: false
            flags: root.wall ? Qt.FramelessWindowHint | Qt.WindowTransparentForInput : Qt.FramelessWindowHint

            function tell(what) {
                if (ready)
                    view.runJavaScript("window.lucentTells(" + JSON.stringify(what) + ")");
            }

            function appear() {
                if (root.wall)
                    one.visible = true;
                else
                    one.showFullScreen();
                if (first) {
                    one.requestActivate();
                    view.forceActiveFocus();
                }
            }

            WebEngineView {
                id: view
                anchors.fill: parent
                profile: root.kept
                audioMuted: true
                backgroundColor: "transparent"
                settings.playbackRequiresUserGesture: false
                settings.javascriptCanOpenWindows: false
                settings.showScrollBars: false
                onContextMenuRequested: request => request.accepted = true
                // The page stays the page: no link leads this window elsewhere.
                onNavigationRequested: request => {
                    if (request.isMainFrame && !request.url.toString().startsWith("data:") && !request.url.toString().startsWith("@ORIGIN@"))
                        request.reject();
                }
                // The page speaks through the console, after a word only it knows.
                onJavaScriptConsoleMessage: (level, message) => {
                    if (message.startsWith("@KEY@ "))
                        root.heard(one, message.slice("@KEY@ ".length));
                }
                onRenderProcessTerminated: Qt.quit()
            }

            Component.onCompleted: {
                one.screen = modelData;
                // Qt takes the screen its place is on.
                one.x = modelData.virtualX;
                one.y = modelData.virtualY;
                one.width = modelData.width;
                one.height = modelData.height;
                if (root.wall) {
                    const s = one.Shell.Window;
                    s.layer = Shell.Window.LayerBackground;
                    s.anchors = Shell.Window.AnchorTop | Shell.Window.AnchorBottom | Shell.Window.AnchorLeft | Shell.Window.AnchorRight;
                    s.exclusionZone = -1;
                    s.keyboardInteractivity = Shell.Window.KeyboardInteractivityNone;
                    s.scope = "lucent-obsidian-stage";
                }
                view.loadHtml(root.page, "@ORIGIN@/index.html?lang=@LANG@");
            }
        }
    }

    function each(what) {
        for (let i = 0; i < screens.count; i++)
            if (screens.objectAt(i))
                what(screens.objectAt(i));
    }

    function heard(from, what) {
        if (what === "ready") {
            // Lucent tells a song once: when all of them listen (again so for a screen that comes later).
            from.ready = true;
            let all = true;
            each(w => all = all && w.ready);
            if (all)
                say(what);
        } else if (what === "leaving") {
            // Closed on one screen: the others fade out with it.
            each(w => {
                if (w !== from)
                    w.tell({ close: true });
            });
        } else {
            say(what);
        }
    }

    // One at a time, in order.
    function say(what) {
        if (what !== undefined)
            said.push(what);
        if (saying || !said.length)
            return;
        saying = true;
        const r = new XMLHttpRequest();
        r.onreadystatechange = () => {
            if (r.readyState !== XMLHttpRequest.DONE)
                return;
            saying = false;
            say();
        };
        r.open("POST", lucent + "say");
        r.send(said.shift());
    }

    function hear() {
        const r = new XMLHttpRequest();
        r.onreadystatechange = () => {
            if (r.readyState !== XMLHttpRequest.DONE)
                return;
            // Lucent is gone, or done with this player.
            if (r.status !== 200)
                return Qt.quit();
            for (const m of JSON.parse(r.responseText)) {
                if (m.show)
                    each(w => w.appear());
                else
                    each(w => w.tell(m.tell));
            }
            hear();
        };
        r.open("GET", lucent + "next");
        r.send();
    }

    Component.onCompleted: {
        const r = new XMLHttpRequest();
        r.onreadystatechange = () => {
            if (r.readyState === XMLHttpRequest.DONE)
                root.page = r.responseText;
        };
        r.open("GET", lucent + "page");
        r.send();
        hear();
    }
}
