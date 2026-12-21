sub init()
    for each id in ["hero", "heroArt", "heroTitle", "heroCopy", "heading", "detail", "detailArt", "detailMeta", "detailCopy", "rows", "actions", "status", "quickTimer", "progressTimer", "video"]
        m[id] = m.top.FindNode(id)
    end for
    m.rows.ObserveField("rowItemSelected", "onRowSelect")
    m.quickTimer.ObserveField("fire", "pollQuick")
    m.progressTimer.ObserveField("fire", "onProgressTimer")
    m.video.ObserveField("state", "onVideoState")
    m.tasks = {}
    m.taskId = 0
    m.imageTasks = {}
    m.imageId = 0
    m.artPending = {}
    m.artCache = {}
    m.epoch = 0
    m.history = []
    m.reportQueue = []
    m.reportBusy = false
    m.pendingLink = invalid
    m.attempt = invalid
    initAccount()
    showAccount()
end sub

sub onReady()
    m.top.SignalBeacon("AppLaunchComplete")
end sub

sub showPage(page as object, pushHistory = false as boolean)
    if pushHistory then m.history.Push(m.page)
    m.page = page
    m.epoch++
    m.artPending = {}
    m.busy = false
    m.item = invalid
    m.featured = invalid
    m.rows.content = invalid
    m.rows.visible = false
    m.hero.visible = false
    m.detail.visible = false
    m.heading.text = page.title
    m.status.text = "Loading..."
    setActions(["Home", "Libraries", "Search", "Profile"], ["home", "libraries", "search", "profile"], 326, 60)
    kind = page.kind
    if kind = "home"
        m.homeData = {}
        m.homeLeft = 3
        m.homeError = invalid
        fetch("resume", "/UserItems/Resume", { userId: m.userId, limit: "16", mediaTypes: "Video", fields: "Overview", enableUserData: "true" })
        fetch("nextUp", "/Shows/NextUp", { userId: m.userId, limit: "16", fields: "Overview", enableUserData: "true" })
        fetch("latest", "/Items/Latest", { userId: m.userId, limit: "24", includeItemTypes: "Movie,Episode", fields: "Overview", groupItems: "false" })
    else if kind = "libraries"
        fetch("listing", "/UserViews", { userId: m.userId })
    else if kind = "listing" or kind = "search"
        query = { userId: m.userId, startIndex: page.offset.ToStr(), limit: "40", enableTotalRecordCount: "true" }
        if kind = "search"
            query.searchTerm = page.term
            query.recursive = "true"
            query.includeItemTypes = "Movie,Series,Episode,Video"
        else
            query.parentId = page.id
            query.sortBy = "SortName"
        end if
        fetch("listing", "/Items", query)
    else if kind = "detail"
        setActions(["Back"], ["back"], 485, 838)
        fetch("detail", "/Items/" + page.id, { userId: m.userId })
    else if kind = "profile"
        title = "Profile"
        if m.profileName <> "" then title = m.profileName
        m.heading.text = title
        m.status.text = "Server: " + m.server
        setActions(["Sign Out", "Home"], ["signout", "home"], 88, 291)
    end if
end sub

sub showHome()
    m.history = []
    showPage({ kind: "home", title: "Home" })
end sub

sub setActions(labels as object, ids as object, x as integer, y as integer)
    m.actions.RemoveChildrenIndex(m.actions.GetChildCount(), 0)
    m.actionIds = ids
    m.selected = 0
    for i = 0 to labels.Count() - 1
        button = m.actions.CreateChild("Rectangle")
        button.translation = [x + i * 242, y]
        button.width = 224
        button.height = 63
        label = button.CreateChild("Label")
        label.width = 224
        label.height = 63
        label.horizAlign = "center"
        label.vertAlign = "center"
        label.font = "font:SmallBoldSystemFont"
        label.text = labels[i]
    end for
    focusActions()
end sub

sub focusActions()
    m.top.SetFocus(true)
    paintActions()
end sub

sub paintActions()
    for i = 0 to m.actions.GetChildCount() - 1
        color = "0x24242BFF"
        if i = m.selected and not m.rows.HasFocus() then color = "0xC41218FF"
        m.actions.GetChild(i).color = color
    end for
end sub

sub focusRows()
    if not m.rows.visible then return
    m.rows.SetFocus(true)
    paintActions()
end sub

