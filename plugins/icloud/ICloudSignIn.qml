import QtQuick
import Pinhole.Plugin

// Signing in to an Apple ID, over the window: the Apple ID and password (or
// none, when icloudpd is signed in to that Apple ID here), then the code
// Apple sends to the person's devices, in six boxes that go on by
// themselves after the sixth digit. Signed in, the Apple ID is added and
// its photos shown (pinhole.sources.signIn, submitCode). Shown in a
// PluginView (Main.qml), which start()s it as it opens.
Item {
    id: root
    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("Sign in to iCloud")
    Accessible.ignored: !shown
    // Its PluginView.
    property var view
    readonly property bool shown: view ? view.shown : false
    // Filled in already: signing in again to an Apple ID added before.
    property string appleId

    // "" (nothing under way), "busy" (Apple is asked), "needs_code"; and
    // what went wrong, said for people.
    property string stage: ""
    property string error: ""
    readonly property bool busy: stage === "busy"
    readonly property bool needsCode: stage === "needs_code"
    // Past the password: the code is what is asked for.
    property bool codeStage: false
    // The password asked for though icloudpd is signed in here: its
    // session was not taken (run out).
    property bool withPassword: false
    readonly property bool fromIcloudpd: !codeStage && !withPassword && icloudpdHas(account.text)
    readonly property bool ready: account.text.indexOf("@") > 0 && (fromIcloudpd || password.text !== "")

    // Local password managers detected on this computer: [{ id, name, mode }].
    property var managers: []
    // Waiting on a password manager now: its name ("1Password", "Bitwarden").
    property string fillingFrom: ""
    readonly property bool filling: fillingFrom !== ""
    // Quiet status from the password manager (not an Apple sign-in error).
    property string passwordNote: ""
    // Several Apple/iCloud logins found: the person picks one.
    property var passwordChoices: []
    property string passwordChoicesManager: ""
    // Quick Access offered after an empty search in 1Password CLI.
    property bool canOpenQuickAccess: false
    readonly property bool showPasswordManagers: !codeStage && !fromIcloudpd && managers.length > 0

    // Whether icloudpd is signed in to this Apple ID here, so no password is
    // needed: its session files are named after the Apple ID with only
    // letters, digits and _ kept (discover's icloudpd).
    function icloudpdHas(id) {
        const stem = id.trim().replace(/[^A-Za-z0-9_]/g, "")
        const known = pinhole.sources.discovered.icloud?.icloudpd ?? []
        return stem !== "" && id.indexOf("@") >= 0 && known.indexOf(stem) >= 0
    }
    // What each of the sign-in provider's codes means for the person
    // signing in.
    function said(code) {
        switch (code) {
        case "": return ""
        case "wrong_password": return qsTr("Apple did not accept that Apple ID or password.")
        case "wrong_code": return qsTr("That code did not work. The newest one Apple sent is the one to type.")
        case "try_again": return qsTr("Apple's sign-in did not go through this time. Try again in a moment.")
        case "rate_limited": return qsTr("Apple refused to start the sign-in. Try once more in half an hour; if it is refused again, update Pinhole.")
        case "needs_sign_in": return qsTr("icloudpd's sign-in for this Apple ID has run out. Sign in with the password instead.")
        case "unavailable": return qsTr("iCloud cannot be reached. Is this computer online?")
        case "read_only": return qsTr("This library is only being looked at here: sign in from a window of your own library.")
        case "turned_off": return qsTr("iCloud is turned off: turn it on in the side panel (Tab), under Plugins.")
        }
        return qsTr("Signing in did not work (%1).").arg(code)
    }
    function settle(stage, code) {
        root.stage = stage
        root.error = said(code || "")
    }
    function clearPasswordManager() {
        unlocking.cancel()
        fillingFrom = ""
        passwordNote = ""
        passwordChoices = []
        passwordChoicesManager = ""
        canOpenQuickAccess = false
    }
    function cancel() {
        asking.cancel()
        detecting.cancel()
        clearPasswordManager()
        settle("")
    }
    function back() {
        if (filling || passwordChoices.length > 0) {
            clearPasswordManager()
            return true
        }
        return false
    }
    // Detecting local password managers when the dialog opens (never at launch).
    Job {
        id: detecting
        onDone: result => {
            if (Array.isArray(result.json))
                root.managers = result.json
        }
        onFailed: () => {}
    }
    function detectManagers() {
        if (!pinhole.has("pinhole-passwords")) {
            managers = []
            return
        }
        if (!pinhole.has("op") && !pinhole.has("1password") && !pinhole.exists("/opt/1Password/1password")
                && !pinhole.has("rbw") && !pinhole.has("bw")) {
            managers = []
            return
        }
        detecting.start(() => pinhole.run("pinhole-passwords", ["detect"], { timeout: 5000 }))
    }
    // Asking a local password manager for an Apple ID / iCloud login.
    Job {
        id: unlocking
        property var manager: null
        onDone: result => {
            const used = manager
            root.fillingFrom = ""
            root.applyPasswordManagerResult(used, result.json)
        }
        onFailed: error => {
            const used = manager
            root.fillingFrom = ""
            if (error.code === "timeout" && used)
                root.passwordNote = qsTr("%1 did not answer in time.").arg(used.name)
            else if (used)
                root.passwordNote = qsTr("Could not reach %1.").arg(used.name)
        }
    }
    function managerById(id) {
        return managers.find(m => m.id === id) ?? { id: id, name: id === "1password" ? "1Password" : "Bitwarden", mode: "fill" }
    }
    function applyPasswordManagerResult(manager, answer) {
        const name = manager ? manager.name : "1Password"
        if (!answer || typeof answer !== "object") {
            passwordNote = qsTr("Could not reach %1.").arg(name)
            return
        }
        switch (answer.state) {
        case "filled":
            if (answer.account && (root.appleId === "" || account.text.trim() === ""))
                account.text = answer.account
            password.text = answer.password || ""
            withPassword = true
            passwordNote = ""
            passwordChoices = []
            passwordChoicesManager = ""
            canOpenQuickAccess = false
            if (shown)
                password.input.forceActiveFocus()
            return
        case "choose":
            passwordChoices = Array.isArray(answer.items) ? answer.items.slice(0, 6) : []
            passwordChoicesManager = manager ? manager.id : ""
            canOpenQuickAccess = answer.can_open === true
            passwordNote = ""
            return
        case "opened":
            passwordNote = qsTr("%1 opened. Copy the password and paste it here.").arg(name)
            passwordChoices = []
            passwordChoicesManager = ""
            canOpenQuickAccess = false
            if (shown)
                (account.text.trim() === "" ? account.input : password.input).forceActiveFocus()
            return
        case "empty":
            passwordNote = qsTr("No Apple or iCloud login found in %1.").arg(name)
            passwordChoices = []
            passwordChoicesManager = ""
            canOpenQuickAccess = answer.can_open === true
            return
        case "cancelled":
            passwordNote = ""
            if (shown)
                (account.text.trim() === "" ? account.input : password.input).forceActiveFocus()
            return
        case "error":
            passwordChoices = []
            passwordChoicesManager = ""
            canOpenQuickAccess = false
            if (answer.code === "not_ready") {
                passwordNote = manager && manager.id === "1password"
                    ? qsTr("Turn on CLI integration in 1Password settings, or sign in with op.")
                    : qsTr("Unlock %1 first, then try again.").arg(name)
            } else if (answer.code === "no_password") {
                passwordNote = qsTr("That %1 login has no password.").arg(name)
            } else {
                passwordNote = answer.message || qsTr("Could not reach %1.").arg(name)
            }
            return
        }
    }
    function usePasswordManager(manager) {
        if (!manager || busy || filling)
            return
        error = ""
        clearPasswordManager()
        unlocking.manager = manager
        fillingFrom = manager.name
        const args = manager.mode === "open"
            ? ["open", manager.id]
            : ["find", manager.id].concat(account.text.trim() !== "" ? ["--account", account.text.trim()] : [])
        unlocking.start(() => pinhole.run("pinhole-passwords", args, { timeout: 95000 }))
    }
    function pickPasswordChoice(choice) {
        if (!choice || busy || filling)
            return
        const manager = managerById(passwordChoicesManager)
        clearPasswordManager()
        unlocking.manager = manager
        fillingFrom = manager.name
        const args = ["get", manager.id, choice.id].concat(choice.vault ? ["--vault", choice.vault] : [])
        unlocking.start(() => pinhole.run("pinhole-passwords", args, { timeout: 95000 }))
    }
    function openQuickAccess() {
        if (busy || filling)
            return
        const manager = managerById("1password")
        clearPasswordManager()
        unlocking.manager = manager
        fillingFrom = manager.name
        unlocking.start(() => pinhole.run("pinhole-passwords", ["open", "1password"], { timeout: 15000 }))
    }
    function choiceLabel(choice) {
        const title = choice.title || qsTr("Apple ID")
        return choice.account ? title + " · " + choice.account : title
    }
    // Apple asked: only the last request's answer is waited for (not one
    // closed meanwhile, or asked again).
    Job {
        id: asking
        // A code sent, or the Apple ID and password; and the stage a
        // failure goes back to.
        property bool sentCode
        property string back
        onDone: result => {
            if (!sentCode && result.state === "needs_code") {
                root.settle("needs_code")
            } else {
                root.settle("")
                root.view.close()
            }
        }
        onFailed: error => root.settle(back, error.code)
    }
    function signIn(id, secret) {
        // A code asked for again keeps the code boxes up.
        asking.back = stage === "needs_code" ? stage : ""
        asking.sentCode = false
        settle("busy")
        const params = { apple_id: id.trim() }
        if (secret !== "")
            params.password = secret
        asking.start(() => pinhole.sources.signIn("icloud", params))
    }
    function submitCode(id, digits) {
        asking.back = "needs_code"
        asking.sentCode = true
        settle("busy")
        asking.start(() => pinhole.sources.submitCode("icloud", { apple_id: id.trim(), code: digits }))
    }

    onNeedsCodeChanged: if (needsCode) {
        codeStage = true
        code.text = ""
        if (shown)
            code.forceActiveFocus()
    }
    // Opened, for this Apple ID ("" to type one).
    function start(id) {
        appleId = id
        cancel()
        // Whether icloudpd is signed in here, afresh.
        pinhole.sources.discover()
        detectManagers()
        codeStage = false
        withPassword = false
        account.text = appleId
        password.text = ""
        code.text = ""
        Qt.callLater(() => {
            if (shown)
                (appleId === "" ? account.input : password.input).forceActiveFocus()
        })
    }
    onShownChanged: if (!shown) {
        cancel()
        appleId = ""
        password.text = ""
        // Its fields let go of the keys: one hidden with them would
        // take Pinhole's (each a shortcut a field takes first).
        for (const field of [account.input, password.input, code])
            field.focus = false
    }

    function submit() {
        if (busy || filling)
            return
        if (codeStage) {
            if (code.text.length === 6)
                submitCode(account.text, code.text)
        } else if (ready) {
            clearPasswordManager()
            signIn(account.text, fromIcloudpd ? "" : password.text)
        } else if (account.input.activeFocus && account.text !== "") {
            // Enter after the Apple ID: on to the password.
            password.input.forceActiveFocus()
        }
    }

    // Its keys, while it is on top (Command.qml).
    Command {
        id: submitAction
        name: "signIn.submit"
        keys: ["Return", "Enter"]
        keysText: "⏎"
        keyLayer: "plugin"
        usable: root.shown
        onTriggered: root.submit()
    }
    // Tab and ⇧ Tab between the Apple ID and the password, as anywhere.
    function nextField(direction) {
        const fields = [account.input, password.input].filter(f => f.visible && f.enabled)
        if (fields.length === 0)
            return
        const at = fields.findIndex(f => f.activeFocus)
        fields[(at + direction + fields.length) % fields.length].forceActiveFocus()
    }
    Command {
        name: "signIn.next"
        keys: ["Tab"]
        keyLayer: "plugin"
        usable: root.shown && !root.codeStage
        mouse: qsTr("Click the field")
        touchpad: qsTr("Tap the field")
        onTriggered: root.nextField(1)
    }
    Command {
        name: "signIn.previous"
        keys: ["Shift+Tab", "Backtab"]
        keyLayer: "plugin"
        usable: root.shown && !root.codeStage
        mouse: qsTr("Click the field")
        touchpad: qsTr("Tap the field")
        onTriggered: root.nextField(-1)
    }
    Command {
        name: "signIn.type"
        noMouse: qsTr("Typing an Apple ID, a password or a code needs a keyboard")
        noTouchpad: qsTr("Typing an Apple ID, a password or a code needs a keyboard")
        noKeyboard: qsTr("Typed")
        keyLayer: "plugin"
        bound: false
    }
    Command {
        id: fillPasswordAction
        name: "signIn.passwordManager"
        keys: ["Ctrl+P"]
        keyLayer: "plugin"
        usable: root.shown && root.showPasswordManagers && !root.busy && !root.filling
        onTriggered: if (root.managers.length > 0) root.usePasswordManager(root.managers[0])
    }
    Command {
        id: newCodeAction
        name: "signIn.newCode"
        keys: ["Ctrl+R"]
        keyLayer: "plugin"
        usable: root.shown && root.codeStage && password.text !== "" && !root.busy
        onTriggered: {
            code.text = ""
            root.signIn(account.text, password.text)
            code.forceActiveFocus()
        }
    }

    // A click beside it puts it away; nothing there reaches what is under
    // it (the photos, the side panel): no button, no wheel.
    Panel {
        color: Qt.rgba(theme.background.r, theme.background.g, theme.background.b, 0.5)
        onTriggered: if (!root.busy) root.view.close()
    }

    Card {
        id: card
        objectName: "signInCard"
        readonly property int padding: 2 * theme.fontSize
        anchors.centerIn: parent
        width: Math.min(parent.width - 32, theme.fontSize * 36)
        height: Math.min(parent.height - 32, content.implicitHeight + 2 * padding)
        radius: Math.min(4, theme.radius)
        border.color: theme.foreground
        clip: true

        Column {
            id: content
            anchors.fill: parent
            anchors.margins: card.padding
            spacing: Math.round(theme.fontSize * 1.286)

            Item {
                width: parent.width
                height: close.height
                UiText {
                    y: centredIn(parent.height)
                    text: qsTr("Sign in to iCloud")
                    color: theme.accent
                    Accessible.role: Accessible.Heading
                }
                ShellButton {
                    id: close
                    anchors.right: parent.right
                    flat: true
                    text: "✕"
                    action: root.view ? root.view.closeCommand : null
                }
            }

            Column {
                width: parent.width
                spacing: 8
                FieldInput {
                    id: account
                    placeholder: qsTr("Apple ID")
                    done: root.codeStage
                    input.inputMethodHints: Qt.ImhEmailCharactersOnly | Qt.ImhNoAutoUppercase
                    onAccepted: root.submit()
                }
                FieldInput {
                    id: password
                    visible: !root.fromIcloudpd
                    placeholder: qsTr("Password")
                    password: true
                    done: root.codeStage
                    onAccepted: root.submit()
                }
                Flow {
                    objectName: "passwordManagers"
                    visible: root.showPasswordManagers
                    width: parent.width
                    spacing: 8
                    Repeater {
                        model: root.managers
                        delegate: ShellButton {
                            required property var modelData
                            required property int index
                            objectName: "passwordManager_" + modelData.id
                            flat: true
                            usable: !root.busy && !root.filling
                            text: modelData.mode === "open"
                                ? qsTr("Open %1").arg(modelData.name)
                                : qsTr("Fill from %1").arg(modelData.name)
                            action: index === 0 ? fillPasswordAction : null
                            onTriggered: if (index > 0) root.usePasswordManager(modelData)
                        }
                    }
                }
                Column {
                    objectName: "passwordChoices"
                    visible: root.passwordChoices.length > 0 && !root.codeStage && !root.busy && !root.filling
                    width: parent.width
                    spacing: 4
                    UiText {
                        width: parent.width
                        wrapMode: Text.WordWrap
                        color: theme.darkForeground
                        text: qsTr("Choose a login:")
                    }
                    Repeater {
                        model: root.passwordChoices
                        delegate: ShellButton {
                            required property var modelData
                            required property int index
                            objectName: "passwordChoice_" + index
                            flat: true
                            text: root.choiceLabel(modelData)
                            onTriggered: root.pickPasswordChoice(modelData)
                        }
                    }
                }
                UiText {
                    visible: root.fromIcloudpd
                    width: parent.width
                    wrapMode: Text.WordWrap
                    color: theme.accent
                    text: "✓ " + qsTr("icloudpd is signed in to this Apple ID here, so no password is needed.")
                }
            }

            // The code, once Apple asks for it.
            Column {
                visible: root.codeStage
                width: parent.width
                spacing: theme.fontSize
                UiText {
                    width: parent.width
                    wrapMode: Text.WordWrap
                    text: qsTr("Apple sent a code to your iPhone and other devices.")
                    color: theme.brightForeground
                }
                Item {
                    width: parent.width
                    height: boxes.height
                    // Typed and pasted into, unseen: the boxes show it.
                    TextInput {
                        id: code
                        width: 1
                        height: 1
                        opacity: 0
                        inputMethodHints: Qt.ImhDigitsOnly
                        onTextChanged: {
                            const digits = text.replace(/\D/g, "").slice(0, 6)
                            if (digits !== text)
                                text = digits
                            else if (digits.length === 6)
                                root.submit()
                        }
                    }
                    Row {
                        id: boxes
                        spacing: 8
                        Repeater {
                            model: 6
                            delegate: Rectangle {
                                required property int index
                                readonly property bool next: code.activeFocus && index === Math.min(code.text.length, 5)
                                width: Math.round(theme.fontSize * 3.7)
                                height: Math.round(theme.fontSize * 4.6)
                                radius: Math.min(4, theme.radius)
                                color: "transparent"
                                border.width: 1
                                border.color: next ? theme.accent : Qt.rgba(theme.foreground.r, theme.foreground.g, theme.foreground.b, 0.4)
                                Rectangle {
                                    visible: parent.next
                                    anchors.bottom: parent.bottom
                                    width: parent.width
                                    height: 3
                                    color: theme.accent
                                }
                                UiText {
                                    anchors.centerIn: parent
                                    text: code.text.charAt(parent.index)
                                    color: theme.brightForeground
                                    font.pixelSize: Math.round(theme.fontSize * 2)
                                }
                            }
                        }
                    }
                    MouseArea {
                        anchors.fill: boxes
                        cursorShape: Qt.IBeamCursor
                        onClicked: code.forceActiveFocus()
                    }
                }
                UiText {
                    width: parent.width
                    wrapMode: Text.WordWrap
                    color: theme.darkForeground
                    text: qsTr("Pasting it works too. It goes on by itself after the sixth digit.")
                }
            }

            Row {
                visible: root.busy || root.filling
                spacing: theme.fontSize
                Spinner { busy: root.busy || root.filling; delay: 0 }
                UiText {
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.filling ? qsTr("Waiting for %1…").arg(root.fillingFrom) : qsTr("Asking Apple…")
                }
            }

            UiText {
                objectName: "passwordNote"
                visible: root.passwordNote !== "" && !root.busy && !root.filling
                width: parent.width
                wrapMode: Text.WordWrap
                color: theme.darkForeground
                text: root.passwordNote
            }
            ShellButton {
                objectName: "openQuickAccess"
                visible: root.canOpenQuickAccess && !root.codeStage && !root.busy && !root.filling
                flat: true
                text: qsTr("Open 1Password")
                onTriggered: root.openQuickAccess()
            }

            UiText {
                visible: root.error !== "" && !root.busy
                width: parent.width
                wrapMode: Text.WordWrap
                color: theme.red
                text: root.error
            }
            // icloudpd's session not taken: the password, then.
            ShellButton {
                objectName: "usePassword"
                visible: root.fromIcloudpd && root.error !== "" && !root.busy
                flat: true
                text: qsTr("Use the password instead")
                onTriggered: {
                    root.withPassword = true
                    root.settle("")
                    password.input.forceActiveFocus()
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Qt.rgba(theme.foreground.r, theme.foreground.g, theme.foreground.b, 0.12)
            }
            Item {
                id: footer
                // Beside whichever button shows: Sign in, or at the code,
                // Send a new code (none while no password was typed).
                readonly property Item button: go.visible ? go : newCode.visible ? newCode : null
                width: parent.width
                height: Math.max(go.height, footnote.implicitHeight)
                UiText {
                    id: footnote
                    width: parent.width - (footer.button ? footer.button.width + theme.fontSize : 0)
                    y: centredIn(parent.height)
                    wrapMode: Text.WordWrap
                    color: theme.darkForeground
                    text: qsTr("Pinhole keeps the session, never the password.")
                }
                ShellButton {
                    id: go
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    visible: !root.codeStage
                    active: root.ready && !root.busy
                    usable: root.ready && !root.busy
                    text: root.fromIcloudpd ? qsTr("Use icloudpd's sign-in") : qsTr("Sign in")
                    action: submitAction
                }
                ShellButton {
                    id: newCode
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    visible: root.codeStage && password.text !== ""
                    usable: !root.busy
                    text: qsTr("Send a new code")
                    action: newCodeAction
                }
            }
        }
    }
}
