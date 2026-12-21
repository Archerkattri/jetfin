sub initAccount()
    m.registry = CreateObject("roRegistrySection", "JetfinProfile")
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
end sub

sub accountPage(kind as string, title as string, statusMessage as string)
    m.epoch++
    m.artPending = {}
    m.busy = false
    m.page = { kind: kind, title: title }
    m.history = []
    m.rows.content = invalid
    m.rows.visible = false
    m.hero.visible = false
    m.detail.visible = false
    m.heading.text = title
    m.status.text = statusMessage
end sub

sub showAccount()
    cancelQuick()
    message = "Enter the address of your Jellyfin server."
    if m.server <> "" then message = "Server: " + m.server
    accountPage("account", "Connect to Jellyfin", message)
    setActions(["Server Address", "Sign In", "Quick Connect"], ["server", "signin", "quick"], 88, 291)
end sub

sub showSignIn()
    accountPage("signin", "Sign In", "Select Username or Password to enter your Jellyfin credentials.")
    name = "Username"
    if m.username <> "" then name = m.username
    setActions([name, "Password", "Back"], ["username", "password", "back"], 88, 291)
    m.status.text = "Server: " + m.server + "   /   Select Password to sign in."
end sub

function handleAccountAction(action as string) as boolean
    if action = "server"
        openKeyboard("server", "Jellyfin server address", m.server)
    else if action = "signin" or action = "quick"
        if m.busy then return true
        if m.server = ""
            m.status.text = "Set the server address first."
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
            m.status.text = "Enter a username first."
        else
            openKeyboard("password", "Jellyfin password", "")
        end if
    else if action = "profile"
        title = "Profile"
        if m.profileName <> "" then title = m.profileName
        accountPage("profile", title, "Server: " + m.server)
        setActions(["Sign Out", "Home"], ["signout", "home"], 88, 291)
    else if action = "signout"
        sendApi("logout", "POST", "/Sessions/Logout", {}, {}, "onApi")
        forgetSession()
        showAccount()
        m.status.text = "Signed out. The session token was cleared."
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
    m.top.dialog = dialog
end sub

sub onKeyboardButton(event as object)
    dialog = event.GetRoSGNode()
    mode = m.keyboardMode
    value = dialog.text
    dialog.text = ""
    dialog.close = true
    if event.GetData() <> 0 then return
    if mode = "server"
        server = normalizeServer(value)
        if server = ""
            m.status.text = "Enter an https:// address, or http:// only for a private/LAN or loopback address."
            return
        end if
        m.epoch++
        m.busy = false
        m.server = server
        m.userId = ""
        m.token = ""
        m.username = ""
        m.registry.Write("server", server)
        m.registry.Flush()
        m.status.text = "Server: " + server
    else if mode = "username"
        m.username = value.Trim()
        showSignIn()
    else if mode = "password"
        m.busy = true
        m.status.text = "Signing in..."
        sendApi("signin", "POST", "/Users/AuthenticateByName", {}, { Username: m.username, Pw: value }, "onApi")
    else if mode = "search"
        m.searchTerm = value.Trim()
        if m.searchTerm <> "" then showPage({ kind: "search", title: "Search: " + m.searchTerm, term: m.searchTerm, offset: 0 }, true)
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
    header = header + ", DeviceId=" + Chr(34) + m.deviceId + Chr(34) + ", Version=" + Chr(34) + "1.0.0" + Chr(34)
    if m.token <> "" then header = header + ", Token=" + Chr(34) + m.token + Chr(34)
    return header
end function

sub startQuick()
    accountPage("quick", "Quick Connect", "Requesting a code from Jellyfin...")
    setActions(["Cancel"], ["back"], 88, 291)
    sendApi("quickStart", "POST", "/QuickConnect/Initiate", {}, {}, "onApi")
end sub

sub cancelQuick()
    m.quickTimer.control = "stop"
    m.quickPending = false
    m.quickSecret = ""
end sub

sub pollQuick()
    if m.quickClock.TotalSeconds() >= 120
        cancelQuick()
        m.status.text = "Code expired or was not approved within 120 seconds. Request a new code."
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
        if tag = "quickPoll" or tag = "quickAuth" then cancelQuick()
        m.status.text = failureMessage(result.code)
        if type(result.error) = "roString" and result.error = "invalid_json" then m.status.text = "Jellyfin returned an unreadable response."
        if type(result.error) = "roString" and result.error = "too_large" then m.status.text = "Jellyfin returned a response that was too large."
        if tag = "quickStart" and (result.code = 400 or result.code = 404) then m.status.text = "Quick Connect is unavailable on this server."
        return true
    end if

    if tag = "quickStart"
        m.quickSecret = textOrEmpty(data.Secret)
        code = textOrEmpty(data.Code)
        if m.quickSecret = "" or code = ""
            m.status.text = "Jellyfin did not provide a Quick Connect code."
            return true
        end if
        m.heading.text = "Quick Connect  /  " + code
        m.status.text = "In a signed-in Jellyfin client, open Quick Connect and enter this code."
        m.quickClock = CreateObject("roTimespan")
        m.quickTimer.control = "start"
    else if tag = "quickPoll"
        m.quickPending = false
        if m.quickSecret <> "" and data.Authenticated = true
            secret = m.quickSecret
            cancelQuick()
            sendApi("quickAuth", "POST", "/Users/AuthenticateWithQuickConnect", {}, { Secret: secret }, "onApi")
        end if
    else
        if type(data.User) = "roAssociativeArray" and validId(data.User.Id) and textOrEmpty(data.AccessToken) <> ""
            m.userId = data.User.Id
            m.profileName = textOrEmpty(data.User.Name)
            m.token = data.AccessToken
            enterLibrary()
        else
            m.status.text = "Jellyfin did not return a valid session."
        end if
    end if
    return true
end function

sub enterLibrary()
    cancelQuick()
    m.username = ""
    showHome()
    openPendingLink()
end sub

sub forgetSession()
    m.registry.Delete("profile")
    m.registry.Flush()
    m.token = ""
    m.userId = ""
    m.username = ""
end sub
