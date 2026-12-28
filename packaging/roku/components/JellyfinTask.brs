sub init()
    m.top.functionName = "runRequest"
end sub

sub runRequest()
    req = m.top.request
    ' The request field can contain a sign-in password. Drop the node's copy immediately.
    m.top.request = {}
    result = { code: 0, data: invalid, tag: req.tag, epoch: req.epoch, dvrEpoch: req.dvrEpoch,
        playlistEpoch: req.playlistEpoch, searchEpoch: req.searchEpoch, error: "",
        server: req.server, authorization: "", tuneSeq: invalid }
    ' Only live-tune responses need the originating auth context to close a
    ' stale tuner allocation; never echo credentials for other requests.
    if req.tag = "liveStream"
        result.authorization = req.authorization
        result.tuneSeq = req.tuneSeq
    end if
    outPath = "tmp:/jetfin-response-" + CreateObject("roDeviceInfo").GetRandomUUID() + ".json"
    bodyPath = "tmp:/jetfin-request-" + CreateObject("roDeviceInfo").GetRandomUUID() + ".json"
    files = CreateObject("roFileSystem")

    try
        transfer = CreateObject("roUrlTransfer")
        port = CreateObject("roMessagePort")
        transfer.SetMessagePort(port)
        transfer.SetCertificatesFile("common:/certs/ca-bundle.crt")
        transfer.EnablePeerVerification(true)
        transfer.EnableHostVerification(true)
        url = req.server + req.path
        separator = "?"
        for each key in req.query
            url = url + separator + key + "=" + transfer.Escape(req.query[key])
            separator = "&"
        end for
        if LCase(Left(url, 8)) = "https://" then transfer.InitClientCertificates()
        transfer.SetUrl(url)
        transfer.AddHeader("Accept", "application/json")
        transfer.AddHeader("Authorization", req.authorization)

        started = false
        if req.method = "GET"
            started = transfer.AsyncGetToFile(outPath)
        else
            transfer.SetRequest(req.method)
            transfer.AddHeader("Content-Type", "application/json")
            WriteAsciiFile(bodyPath, FormatJson(req.body))
            started = transfer.AsyncPostFromFileToFile(bodyPath, outPath)
        end if

        if started
            event = wait(12000, port)
            if type(event) = "roUrlEvent"
                result.code = event.GetResponseCode()
                if result.code >= 200 and result.code < 300
                    raw = ""
                    if files.Exists(outPath)
                        stat = files.Stat(outPath)
                        if type(stat) = "roAssociativeArray" and stat.size <> invalid
                            if stat.size > 2097152
                                result.code = -2
                                result.error = "too_large"
                            else if stat.size > 0
                                raw = ReadAsciiFile(outPath)
                            end if
                        end if
                    end if
                    if result.code >= 200 and result.code < 300 and raw <> ""
                        trimmed = raw.Trim()
                        if trimmed <> ""
                            first = Left(trimmed, 1)
                            if first <> "{" and first <> "["
                                result.code = -1
                                result.error = "invalid_json"
                            else
                                parsed = invalid
                                parsedOk = false
                                try
                                    parsed = ParseJson(trimmed)
                                    parsedOk = true
                                catch e
                                    parsedOk = false
                                end try
                                if parsedOk and (type(parsed) = "roAssociativeArray" or type(parsed) = "roArray")
                                    result.data = parsed
                                else
                                    result.code = -1
                                    result.error = "invalid_json"
                                end if
                            end if
                        end if
                    end if
                end if
            else
                transfer.AsyncCancel()
            end if
        end if
    catch e
        result.code = 0
        result.data = invalid
        result.error = "transport"
    end try
    if files.Exists(outPath) then files.Delete(outPath)
    if files.Exists(bodyPath) then files.Delete(bodyPath)
    m.top.response = result
end sub
