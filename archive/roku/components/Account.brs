sub initAccount()
    m.registry = CreateObject("roRegistrySection", "JetfinProfile")
    m.reduceMotion = m.registry.Read("reduceMotion") = "true"
    m.artSaver = m.registry.Read("artSaver") = "true"
    savedBitrate = Val(m.registry.Read("maxBitrate"))
    if savedBitrate <> 8000000 and savedBitrate <> 3000000 then savedBitrate = 20000000
    m.maxBitrate = savedBitrate
    m.autoplayNext = m.registry.Read("autoplayNext") <> "false"
    m.deviceId = m.registry.Read("deviceId")
    if m.deviceId = ""
        m.deviceId = CreateObject("roDeviceInfo").GetRandomUUID()
        m.registry.Write("deviceId", m.deviceId)
        m.registry.Flush()
    end if
    ' Older builds stored the session token in the plaintext registry. Scrub it on launch.
    if m.registry.Read("profile") <> ""
        m.registry.Delete("profile")
        m.registry.Flush()
    end if
    m.server = ""
    savedServer = m.registry.Read("server")
    if savedServer <> ""
        normalized = normalizeServer(savedServer)
        if normalized <> "" then m.server = normalized
    end if
    m.userId = ""
    m.token = ""
    m.username = ""
    m.profileName = ""
    m.searchTerm = ""
    m.quickSecret = ""
    m.quickPending = false
    m.quickClock = invalid
    m.keyboardMode = ""
end sub

sub updateAuthServer()
    if m.authServer = invalid then return
    if m.server = "" then
        m.authServer.text = "Not configured"
    else
        m.authServer.text = m.server
    end if
end sub

sub accountPage(kind as string, title as string, statusMessage as string)
    m.epoch++
    m.artPending = {}
    m.artQueue = []
    m.returnFocus = invalid
    m.busy = false
    m.item = invalid
    m.featured = invalid
    m.featuredList = []
    m.heroTimer.control = "stop"
    m.homeLeft = 0
    m.page = { kind: kind, title: title }
    m.history = []
    m.rows.content = invalid
    m.rows.visible = false
    m.hero.visible = false
    m.detail.visible = false
    m.profile.visible = false
    m.loading.visible = false
    m.empty.visible = false
    m.heading.visible = false
    m.subheading.visible = false
    m.actions.RemoveChildrenIndex(m.actions.GetChildCount(), 0)
    m.actions.visible = false
    m.actionIds = []
    m.actionLabels = []
    m.actionPrimary = []
    m.actionVertical = true
    m.auth.visible = true
    m.topbar.visible = true
    m.navGroup.visible = false
    m.authHeading.text = title
    m.authStatus.text = statusMessage
    m.quickCode.visible = false
    m.quickCode.text = ""
    m.status.text = ""
    m.focusArea = "actions"
    m.selected = 0
    updateAuthServer()
    m.top.SetFocus(true)
end sub

sub showAccount()
    cancelQuick()
    message = "Enter your Jellyfin server address, then sign in or use Quick Connect."
    if m.server <> "" then message = "Server ready. Sign in with your Jellyfin account, or use Quick Connect."
    accountPage("account", "Connect to Jellyfin", message)
    setActions(["Server Address", "Sign In", "Quick Connect"], ["server", "signin", "quick"], 1042, 620, true, 696, 78, -1)
    m.selected = 0
    paintActions()
end sub

sub showSignIn()
    accountPage("signin", "Sign In", "Choose Username to enter your Jellyfin account. Passwords are never saved.")
    name = "Username"
    if m.username <> "" then name = "Username  /  " + m.username
    setActions([name, "Password", "Back"], ["username", "password", "back"], 1042, 620, true, 696, 78, -1)
    m.selected = 0
    paintActions()
end sub

