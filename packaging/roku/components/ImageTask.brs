sub init()
    m.top.functionName = "runImage"
end sub

sub runImage()
    req = m.top.request
    result = { uri: "", key: req.key, epoch: req.epoch, ok: false }
    path = "tmp:/jetfin-art-" + CreateObject("roDeviceInfo").GetRandomUUID() + ".img"
    files = CreateObject("roFileSystem")
    try
        transfer = CreateObject("roUrlTransfer")
        port = CreateObject("roMessagePort")
        transfer.SetMessagePort(port)
        transfer.SetCertificatesFile("common:/certs/ca-bundle.crt")
        transfer.EnablePeerVerification(true)
        transfer.EnableHostVerification(true)
        url = req.server + req.path
        if LCase(Left(url, 8)) = "https://" then transfer.InitClientCertificates()
        transfer.SetUrl(url)
        transfer.AddHeader("Accept", "image/jpeg, image/png, image/webp, image/*")
        transfer.AddHeader("Authorization", req.authorization)
        if transfer.AsyncGetToFile(path)
            event = wait(15000, port)
            if type(event) = "roUrlEvent"
                if event.GetResponseCode() >= 200 and event.GetResponseCode() < 300 and files.Exists(path)
                    stat = files.Stat(path)
                    if type(stat) = "roAssociativeArray" and stat.size <> invalid and stat.size > 0 and stat.size <= 5242880
                        result.uri = path
                        result.size = stat.size
                        result.ok = true
                    end if
                end if
            else
                transfer.AsyncCancel()
            end if
        end if
    catch e
        result.ok = false
        result.uri = ""
    end try
    if not result.ok and files.Exists(path) then files.Delete(path)
    m.top.response = result
end sub
