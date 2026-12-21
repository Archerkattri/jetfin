sub startPlayback(resume as boolean)
    if m.item = invalid or m.busy or m.video.visible then return
    m.startTicks = 0&
    if resume then m.startTicks = itemTicks(m.item)
    requestPlayback(false)
end sub

sub requestPlayback(forceHls as boolean)
    m.busy = true
    m.forceHls = forceHls
    m.status.text = "Preparing playback..."
    direct = [{ Type: "Video", Container: "mp4,m4v", VideoCodec: "h264", AudioCodec: "aac" }]
    hls = [{ Type: "Video", Container: "ts", Protocol: "hls", Context: "Streaming", VideoCodec: "h264", AudioCodec: "aac", MaxAudioChannels: "2", SegmentLength: 4 }]
    codecs = [{ Type: "Video", Codec: "h264", Conditions: [
        { Condition: "LessThanEqual", Property: "Width", Value: "1920", IsRequired: false },
        { Condition: "LessThanEqual", Property: "Height", Value: "1080", IsRequired: false },
        { Condition: "LessThanEqual", Property: "VideoBitDepth", Value: "8", IsRequired: false }
    ] }]
    profile = { Name: "Jetfin Roku", MaxStreamingBitrate: 20000000, MaxStaticBitrate: 40000000, DirectPlayProfiles: direct, TranscodingProfiles: hls, CodecProfiles: codecs }
    body = { UserId: m.userId, DeviceProfile: profile, MaxStreamingBitrate: 20000000, MaxAudioChannels: 2,
        EnableDirectPlay: not forceHls, EnableDirectStream: false, EnableTranscoding: true,
        AllowVideoStreamCopy: not forceHls, AllowAudioStreamCopy: not forceHls, StartTimeTicks: 0 }
    ' Use the native player's PlayStart against a full timeline for both formats.
    sendApi("playback", "POST", "/Items/" + m.item.Id + "/PlaybackInfo", {}, body, "onApi")
end sub

