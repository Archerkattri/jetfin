sub startPlayback(resume as boolean)
    if m.item = invalid or m.busy or m.video.visible then return
    m.focusBeforePlayback = m.focusArea
    m.playbackFinished = false
    m.startTicks = 0&
    if resume then m.startTicks = detailResumeTicks()
    requestPlayback(false)
end sub

' A short watch can be below the server's threshold. Keep the last stop on
' this detail page even if the post-playback refresh returns the old value.
function detailResumeTicks() as longinteger
    ticks = itemTicks(m.item)
    if m.page.stopItemId = m.item.Id and isNumber(m.page.stopTicks) then ticks = m.page.stopTicks
    if ticks <= 0 then return 0&
    if isNumber(m.item.RunTimeTicks)
        if ticks >= m.item.RunTimeTicks then return 0&
    end if
    return ticks
end function

sub tuneLiveChannel(channelId as string)
    if channelId = "" or m.busy or m.video.visible then return
    m.focusBeforePlayback = m.focusArea
    m.liveTunedChannelId = channelId
    m.liveTuneSeq++
    m.playbackFinished = false
    m.startTicks = 0&
    m.busy = true
    m.status.text = "Tuning channel..."
    direct = [
        { Type: "Video", Container: "mp4,m4v", VideoCodec: "h264", AudioCodec: "aac" },
        { Type: "Audio", Container: "mp3,aac,m4a,flac,ogg,wav", AudioCodec: "mp3,aac,flac,ogg,pcm_s16le" }
    ]
    hls = [{ Type: "Video", Container: "ts", Protocol: "hls", Context: "Streaming", VideoCodec: "h264", AudioCodec: "aac", MaxAudioChannels: "2", SegmentLength: 4 }]
    codecs = [{ Type: "Video", Codec: "h264", Conditions: [
        { Condition: "LessThanEqual", Property: "Width", Value: "1920", IsRequired: false },
        { Condition: "LessThanEqual", Property: "Height", Value: "1080", IsRequired: false },
        { Condition: "LessThanEqual", Property: "VideoBitDepth", Value: "8", IsRequired: false }
    ] }]
    profile = { Name: "Jetfin Roku", MaxStreamingBitrate: m.maxBitrate, MaxStaticBitrate: 40000000, DirectPlayProfiles: direct, TranscodingProfiles: hls, CodecProfiles: codecs }
    ' Match the Rust live tune path: PlaybackInfo with AutoOpenLiveStream=true
    ' allocates the tuner and returns the LiveStreamId on the selected source.
    body = { UserId: m.userId, DeviceProfile: profile, MaxStreamingBitrate: m.maxBitrate,
        MaxAudioChannels: 2, EnableDirectPlay: true, EnableDirectStream: true, EnableTranscoding: true,
        AutoOpenLiveStream: true, AllowVideoStreamCopy: true, AllowAudioStreamCopy: true }
    request = { tag: "liveStream", method: "POST", path: "/Items/" + urlEscape(channelId) + "/PlaybackInfo",
        query: {}, body: body, server: m.server, authorization: authHeader(),
        epoch: m.epoch, tuneSeq: m.liveTuneSeq }
    enqueueTask(request, "onApi")
end sub

sub handleLiveStreamResult(result as object)
    ' Echoed context closes the allocation on its original server/session even
    ' after Back, page navigation, or sign-out. Never use the current session.
    seq = result.tuneSeq
    server = textOrEmpty(result.server)
    auth = textOrEmpty(result.authorization)
    result.authorization = ""
    stale = result.epoch <> m.epoch or seq <> m.liveTuneSeq or m.page.kind <> "livetv" or m.video.visible
    liveId = ""
    if result.code >= 200 and result.code < 300 then liveId = liveStreamIdFromData(result.data)
    if liveId <> "" and stale then
        closeLiveStreamWithContext(liveId, server, auth)
        return
    end if
    if stale then return
    m.busy = false
    if liveId = "" then
        if result.code >= 200 and result.code < 300
            m.status.text = "Could not tune this channel. The server did not return a live stream."
        else
            m.status.text = "Could not tune this channel. " + failureMessage(result.code)
        end if
        return
    end if
    playLiveStream(result.data, liveId, server, auth)
end sub