function onKeyEvent(key as string, press as boolean) as boolean
    if not press or m.top.dialog <> invalid then return false
    if m.video.visible
        if key = "back"
            endPlayback("")
            return true
        end if
        return false
    end if
    if key = "back" then return goBack()
    if key = "options" and m.rows.HasFocus()
        focusActions()
        return true
    end if
    if m.rows.HasFocus()
        if key = "up"
            focusActions()
            return true
        else if key = "play"
            chooseRowItem(m.rows.rowItemFocused, true)
            return true
        end if
        return false
    end if
    if key = "down" and m.rows.visible
        focusRows()
        return true
    end if
    if key = "left" and m.selected > 0
        m.selected--
        paintActions()
    else if key = "right" and m.selected < m.actionIds.Count() - 1
        m.selected++
        paintActions()
    else if key = "OK"
        activate(m.actionIds[m.selected])
    else if key = "play" and m.page.kind = "detail"
        startPlayback(true)
    else
        return false
    end if
    return true
end function

function goBack() as boolean
    if m.page.kind = "quick" or m.page.kind = "signin"
        showAccount()
        return true
    end if
    if m.history.Count() > 0
        showPage(m.history.Pop())
        return true
    end if
    if m.page.kind <> "home" and m.page.kind <> "account"
        showHome()
        return true
    end if
    return false
end function

sub activate(action as string)
    if handleAccountAction(action) then return
    if action = "home"
        showHome()
    else if action = "libraries"
        showPage({ kind: "libraries", title: "Libraries" }, true)
    else if action = "search"
        openKeyboard("search", "Search your library", m.searchTerm)
    else if action = "featured" and m.featured <> invalid
        openItem(m.featured, false)
    else if action = "previous" or action = "more"
        page = { kind: m.page.kind, title: m.page.title, id: m.page.id, term: m.page.term, offset: m.page.offset + 40 }
        if action = "previous" then page.offset = m.page.offset - 40
        showPage(page)
    else if action = "back"
        ignore = goBack()
    else if action = "play" or action = "resume"
        startPlayback(action = "resume")
    else if action = "watched" and not m.busy
        method = "POST"
        if itemWatched(m.item) then method = "DELETE"
        m.busy = true
        sendApi("watched", method, "/UserPlayedItems/" + m.item.Id, { userId: m.userId }, {}, "onApi")
    end if
end sub

sub onRowSelect(event as object)
    if m.rows.HasFocus() then chooseRowItem(event.GetData(), false)
end sub

sub chooseRowItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.rows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card <> invalid then openItem(card.media, autoplay)
end sub

sub openItem(item as object, autoplay as boolean)
    if not validId(item.Id) then return
    if item.IsFolder = true or item.Type = "CollectionFolder"
        showPage({ kind: "listing", title: item.Name, id: item.Id, offset: 0 }, true)
    else
        showPage({ kind: "detail", title: item.Name, id: item.Id, autoplay: autoplay }, true)
    end if
end sub

sub onLaunch()
    link = m.top.launch
    if not validId(link.id) then return
    if link.mediaType <> "movie" and link.mediaType <> "episode" and link.mediaType <> "series" and link.mediaType <> "season" and link.mediaType <> "shortformvideo"
        return
    end if
    m.pendingLink = link
    openPendingLink()
end sub

sub openPendingLink()
    if m.pendingLink = invalid or m.token = "" then return
    if m.page.kind = "account" or m.page.kind = "signin" or m.page.kind = "quick" then return
    link = m.pendingLink
    m.pendingLink = invalid
    if m.video.visible then endPlayback("")
    if m.top.dialog <> invalid
        m.top.dialog.UnobserveField("buttonSelected")
        m.top.dialog.close = true
    end if
    if link.mediaType = "series" or link.mediaType = "season"
        showPage({ kind: "listing", title: "Episodes and seasons", id: link.id, offset: 0 }, true)
    else
        showPage({ kind: "detail", title: "Opening title", id: link.id, autoplay: true }, true)
    end if
end sub

function validId(id as dynamic) as boolean
    if GetInterface(id, "ifString") = invalid then return false
    return CreateObject("roRegex", "^([0-9a-fA-F]{32}|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$", "").IsMatch(id)
end function

sub finishHome(result as object)
    if result.code < 200 or result.code >= 300 then m.homeError = result.code
    m.homeData[result.tag] = responseItems(result.data)
    m.homeLeft--
    if m.homeLeft > 0 then return
    latest = m.homeData.latest
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "Continue Watching", m.homeData.resume)
    appendRow(root, "Next Up", m.homeData.nextUp)
    appendRow(root, "Latest", latest)
    for each candidates in [latest, m.homeData.nextUp, m.homeData.resume]
        for each candidate in candidates
            if type(candidate) = "roAssociativeArray"
                if validId(candidate.Id) and textOrEmpty(candidate.Name) <> ""
                    m.featured = candidate
                    exit for
                end if
            end if
        end for
        if m.featured <> invalid then exit for
    end for
    if m.featured <> invalid
        m.heroArt.uri = "pkg:/images/placeholder.png"
        heroPath = posterPath(m.featured, 420)
        if type(m.featured.BackdropImageTags) = "roArray"
            if m.featured.BackdropImageTags.Count() > 0
                heroPath = "/Items/" + m.featured.Id + "/Images/Backdrop/0?maxWidth=560"
            end if
        end if
        requestArt(heroPath, m.heroArt, "uri")
        m.heroTitle.text = m.featured.Name
        m.heroCopy.text = textOrEmpty(m.featured.Overview)
        m.hero.visible = true
        m.heading.text = ""
        setActions(["Home", "Libraries", "Search", "Profile", "View Featured"], ["home", "libraries", "search", "profile", "featured"], 326, 60)
    end if
    emptyMessage = "No titles available. Open Libraries or Search."
    if m.homeError <> invalid then emptyMessage = failureMessage(m.homeError)
    displayRows(root, emptyMessage)