sub playNegotiated(data as dynamic)
    if m.item = invalid then return
    if type(data) <> "roAssociativeArray"
        m.status.text = "Jellyfin returned an invalid playback response."
        return
    end if
    if type(data.MediaSources) <> "roArray" or textOrEmpty(data.PlaySessionId) = ""
        m.status.text = "Jellyfin returned no compatible stream."
        return
    end if
    directSource = invalid
    hlsSource = invalid
    hlsUrl = ""
    for each source in data.MediaSources
        if type(source) = "roAssociativeArray" and validSourceId(source.Id)
            if directSource = invalid and source.SupportsDirectPlay = true and isMp4Container(textOrEmpty(source.Container))
                directSource = source
            end if
            if hlsSource = invalid and source.SupportsTranscoding = true
                candidate = getHlsUrl(textOrEmpty(source.TranscodingUrl))
                if candidate <> "" 
                    hlsUrl = candidate
                    hlsSource = source
                end if
            end if
        end if
    end for

    content = CreateObject("roSGNode", "ContentNode")
    content.title = m.item.Name
    content.HttpHeaders = ["Authorization: " + authHeader()]
    content.playStart = Int(m.startTicks / 10000000.0#)
    if not m.forceHls and directSource <> invalid
        source = directSource
        method = "DirectPlay"
        content.streamFormat = "mp4"
        content.url = m.server + "/Videos/" + urlEscape(m.item.Id) + "/stream.mp4?static=true&mediaSourceId=" + urlEscape(source.Id) + "&playSessionId=" + urlEscape(data.PlaySessionId)
    else if hlsSource <> invalid
        source = hlsSource
        method = "Transcode"
        content.streamFormat = "hls"
        content.url = hlsUrl
    else
        m.status.text = "Jellyfin returned no compatible Direct Play or HLS stream."
        return
    end if

    m.attempt = { itemId: m.item.Id, sourceId: source.Id, sessionId: data.PlaySessionId, method: method,
        position: m.startTicks, started: false, paused: false }
    m.video.content = content
    m.video.visible = true
    m.video.SetFocus(true)
    m.video.control = "play"
end sub

function isMp4Container(container as string) as boolean
    for each token in container.Split(",")
        value = LCase(token.Trim())
        if value = "mp4" or value = "m4v" then return true
    end for
    return false
end function

function validSourceId(id as dynamic) as boolean
    if GetInterface(id, "ifString") = invalid then return false
    trimmed = id.Trim()
    if trimmed = "" or Len(trimmed) > 256 then return false
    for i = 1 to Len(trimmed)
        code = Asc(Mid(trimmed, i, 1))
        if code < 33 or code > 126 then return false
    end for
    return true
end function

function urlEscape(value as string) as string
    return CreateObject("roUrlTransfer").Escape(value)
end function

function getHlsUrl(path as string) as string
    path = path.Trim()
    if path = "" or Len(path) > 4096 then return ""
    if Instr(1, path, "\") > 0 or Instr(1, path, "#") > 0 then return ""

    parts = serverParts()
    lowerPath = LCase(path)
    if Left(lowerPath, 7) = "http://" or Left(lowerPath, 8) = "https://"
        schemeEnd = Instr(1, path, "://")
        if schemeEnd = 0 then return ""
        scheme = LCase(Left(path, schemeEnd - 1))
        rest = Mid(path, schemeEnd + 3)
        slash = Instr(1, rest, "/")
        authority = rest
        if slash > 0
            authority = Left(rest, slash - 1)
            rest = Mid(rest, slash)
        else
            rest = ""
        end if
        if scheme <> parts.scheme or LCase(authority) <> parts.authority then return ""
        path = rest
        lowerPath = LCase(path)
    end if

    if Left(path, 1) <> "/" or Left(path, 2) = "//" then return ""
    if Instr(1, lowerPath, "/./") > 0 or Instr(1, lowerPath, "/../") > 0 then return ""
    question = Instr(1, path, "?")
    pathPart = path
    query = ""
    if question > 0
        pathPart = Left(path, question - 1)
        query = Mid(path, question + 1)
    end if
    pathname = LCase(pathPart)
    if Instr(1, pathname, "/videos/") = 0 or Right(pathname, 5) <> ".m3u8" then return ""
    if parts.basePath <> ""
        basePrefix = LCase(parts.basePath) + "/"
        if Left(pathname, Len(basePrefix)) <> basePrefix then return ""
    end if
    cleanedQuery = removeAuthQuery(query)
    url = m.server + pathPart
    if cleanedQuery <> "" then url = url + "?" + cleanedQuery
    return url
end function

function serverParts() as object
    schemeEnd = Instr(1, m.server, "://")
    if schemeEnd = 0 then return { scheme: "", authority: "", basePath: "" }
    scheme = LCase(Left(m.server, schemeEnd - 1))
    rest = Mid(m.server, schemeEnd + 3)
    slash = Instr(1, rest, "/")
    authority = rest
    basePath = ""
    if slash > 0
        authority = Left(rest, slash - 1)
        basePath = Mid(rest, slash)
    end if
    return { scheme: scheme, authority: LCase(authority), basePath: basePath }
end function

function removeAuthQuery(query as string) as string
    if query = "" then return ""
    transfer = CreateObject("roUrlTransfer")
    kept = []
    for each pair in query.Split("&")
        if pair <> ""
            equal = Instr(1, pair, "=")
            key = pair
            if equal > 0 then key = Left(pair, equal - 1)
            lower = LCase(transfer.Unescape(key))
            if lower = "api_key" or lower = "apikey" or lower = "api-key" or lower = "access_token" or lower = "accesstoken" or lower = "token" or lower = "x-emby-token" or lower = "x-mediabrowser-token" or lower = "x-jellyfin-token" or lower = "authorization" or lower = "auth" or lower = "auth_token" or lower = "jwt"
                ' Drop credentials; the native player receives them in the Authorization header instead.
            else
                kept.Push(pair)
            end if
        end if
    end for
    result = ""
    for i = 0 to kept.Count() - 1
        if result <> "" then result = result + "&"
        result = result + kept[i]
    end for
    return result
end function

sub onVideoState(event as object)
    if m.attempt = invalid then return
    state = event.GetData()
    if state = "playing"
        if not m.attempt.started
            m.attempt.started = true
            reportPlayback("Playing")
            m.progressTimer.control = "start"
        else if m.attempt.paused
            m.attempt.paused = false
            updatePlaybackPosition()
            reportPlayback("Playing/Progress")
        end if
    else if state = "paused" and m.attempt.started
        m.attempt.paused = true
        updatePlaybackPosition()
        reportPlayback("Playing/Progress")
    else if state = "finished"
        if m.item.RunTimeTicks <> invalid then m.attempt.position = m.item.RunTimeTicks
        endPlayback("Playback finished.", false)
    else if state = "error"
        updatePlaybackPosition()
        retryHls = m.attempt.method = "DirectPlay"
        m.startTicks = m.attempt.position
        endPlayback("Playback failed.", false)
        if retryHls then requestPlayback(true)
    else if state = "stopped"
        endPlayback("", true)
    end if
end sub

sub onProgressTimer()
    if m.attempt = invalid then return
    updatePlaybackPosition()
    reportPlayback("Playing/Progress")
end sub

sub updatePlaybackPosition()
    if m.attempt.started and m.video.position <> invalid and m.video.position >= 0
        m.attempt.position = Int(m.video.position) * 10000000&
    end if
end sub

sub endPlayback(message as string, capturePosition = true as boolean)
    if m.attempt = invalid then return
    if capturePosition
        updatePlaybackPosition()
        if m.item <> invalid and m.attempt.position > 0
            runtimeTicks = 0&
            if type(m.item.RunTimeTicks) = "LongInteger" or type(m.item.RunTimeTicks) = "Integer" or type(m.item.RunTimeTicks) = "Double"
                runtimeTicks = m.item.RunTimeTicks
            end if
            if runtimeTicks > 0 and m.attempt.position >= runtimeTicks - 50000000 then m.attempt.position = runtimeTicks
        end if
    end if
    if m.attempt.started or m.attempt.method = "Transcode"
        reportPlayback("Playing/Stopped")
    end if
    m.attempt = invalid
    m.progressTimer.control = "stop"
    m.video.control = "stop"
    m.video.visible = false
    m.video.content = invalid
    focusActions()
    m.status.text = message
end sub

sub reportPlayback(endpoint as string)
    attempt = m.attempt
    body = { ItemId: attempt.itemId, MediaSourceId: attempt.sourceId, PlaySessionId: attempt.sessionId,
        PlayMethod: attempt.method, PositionTicks: attempt.position, IsPaused: attempt.paused, CanSeek: true }
    request = { tag: endpoint, method: "POST", path: "/Sessions/" + endpoint, query: {}, body: body,
        server: m.server, authorization: authHeader(), epoch: m.epoch }
    count = m.reportQueue.Count()
    if endpoint = "Playing/Progress" and count > 0
        tail = m.reportQueue[count - 1]
        if tail.tag = endpoint and tail.body.PlaySessionId = body.PlaySessionId
            m.reportQueue[count - 1] = request
            return
        end if
    end if
    m.reportQueue.Push(request)
    flushReports()
end sub

sub flushReports()
    if m.reportBusy or m.reportQueue.Count() = 0 then return
    m.reportBusy = true
    enqueueTask(m.reportQueue.Shift(), "onReport")
end sub

sub onReport(event as object)
    task = event.GetRoSGNode()
    result = event.GetData()
    task.UnobserveField("response")
    m.tasks.Delete(task.id)
    m.reportBusy = false
    flushReports()
    if result.tag = "Playing/Stopped" and result.epoch = m.epoch and m.item <> invalid and not m.video.visible and not m.busy
        if result.code >= 200 and result.code < 300 then fetch("detail", "/Items/" + m.item.Id, { userId: m.userId })
    end if
end sub