function handleAccountAction(action as string) as boolean
    if action = "server"
        openKeyboard("server", "Jellyfin server address", m.server)
    else if action = "signin" or action = "quick"
        if m.busy then return true
        if m.server = ""
            m.authStatus.text = "Set the server address first."
        else if action = "signin"
            showSignIn()
        else
            startQuick()
        end if
    else if action = "username"
        if not m.busy then openKeyboard("username", "Jellyfin username", m.username)
    else if action = "password"
        if m.busy then return true
        if m.username = ""
            m.authStatus.text = "Enter a username first."
        else
            openKeyboard("password", "Jellyfin password", "")
        end if
    else if action = "signout"
        sendApi("logout", "POST", "/Sessions/Logout", {}, {}, "onApi")
        forgetSession()
        showAccount()
        m.authStatus.text = "Signed out. The session token was cleared and logout was requested."
    else
        return false
    end if
    return true
end function

sub openKeyboard(mode as string, title as string, value as string)
    m.keyboardMode = mode
    dialog = CreateObject("roSGNode", "KeyboardDialog")
    dialog.title = title
    dialog.text = value
    dialog.buttons = ["OK", "Cancel"]
    if mode = "password" then dialog.keyboard.textEditBox.secureMode = true
    dialog.ObserveField("buttonSelected", "onKeyboardButton")
    dialog.ObserveField("wasClosed", "onKeyboardClosed")
    m.top.dialog = dialog
end sub

sub onKeyboardClosed(event as object)
    dialog = event.GetRoSGNode()
    dialog.UnobserveField("wasClosed")
    dialog.UnobserveField("buttonSelected")
    dialog.text = ""
    m.keyboardMode = ""
    m.top.dialog = invalid
    restoreFocus()
end sub

sub onKeyboardButton(event as object)
    dialog = event.GetRoSGNode()
    mode = m.keyboardMode
    value = dialog.text
    dialog.text = ""
    dialog.close = true
    m.top.dialog = invalid
    if event.GetData() <> 0
        restoreFocus()
        return
    end if
    if mode = "server"
        server = normalizeServer(value)
        if server = ""
            m.authStatus.text = "Enter an https:// address, or http:// only for a private/LAN or loopback address."
        else
            m.epoch++
            m.busy = false
            m.server = server
            m.userId = ""
            m.token = ""
            m.username = ""
            m.profileName = ""
            m.registry.Write("server", server)
            m.registry.Flush()
            updateAuthServer()
            m.authStatus.text = "Server saved. Sign in or use Quick Connect."
        end if
        restoreFocus()
    else if mode = "username"
        m.username = value.Trim()
        showSignIn()
        if m.username <> "" then m.selected = 1
        paintActions()
        restoreFocus()
    else if mode = "password"
        m.busy = true
        m.authStatus.text = "Signing in..."
        sendApi("signin", "POST", "/Users/AuthenticateByName", {}, { Username: m.username, Pw: value }, "onApi")
        value = ""
        restoreFocus()
    else if mode = "playlistName"
        submitPlaylistName(value)
        restoreFocus()
    else if mode = "playlistRename"
        submitPlaylistRename(value)
        restoreFocus()
    else if mode = "localCreate"
        createLocalPlaylist(value)
        restoreFocus()
    else if mode = "localRename"
        submitLocalRename(value)
        restoreFocus()
    else if mode = "search"
        m.searchTerm = value.Trim()
        if m.searchTerm <> ""
            showPage({ kind: "search", title: "Search", term: m.searchTerm, offset: 0, activeNav: "search" }, m.page.kind <> "search")
        end if
        restoreFocus()
    end if
end sub

