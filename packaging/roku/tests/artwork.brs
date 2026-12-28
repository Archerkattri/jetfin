' Run with brs-cli --no-sg tests/artwork.brs components/MainScene.brs from packaging/roku.
' This entry point is outside the packaged source and never starts the channel.
sub Main()
    testHeroRotation()
    testArtworkRetention()
    testPhotoResponse()
    m.photoArtPath = "current"
    checkArt(artAllowed("photo", "current"), "selected photo rejected")
    checkArt(not artAllowed("photo", "earlier"), "late photo accepted")
    m.photoArtPath = ""
    checkArt(not artAllowed("photo", "current"), "closed photo accepted")
    checkArt(artAllowed("", "poster"), "ordinary row image rejected")
    print "PASS artwork"
end sub

sub testPhotoResponse()
    ' Deliver a completed request without starting an ImageTask.
    m.epoch = 2
    m.artQueue = []
    m.artCache = {}
    m.artOrder = []
    m.artBytes = 0
    m.photoArtPath = "current"
    photo = { uri: "selected" }
    card = {}
    m.artPending = { earlier: [{ nodeRef: photo, field: "uri", kind: "photo" }, { nodeRef: card, field: "posterUri", kind: "" }] }
    task = { id: "finished" }
    task.UnobserveField = sub(field as string)
        checkArt(field = "response", "unexpected task field")
    end sub
    m.imageTasks = { finished: task }
    result = { key: "earlier", uri: "tmp:/earlier", ok: true, epoch: 2, size: 7 }
    event = { task: task, result: result }
    event.GetRoSGNode = function() as object
        return m.task
    end function
    event.GetData = function() as object
        return m.result
    end function
    checkArt(WriteAsciiFile(result.uri, "earlier"), "photo fixture write")
    onArt(event)
    checkArt(photo.uri = "selected" and card.posterUri = result.uri, "late photo changed the selection or blocked the card")
    checkArt(m.artBytes = 7 and m.artCache.Count() = 1 and m.artPending.Count() = 0, "response accounting")
    m.epoch++
    result.uri = "tmp:/stale"
    checkArt(WriteAsciiFile(result.uri, "expired"), "expired fixture write")
    onArt(event)
    files = CreateObject("roFileSystem")
    checkArt(not files.Exists(result.uri) and m.artBytes = 7 and files.Exists("tmp:/earlier"), "expired response retained")
    clearArtworkCache()
    print "PASS late photo, shared card, and expired page responses"
end sub

sub checkArt(condition as boolean, message as string)
    if not condition then throw message
end sub

' Count allocations without loading images or starting a SceneGraph render thread.
function markerGroup() as object
    group = { children: [], created: 0 }
    group.GetChildCount = function() as integer
        return m.children.Count()
    end function
    group.CreateChild = function(kind as string) as object
        checkArt(kind = "Poster", "wrong marker type")
        dot = { width: 0 }
        m.children.Push(dot)
        m.created++
        return dot
    end function
    group.GetChild = function(index as integer) as object
        return m.children[index]
    end function
    group.RemoveChildrenIndex = sub(count as integer, index as integer)
        for i = 1 to count
            m.children.Delete(index)
        end for
    end sub
    return group
end function

sub testHeroRotation()
    m.heroDots = markerGroup()
    m.featuredList = [1,2,3,4,5,6,7,8,9,10]
    for frame = 0 to 20
        m.heroIndex = frame mod 10
        paintHeroDots()
        checkArt(m.heroDots.GetChildCount() = 10, "wrong marker count")
        x = 815
        for i = 0 to 9
            dot = m.heroDots.GetChild(i)
            checkArt(dot.translation[0] = x and dot.translation[1] = 1, "marker moved")
            if i = m.heroIndex
                checkArt(dot.width = 32 and dot.loadWidth = 32 and dot.uri = "pkg:/images/dot-active.png", "active marker")
                x += 42
            else
                checkArt(dot.width = 8 and dot.loadWidth = 8 and dot.uri = "pkg:/images/dot-inactive.png", "inactive marker")
                x += 18
            end if
        end for
    end for
    print "Marker creations over 21 paints:" m.heroDots.created
    checkArt(m.heroDots.created = 10, "marker was recreated")
    m.featuredList = [1,2]
    paintHeroDots()
    checkArt(m.heroDots.GetChildCount() = 2, "extra markers after shrinking")
    m.featuredList = [1]
    paintHeroDots()
    checkArt(m.heroDots.GetChildCount() = 0, "single title has markers")
    print "PASS 10 marker nodes retained over 20 rotations"
end sub

sub testArtworkRetention()
    m.artCache = {}
    m.artOrder = []
    m.artBytes = 0
    files = CreateObject("roFileSystem")
    for i = 0 to 99
        key = "item" + i.ToStr()
        uri = "tmp:/" + key
        checkArt(WriteAsciiFile(uri, "x"), "fixture write")
        cacheArtwork(key, uri, 1)
    end for
    checkArt(m.artCache.Count() = 100 and files.Exists("tmp:/item0"), "evicted visible file")
    trimArtworkCache()
    checkArt(m.artCache.Count() = 96 and m.artBytes = 96, "file count budget")
    checkArt(not files.Exists("tmp:/item3") and files.Exists("tmp:/item4"), "FIFO file eviction")
    card = {}
    requestArt("item4", card, "posterUri")
    checkArt(card.posterUri = "tmp:/item4" and m.artOrder.Count() = 96, "cache hit")
    clearArtworkCache()
    checkArt(not files.Exists("tmp:/item4") and m.artOrder.Count() = 0 and m.artBytes = 0, "session cleanup")

    ' Model the worker's byte counts without allocating multi-megabyte fixtures.
    for i = 0 to 3
        key = "large" + i.ToStr()
        uri = "tmp:/" + key
        checkArt(WriteAsciiFile(uri, "x"), "large fixture write")
        cacheArtwork(key, uri, 4 * 1024 * 1024)
    end for
    trimArtworkCache()
    trimArtworkCache()
    checkArt(m.artCache.Count() = 3 and m.artBytes = 12 * 1024 * 1024, "byte budget")
    checkArt(not files.Exists("tmp:/large0") and files.Exists("tmp:/large1"), "byte eviction")
    clearArtworkCache()
    checkArt(m.artCache.Count() = 0 and not files.Exists("tmp:/large3"), "final cleanup")
    print "PASS 100 to 96 files and 16 to 12 MiB modeled bytes at page boundaries"
end sub