function liveStreamIdFromData(data as dynamic) as string
    if type(data) <> "roAssociativeArray" then return ""
    if type(data.MediaSource) = "roAssociativeArray"
        return validLiveStreamId(data.MediaSource.LiveStreamId)
    end if
    if type(data.MediaSources) = "roArray"
        for each candidate in data.MediaSources
            if type(candidate) = "roAssociativeArray"
                id = validLiveStreamId(candidate.LiveStreamId)
                if id <> "" then return id
            end if
        end for
    end if
    return validLiveStreamId(data.LiveStreamId)
end function

function validLiveStreamId(value as dynamic) as string
    if GetInterface(value, "ifString") <> invalid
        id = value.Trim()
        if id <> "" and Len(id) <= 256
            for i = 1 to Len(id)
                code = Asc(Mid(id, i, 1))
                if code < 33 or code > 126 then return ""
            end for
            return id
        end if
    end if
    return ""
end function

sub playLiveStream(data as dynamic, liveStreamId as string, serverContext as string, authContext as string)
    sources = []
    if type(data) = "roAssociativeArray"
        if type(data.MediaSources) = "roArray" then sources = data.MediaSources
        if type(data.MediaSource) = "roAssociativeArray" then sources = [data.MediaSource]
    end if
    source = invalid
    for each candidate in sources
        if type(candidate) = "roAssociativeArray" and validLiveStreamId(candidate.LiveStreamId) <> ""
            source = candidate
            exit for
        end if
    end for
    playSessionId = ""
    if type(data) = "roAssociativeArray" then playSessionId = textOrEmpty(data.PlaySessionId)
    if source = invalid
        m.status.text = "Jellyfin returned no Live TV stream."
        closeLiveStreamWithContext(liveStreamId, serverContext, authContext)
        return
    end if
    content = CreateObject("roSGNode", "ContentNode")
    content.title = liveChannelName(m.liveTunedChannelId)
    content.HttpHeaders = ["Authorization: " + authContext]
    content.playStart = 0
    method = ""
    if source.SupportsDirectPlay = true and isMp4Container(textOrEmpty(source.Container)) and validSourceId(source.Id)
        content.streamFormat = "mp4"
        method = "DirectPlay"
        content.url = serverContext + "/Videos/" + urlEscape(m.liveTunedChannelId) + "/stream.mp4?static=true&mediaSourceId=" + urlEscape(source.Id)
        content.url = content.url + "&liveStreamId=" + urlEscape(liveStreamId) + "&deviceId=" + urlEscape(m.deviceId)
        if playSessionId <> "" then content.url = content.url + "&playSessionId=" + urlEscape(playSessionId)
    else
        candidate = getHlsUrl(textOrEmpty(source.TranscodingUrl))
        if candidate <> ""
            if Instr(1, candidate, "liveStreamId=") = 0
                separator = "?"
                if Instr(1, candidate, "?") > 0 then separator = "&"
                candidate = candidate + separator + "liveStreamId=" + urlEscape(liveStreamId)
            end if
            if Instr(1, candidate, "deviceId=") = 0
                candidate = candidate + "&deviceId=" + urlEscape(m.deviceId)
            end if
            content.streamFormat = "hls"
            content.url = candidate
            method = "Transcode"
        end if
    end if
    if method = ""
        m.status.text = "Jellyfin returned no compatible Live TV stream for this channel."
        closeLiveStreamWithContext(liveStreamId, serverContext, authContext)
        return
    end if
    m.attempt = { itemId: m.liveTunedChannelId, sourceId: textOrEmpty(source.Id), sessionId: playSessionId,
        method: method, position: 0&, started: false, paused: false, live: true, liveStreamId: liveStreamId }
    m.video.content = content
    m.video.visible = true
    m.video.SetFocus(true)
    m.video.control = "play"
end sub

function liveChannelName(channelId as string) as string
    for each channel in m.liveTvChannels
        if LCase(textOrEmpty(channel.Id)) = LCase(channelId) then return textOrEmpty(channel.Name)
    end for
    return "Live TV"
end function

sub closeLiveStream(liveStreamId as string)
    if validLiveStreamId(liveStreamId) = "" then return
    closeLiveStreamWithContext(liveStreamId, m.server, authHeader())