end sub

sub finishListing(data as dynamic)
    root = CreateObject("roSGNode", "ContentNode")
    items = responseItems(data)
    appendRow(root, m.page.title, items)
    if m.page.offset <> invalid
        labels = ["Home", "Libraries", "Search", "Profile"]
        actions = ["home", "libraries", "search", "profile"]
        if m.page.offset > 0
            labels.Push("Previous Page")
            actions.Push("previous")
        end if
        hasMore = items.Count() = 40
        if data <> invalid and data.TotalRecordCount <> invalid then hasMore = m.page.offset + items.Count() < data.TotalRecordCount
        if hasMore
            labels.Push("Next Page")
            actions.Push("more")
        end if
        setActions(labels, actions, 326, 60)
    end if
    displayRows(root, "No matching titles.")
end sub

function responseItems(data as dynamic) as object
    if type(data) = "roArray" then return data
    if type(data) = "roAssociativeArray"
        if type(data.Items) = "roArray" then return data.Items
    end if
    return []
end function

sub appendRow(root as object, name as string, items as object)
    row = CreateObject("roSGNode", "ContentNode")
    row.title = name
    for each item in items
        if type(item) = "roAssociativeArray"
            if validId(item.Id) and GetInterface(item.Name, "ifString") <> invalid
                card = row.CreateChild("ContentNode")
                card.AddField("media", "assocarray", false)
                card.AddField("posterUri", "string", false)
                card.media = item
                card.title = item.Name
                card.HDPosterUrl = "pkg:/images/placeholder.png"
                card.posterUri = ""
                artPath = posterPath(item, 300)
                if artPath <> "" then requestArt(artPath, card, "posterUri")
            end if
        end if
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
end sub

sub displayRows(root as object, emptyMessage as string)
    if root.GetChildCount() = 0
        m.status.text = emptyMessage
        return
    end if
    m.rows.content = root
    m.rows.visible = true
    m.status.text = "OK  Details     Play  Resume     Options  Navigation"
end sub

sub showDetail(data as dynamic)
    if type(data) <> "roAssociativeArray"
        m.status.text = "Title unavailable."
        return
    end if
    if not validId(data.Id) or GetInterface(data.Name, "ifString") = invalid
        m.status.text = "Title unavailable."
        return
    end if
    m.item = data
    m.heading.text = data.Name
    m.detailArt.uri = "pkg:/images/placeholder.png"
    requestArt(posterPath(data, 450), m.detailArt, "uri")
    metadata = textOrEmpty(data.Type)
    if data.ProductionYear <> invalid then metadata = metadata + "   /   " + data.ProductionYear.ToStr()
    if textOrEmpty(data.OfficialRating) <> "" then metadata = metadata + "   /   " + data.OfficialRating
    if textOrEmpty(data.SeriesName) <> "" then metadata = metadata + "   /   " + data.SeriesName
    m.detailMeta.text = metadata
    m.detailCopy.text = textOrEmpty(data.Overview)
    m.detail.visible = true
    updateDetailActions()
    m.status.text = ""
    if m.page.autoplay = true
        m.page.autoplay = false
        startPlayback(true)
    end if
end sub

sub updateDetailActions()
    labels = ["Play"]
    actions = ["play"]
    if itemTicks(m.item) > 0
        labels.Push("Resume")
        actions.Push("resume")
    end if
    if itemWatched(m.item)
        labels.Push("Mark Unwatched")
    else
        labels.Push("Mark Watched")
    end if
    actions.Push("watched")
    labels.Push("Back")
    actions.Push("back")
    setActions(labels, actions, 485, 838)
end sub