function normalizeServer(value as string) as string
    value = value.Trim()
    if Len(value) = 0 or Len(value) > 400 then return ""
    if Instr(1, value, "@") > 0 or Instr(1, value, "?") > 0 or Instr(1, value, "#") > 0 then return ""
    if Instr(1, value, "\") > 0 then return ""
    pattern = "^https?://([a-z0-9][a-z0-9.-]*|\[[a-f0-9:]+\])(:[0-9]{1,5})?(/[a-z0-9_~.%+-]+)*/?$"
    if not CreateObject("roRegex", pattern, "i").IsMatch(value) then return ""
    if Instr(1, value, "/../") > 0 or Instr(1, value, "/./") > 0 then return ""
    if Right(value, 1) = "/" then value = Left(value, Len(value) - 1)
    if Right(value, 3) = "/.." or Right(value, 2) = "/." then return ""

    schemeEnd = Instr(1, value, "://")
    if schemeEnd = 0 then return ""
    scheme = LCase(Left(value, schemeEnd - 1))
    rest = Mid(value, schemeEnd + 3)
    slash = Instr(1, rest, "/")
    authority = rest
    if slash > 0 then authority = Left(rest, slash - 1)
    if authority = "" then return ""

    host = authority
    ipv6 = ""
    port = ""
    if Left(host, 1) = "["
        close = Instr(1, host, "]")
        if close = 0 then return ""
        ipv6 = LCase(Mid(host, 2, close - 2))
        after = Mid(host, close + 1)
        if after <> ""
            if Left(after, 1) <> ":" then return ""
            port = Mid(after, 2)
        end if
        host = "[" + ipv6 + "]"
    else
        colon = Instr(1, host, ":")
        if colon > 0
            port = Mid(host, colon + 1)
            host = Left(host, colon - 1)
        end if
        host = LCase(host)
        if host = "" or Instr(1, host, "..") > 0 then return ""
        if Right(host, 1) = "." then return ""
    end if
    if port <> ""
        portNumber = Val(port)
        if portNumber < 1 or portNumber > 65535 or portNumber <> Int(portNumber) then return ""
    end if
    if scheme = "http" and not isLocalServerHost(host, ipv6) then return ""
    return value
end function

function isLocalServerHost(host as string, ipv6 as string) as boolean
    if ipv6 <> ""
        if ipv6 = "::1" then return true
        if CreateObject("roRegex", "^f[cd][0-9a-f]{0,2}:", "i").IsMatch(ipv6) then return true
        if CreateObject("roRegex", "^fe[89ab][0-9a-f]?:", "i").IsMatch(ipv6) then return true
        return false
    end if
    if host = "localhost" or Right(host, 10) = ".localhost" then return true
    parts = host.Split(".")
    if parts.Count() <> 4 then return false
    numbers = []
    for each part in parts
        if part = "" or Len(part) > 3 then return false
        if not CreateObject("roRegex", "^[0-9]+$", "").IsMatch(part) then return false
        number = Val(part)
        if number < 0 or number > 255 or number <> Int(number) then return false
        numbers.Push(Int(number))
    end for
    first = numbers[0]
    second = numbers[1]
    if first = 127 then return true
    if first = 10 then return true
    if first = 192 and second = 168 then return true
    if first = 172 and second >= 16 and second <= 31 then return true
    if first = 169 and second = 254 then return true
    return false
end function

function authHeader() as string
    header = "MediaBrowser Client=" + Chr(34) + "Jetfin" + Chr(34) + ", Device=" + Chr(34) + "Roku" + Chr(34)
    header = header + ", DeviceId=" + Chr(34) + m.deviceId + Chr(34) + ", Version=" + Chr(34) + "1.0.16-dev.1" + Chr(34)
    if m.token <> "" then header = header + ", Token=" + Chr(34) + m.token + Chr(34)
    return header
end function

sub startQuick()
    m.quickFailures = 0
    accountPage("quick", "Quick Connect", "Requesting a code from Jellyfin...")
    setActions(["Cancel"], ["back"], 1042, 620, true, 696, 78, -1)
    m.selected = 0
    paintActions()
    sendApi("quickStart", "POST", "/QuickConnect/Initiate", {}, {}, "onApi")
end sub

sub cancelQuick()
    if m.quickTimer <> invalid then m.quickTimer.control = "stop"
    m.quickPending = false
    m.quickSecret = ""
    m.quickFailures = 0
    if m.quickCode <> invalid
        m.quickCode.visible = false
        m.quickCode.text = ""
    end if
end sub

sub pollQuick()
    if m.page.kind <> "quick" then
        cancelQuick()
        return
    end if
    if m.quickClock = invalid or m.quickClock.TotalSeconds() >= 120
        cancelQuick()
        m.authStatus.text = "Code expired or was not approved. Press Back and try Quick Connect again."
    else if not m.quickPending and m.quickSecret <> ""
        m.quickPending = true
        fetch("quickPoll", "/QuickConnect/Connect", { secret: m.quickSecret })
    end if
end sub

function handleAccountResult(result as object) as boolean
    tag = result.tag
    if tag <> "signin" and tag <> "quickStart" and tag <> "quickPoll" and tag <> "quickAuth" then return false

    m.busy = false
    data = result.data
    if result.code < 200 or result.code >= 300 or type(data) <> "roAssociativeArray"
        if tag = "quickPoll"
            m.quickPending = false
            m.quickFailures++
            if m.quickFailures >= 5 or result.code = 401 or result.code = 403
                cancelQuick()
                m.authStatus.text = "Quick Connect stopped after repeated errors. Press Back and try again."
            else
                m.authStatus.text = "Waiting for approval (" + m.quickFailures.ToStr() + "/5 retries)..."
            end if
            return true
        end if
        if tag = "quickAuth" then cancelQuick()
        m.authStatus.text = failureMessage(result.code)
        if type(result.error) = "roString" and result.error = "invalid_json" then m.authStatus.text = "Jellyfin returned an unreadable response."
        if type(result.error) = "roString" and result.error = "too_large" then m.authStatus.text = "Jellyfin returned a response that was too large."
        if tag = "quickStart" and (result.code = 400 or result.code = 404) then m.authStatus.text = "Quick Connect is unavailable on this server."
        return true
    end if

    if tag = "quickStart"
        m.quickFailures = 0
        m.quickSecret = textOrEmpty(data.Secret)
        code = textOrEmpty(data.Code)
        if m.quickSecret = "" or code = ""
            m.authStatus.text = "Jellyfin did not provide a Quick Connect code."
            return true
        end if
        m.quickCode.text = code
        m.quickCode.visible = true
        m.authStatus.text = "Enter this code in a signed-in Jellyfin app. It expires in 120 seconds."
        m.quickClock = CreateObject("roTimespan")
        m.quickTimer.control = "start"
    else if tag = "quickPoll"
        m.quickPending = false
        m.quickFailures = 0
        if m.quickSecret <> "" and data.Authenticated = true
            secret = m.quickSecret
            cancelQuick()
            m.authStatus.text = "Approved. Completing sign-in..."
            sendApi("quickAuth", "POST", "/Users/AuthenticateWithQuickConnect", {}, { Secret: secret }, "onApi")
        end if
    else
        if type(data.User) = "roAssociativeArray" and validId(data.User.Id) and textOrEmpty(data.AccessToken) <> ""
            m.userId = data.User.Id
            m.profileName = textOrEmpty(data.User.Name)
            m.isAdmin = type(data.User.Policy) = "roAssociativeArray" and data.User.Policy.IsAdministrator = true
            m.token = data.AccessToken
            enterLibrary()
        else
            m.authStatus.text = "Jellyfin did not return a valid session."
        end if
    end if
    return true
end function

sub enterLibrary()
    cancelQuick()
    m.username = ""
    showHome()
    ' Live TV is optional: probe once after sign-in and only show the destination
    ' when the server exposes the channel endpoint.
    fetch("liveProbe", "/LiveTv/Channels", { userId: m.userId, startIndex: "0", limit: "1", addCurrentProgram: "false" })
    openPendingLink()
end sub

sub forgetSession()
    m.registry.Delete("profile")
    m.registry.Flush()
    clearArtworkCache()
    m.token = ""
    m.userId = ""
    m.username = ""
    m.profileName = ""
    m.isAdmin = false
    m.searchTerm = ""
    m.playOnItemId = ""
    m.devices = []
    m.localPlaylist = invalid
    m.localPlaylistSectionRef = invalid
    m.localAvailableIds = {}
    m.playlistSource = "server"
    m.liveTuneSeq++
    m.liveTunedChannelId = ""
    ' Keep queued live-stream closes and the in-flight guard intact: they carry
    ' their own original server/session context and must finish after sign-out.
end sub