end sub

sub closeLiveStreamWithContext(liveStreamId as string, serverContext as string, authContext as string)
    id = validLiveStreamId(liveStreamId)
    if id = "" or serverContext = "" or authContext = "" then return
    if m.liveCloseQueue.Count() >= 8 then return
    m.liveCloseQueue.Push({ liveStreamId: id, server: serverContext, authorization: authContext })
    flushLiveCloses()
end sub

sub flushLiveCloses()
    ' One close in flight at a time; only onLiveClose clears the guard, so
    ' sign-out cannot reset it or discard queued cleanup.
    if m.liveCloseBusy or m.liveCloseQueue.Count() = 0 then return
    m.liveCloseBusy = true
    entry = m.liveCloseQueue.Shift()
    request = { tag: "liveClose", method: "POST", path: "/LiveStreams/Close",
        query: { liveStreamId: entry.liveStreamId }, body: {},
        server: entry.server, authorization: entry.authorization, epoch: m.epoch }
    enqueueTask(request, "onLiveClose")
end sub

sub onLiveClose(event as object)
    task = event.GetRoSGNode()
    task.UnobserveField("response")
    m.tasks.Delete(task.id)
    m.liveCloseBusy = false
    flushLiveCloses()
end sub

sub requestPlayback(forceHls as boolean)
    m.busy = true
    m.forceHls = forceHls
    m.status.text = "Preparing playback..."
    direct = [
        { Type: "Video", Container: "mp4,m4v", VideoCodec: "h264", AudioCodec: "aac" },
        { Type: "Audio", Container: "mp3,aac,m4a,flac,ogg,wav", AudioCodec: "mp3,aac,flac,ogg,pcm_s16le" }
    ]
    hls = [{ Type: "Video", Container: "ts", Protocol: "hls", Context: "Streaming", VideoCodec: "h264", AudioCodec: "aac", MaxAudioChannels: "2", SegmentLength: 4 }]
    codecs = [{ Type: "Video", Codec: "h264", Conditions: [
        { Condition: "LessThanEqual", Property: "Width", Value: "1920", IsRequired: false },
        { Condition: "LessThanEqual", Property: "Height", Value: "1080", IsRequired: false },
        { Condition: "LessThanEqual", Property: "VideoBitDepth", Value: "8", IsRequired: false }
    ] }]
    profile = { Name: "Jetfin Roku", MaxStreamingBitrate: m.maxBitrate, MaxStaticBitrate: 40000000, DirectPlayProfiles: direct, TranscodingProfiles: hls, CodecProfiles: codecs }
    body = { UserId: m.userId, DeviceProfile: profile, MaxStreamingBitrate: m.maxBitrate, MaxAudioChannels: 2,
        EnableDirectPlay: not forceHls, EnableDirectStream: false, EnableTranscoding: true,
        AllowVideoStreamCopy: not forceHls, AllowAudioStreamCopy: not forceHls, StartTimeTicks: 0 }
    ' Use the native player's PlayStart against a full timeline for both formats.
    sendApi("playback", "POST", "/Items/" + m.item.Id + "/PlaybackInfo", {}, body, "onApi")
end sub

sub playNegotiated(data as dynamic)
    m.busy = false
    if m.item = invalid then return
    if type(data) <> "roAssociativeArray"
        m.status.text = "Jellyfin returned an invalid playback response."
        return
    end if
    if type(data.MediaSources) <> "roArray" or textOrEmpty(data.PlaySessionId) = ""
        m.status.text = "Jellyfin returned no compatible stream."
        return
    end if
    if textOrEmpty(m.item.Type) = "Audio"
        audioSource = invalid
        for each candidate in data.MediaSources
            if type(candidate) = "roAssociativeArray" and validSourceId(candidate.Id)
                if candidate.SupportsDirectPlay = true and isAudioContainer(textOrEmpty(candidate.Container))
                    audioSource = candidate
                    exit for
                end if
            end if
        end for
        if audioSource = invalid
            m.status.text = "No compatible audio stream for this track."
            return
        end if
        ext = audioExtension(textOrEmpty(audioSource.Container))
        content = CreateObject("roSGNode", "ContentNode")
        content.title = m.item.Name
        content.HttpHeaders = ["Authorization: " + authHeader()]
        content.playStart = 0
        content.streamFormat = "mp3"
        if ext = "m4a" or ext = "mp4" or ext = "aac" then content.streamFormat = "mp4"
        content.url = m.server + "/Audio/" + urlEscape(m.item.Id) + "/stream." + ext + "?static=true&mediaSourceId=" + urlEscape(audioSource.Id) + "&playSessionId=" + urlEscape(data.PlaySessionId)
        m.attempt = { itemId: m.item.Id, sourceId: audioSource.Id, sessionId: data.PlaySessionId,
            method: "DirectPlay", position: 0&, started: false, paused: false, live: false, liveStreamId: "" }
        m.video.content = content
        m.video.visible = true
        m.video.SetFocus(true)
        m.video.control = "play"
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

