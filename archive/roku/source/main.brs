sub Main(args as dynamic)
    port = CreateObject("roMessagePort")
    screen = CreateObject("roSGScreen")
    screen.SetMessagePort(port)
    input = CreateObject("roInput")
    input.SetMessagePort(port)
    scene = screen.CreateScene("MainScene")
    forwardLaunch(scene, args)
    screen.Show()
    scene.ready = true

    while true
        event = wait(0, port)
        if type(event) = "roSGScreenEvent"
            if event.IsScreenClosed() then return
        else if type(event) = "roInputEvent"
            if event.IsInput() then forwardLaunch(scene, event.GetInfo())
        end if
    end while
end sub

sub forwardLaunch(scene as object, args as dynamic)
    if type(args) <> "roAssociativeArray" then return
    id = ""
    mediaType = ""
    for each key in args
        if LCase(key) = "contentid" and GetInterface(args[key], "ifString") <> invalid then id = args[key]
        if LCase(key) = "mediatype" and GetInterface(args[key], "ifString") <> invalid then mediaType = LCase(args[key])
    end for
    if id <> "" and mediaType <> "" then scene.launch = { id: id, mediaType: mediaType }
end sub