function posterPath(item as object, width as integer) as string
    if type(item.ImageTags) = "roAssociativeArray"
        if textOrEmpty(item.ImageTags.Primary) <> "" then return "/Items/" + urlEscape(item.Id) + "/Images/Primary?maxWidth=" + width.ToStr() + "&tag=" + urlEscape(textOrEmpty(item.ImageTags.Primary))
    end if
    if validId(item.SeriesId) and textOrEmpty(item.SeriesPrimaryImageTag) <> ""
        return "/Items/" + urlEscape(item.SeriesId) + "/Images/Primary?maxWidth=" + width.ToStr() + "&tag=" + urlEscape(textOrEmpty(item.SeriesPrimaryImageTag))
    end if
    return ""
end function

sub requestArt(path as string, target as object, field as string)
    if path = "" or target = invalid then return
    cached = m.artCache[path]
    if cached <> invalid
        applyArt(target, field, cached)
        return
    end if
    pending = m.artPending[path]
    if pending = invalid
        pending = []
        m.artPending[path] = pending
        m.imageId++
        key = "art-" + m.imageId.ToStr()
        task = CreateObject("roSGNode", "ImageTask")
        task.id = key
        m.imageTasks[key] = task
        task.ObserveField("response", "onArt")
        task.request = { key: path, server: m.server, path: path, authorization: authHeader(), epoch: m.epoch }
        task.control = "RUN"
    end if
    pending.Push({ nodeRef: target, field: field })
end sub

sub applyArt(target as object, field as string, uri as string)
    if target = invalid then return
    if field = "uri"
        target.uri = uri
    else if field = "posterUri"
        target.posterUri = uri
    end if
end sub

sub onArt(event as object)
    task = event.GetRoSGNode()
    result = event.GetData()
    task.UnobserveField("response")
    m.imageTasks.Delete(task.id)
    if result = invalid then return
    key = result.key
    pending = m.artPending[key]
    if pending <> invalid then m.artPending.Delete(key)
    if result.ok and type(result.uri) = "roString" and result.uri <> "" and result.epoch = m.epoch
        m.artCache[key] = result.uri
        if pending <> invalid
            for each target in pending
                if target.nodeRef <> invalid then applyArt(target.nodeRef, target.field, result.uri)
            end for
        end if
    else if type(result.uri) = "roString" and result.uri <> ""
        files = CreateObject("roFileSystem")
        if files.Exists(result.uri) then files.Delete(result.uri)
    end if
end sub

function textOrEmpty(value as dynamic) as string
    if GetInterface(value, "ifString") <> invalid then return value
    return ""
end function

function itemTicks(item as object) as longinteger
    if type(item.UserData) = "roAssociativeArray"
        if item.UserData.PlaybackPositionTicks <> invalid then return item.UserData.PlaybackPositionTicks
    end if
    return 0&
end function

function itemWatched(item as object) as boolean
    if type(item.UserData) = "roAssociativeArray" then return item.UserData.Played = true
    return false
end function

sub fetch(tag as string, path as string, query as object)
    sendApi(tag, "GET", path, query, {}, "onApi")
end sub

sub sendApi(tag as string, method as string, path as string, query as object, body as object, callback as string)
    enqueueTask({ tag: tag, method: method, path: path, query: query, body: body, server: m.server, authorization: authHeader(), epoch: m.epoch }, callback)
end sub

sub enqueueTask(request as object, callback as string)
    m.taskId++
    key = m.taskId.ToStr()
    task = CreateObject("roSGNode", "JellyfinTask")
    task.id = key
    m.tasks[key] = task
    task.ObserveField("response", callback)
    task.request = request
    task.control = "RUN"
end sub

sub onApi(event as object)
    task = event.GetRoSGNode()
    result = event.GetData()
    task.UnobserveField("response")
    m.tasks.Delete(task.id)
    if result.epoch <> m.epoch then return
    tag = result.tag
    if handleAccountResult(result) then return
    if result.code = 401
        forgetSession()
        showAccount()
        m.status.text = "Session expired. Sign in again."
        return
    end if
    if tag = "resume" or tag = "nextUp" or tag = "latest"
        finishHome(result)
        return
    end if
    m.busy = false
    if result.code < 200 or result.code >= 300
        m.status.text = failureMessage(result.code)
        return
    end if
    if tag = "listing"
        finishListing(result.data)
    else if tag = "detail"
        showDetail(result.data)
    else if tag = "watched"
        fetch("detail", "/Items/" + m.item.Id, { userId: m.userId })
    else if tag = "playback"
        playNegotiated(result.data)
    end if
end sub

function failureMessage(code as integer) as string
    if code = -1 then return "Jellyfin returned an unreadable response."
    if code = -2 then return "Jellyfin returned a response that was too large."
    if code <= 0 then return "Could not reach Jellyfin. Check your server address and connection."
    if code = 401 or code = 403 then return "Jellyfin denied this request (" + code.ToStr() + ")."
    return "Jellyfin request failed (" + code.ToStr() + "). Try again."
end function