function isAudioContainer(container as string) as boolean
    for each token in container.Split(",")
        value = LCase(token.Trim())
        if value = "mp3" or value = "m4a" or value = "mp4" or value = "aac" or value = "flac" or value = "ogg" or value = "wav"
            return true
        end if
    end for
    return false
end function

function audioExtension(container as string) as string
    for each token in container.Split(",")
        value = LCase(token.Trim())
        if value = "mp3" or value = "m4a" or value = "mp4" or value = "aac" or value = "flac" or value = "ogg" or value = "wav"
            return value
        end if
    end for
    return "mp3"
end function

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
        m.playbackFinished = true
        if m.item.RunTimeTicks <> invalid then m.attempt.position = m.item.RunTimeTicks
        if m.autoplayNext = true and m.nextEpisode <> invalid and m.page.kind = "detail"
            m.pendingAutoplayNext = m.nextEpisode
            m.autoTimer.control = "start"
        end if
        endPlayback("Playback finished.", false)
    else if state = "error"
        updatePlaybackPosition()
        retryHls = m.attempt.method = "DirectPlay" and m.attempt.live <> true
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
    if m.attempt.live = true
        m.attempt.position = 0&
        return
    end if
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
    liveStreamId = ""
    isLive = m.attempt.live = true
    if isLive then liveStreamId = textOrEmpty(m.attempt.liveStreamId)
    if not isLive and m.attempt.started and m.page.kind = "detail" and m.item <> invalid
        if m.attempt.itemId = m.item.Id and (capturePosition or m.playbackFinished)
            m.page.stopItemId = m.item.Id
            m.page.stopTicks = m.attempt.position
            if m.playbackFinished then m.page.stopTicks = 0&
            updateDetailActions()
        end if
    end if
    m.attempt = invalid
    m.progressTimer.control = "stop"
    m.video.control = "stop"
    m.video.visible = false
    m.video.content = invalid
    m.busy = false
    if isLive
        if liveStreamId <> "" then closeLiveStream(liveStreamId)
        restoreFocus()
        if m.page.kind = "livetv"
            if m.focusBeforePlayback = "guide" and m.guideRows.visible
                focusGuide()
            else if m.channelRows.visible
                focusChannels()
            end if
        end if
        m.status.text = "Live TV stopped. Choose another channel to tune."
        return
    end if
    restoreFocus()
    if m.pendingAutoplayNext <> invalid
        m.status.text = "Playing next episode..."
    else if message = "Playback finished." and m.item <> invalid and textOrEmpty(m.item.Type) = "Episode"
        m.status.text = "Playback finished. Choose Next Episode or More Episodes to continue."
    else
        m.status.text = message
    end if
end sub

sub reportPlayback(endpoint as string)
    attempt = m.attempt
    isLive = attempt.live = true
    canSeek = not isLive
    position = attempt.position
    if isLive then position = 0&
    body = { ItemId: attempt.itemId, MediaSourceId: attempt.sourceId, PlaySessionId: attempt.sessionId,
        PlayMethod: attempt.method, PositionTicks: position, IsPaused: attempt.paused, CanSeek: canSeek, IsLive: isLive }
    if isLive then body.LiveStreamId = textOrEmpty(attempt.liveStreamId)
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
        if result.code >= 200 and result.code < 300
            fetch("detail", "/Items/" + urlEscape(m.item.Id), { userId: m.userId, fields: "Overview,Genres,People" })
        end if
    end if
end sub
