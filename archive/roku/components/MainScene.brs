sub init()
    ids = [
        "loading", "empty", "emptyTitle", "emptyHint", "auth", "authMark", "authHeading", "authServer",
        "authStatus", "quickCode", "profile", "profileAvatarBox", "profileInitialLabel", "profileNameLabel",
        "profileSubLabel", "profileServerValue", "profileSessionValue", "profilePlaybackValue",
        "profileDeviceValue", "hero", "heroBackdrop", "heroProgressTrack", "heroProgressFill", "heroEyebrow", "heroLogo", "heroTitle", "heroMeta",
        "heroCopy", "heroButtons", "heroDots", "heading", "subheading", "detail", "detailBackdrop",
        "detailArtFrame", "detailArt", "detailKicker", "detailTitle", "detailMeta", "detailCopy", "rows",
        "photoView", "photoImage", "photoCaption",
        "settingsView", "settingsTabs", "settingsList", "dashboardView", "dashboardList",
        "liveTabs", "autoTimer",
        "seasons", "episodeRows", "channelRows", "guideRows", "peopleRows", "actions", "status", "topbar",
        "brandMark", "navGroup", "navLiveTv", "quickTimer", "progressTimer", "heroTimer", "video"
    ]
    for each id in ids
        m[id] = m.top.FindNode(id)
    end for
    m.navIds = ["home", "libraries", "livetv", "search", "devices", "profile", "playlists"]
    m.navItems = [
        { key: "home", bg: m.top.FindNode("navHomeBg"), accent: m.top.FindNode("navHomeAccent"), label: m.top.FindNode("navHomeLabel"), node: m.top.FindNode("navHome"), persistent: false, w: 118, h: 52 },
        { key: "libraries", bg: m.top.FindNode("navLibrariesBg"), accent: m.top.FindNode("navLibrariesAccent"), label: m.top.FindNode("navLibrariesLabel"), node: m.top.FindNode("navLibraries"), persistent: false, w: 142, h: 52 },
        { key: "livetv", bg: m.top.FindNode("navLiveTvBg"), accent: m.top.FindNode("navLiveTvAccent"), label: m.top.FindNode("navLiveTvLabel"), node: m.top.FindNode("navLiveTv"), persistent: false, w: 128, h: 52 },
        { key: "search", bg: m.top.FindNode("navSearchBg"), accent: m.top.FindNode("navSearchAccent"), label: m.top.FindNode("navSearchLabel"), node: m.top.FindNode("navSearch"), persistent: true, w: 316, h: 52 },
        { key: "devices", bg: m.top.FindNode("navDevicesBg"), accent: m.top.FindNode("navDevicesAccent"), label: m.top.FindNode("navDevicesLabel"), node: m.top.FindNode("navDevices"), persistent: false, w: 130, h: 52 },
        { key: "profile", bg: m.top.FindNode("navProfileBg"), accent: m.top.FindNode("navProfileAccent"), label: m.top.FindNode("navProfileLabel"), node: m.top.FindNode("navProfile"), persistent: true, w: 270, h: 52 },
        { key: "playlists", bg: m.top.FindNode("navPlaylistsBg"), accent: m.top.FindNode("navPlaylistsAccent"), label: m.top.FindNode("navPlaylistsLabel"), node: m.top.FindNode("navPlaylists"), persistent: false, w: 136, h: 52 }
    ]
    initNavPills()
    m.tasks = {}
    m.taskId = 0
    m.imageTasks = {}
    m.imageId = 0
    m.artPending = {}
    m.artQueue = []
    m.artCache = {}
    m.artOrder = []
    m.artBytes = 0
    m.epoch = 0
    m.searchEpoch = 0
    m.searchGroups = []
    m.searchCategory = invalid
    m.searchReturnBookmark = invalid
    m.history = []
    m.reportQueue = []
    m.reportBusy = false
    m.pendingLink = invalid
    m.attempt = invalid
    m.page = { kind: "boot", title: "", activeNav: "home" }
    m.focusArea = "nav"
    m.selected = 0
    m.navSelected = 0
    m.heroSelected = 0
    m.heroIndex = 0
    m.heroIds = ["heroPlay", "featured"]
    m.heroPrimary = [true, false]
    m.featuredList = []
    m.featured = invalid
    m.item = invalid
    m.actionIds = []
    m.actionLabels = []
    m.actionPrimary = []
    m.actionVertical = false
    m.homeData = {}
    m.homeLeft = 0
    m.homeError = invalid
    m.busy = false
    m.keyboardMode = ""
    m.forceHls = false
    m.startTicks = 0&
    m.heroArtPath = ""
    m.heroLogoPath = ""
    m.activeNav = "home"
    m.seasonItems = []
    m.seasonIndex = 0
    m.seasonId = ""
    m.episodeOffset = 0
    m.episodeTotal = 0
    m.episodeHasMore = false
    m.firstEpisode = invalid
    m.nextEpisode = invalid
    m.playbackFinished = false
    m.focusBeforePlayback = "actions"
    m.liveTvAvailable = false
    m.liveTvOffset = 0
    m.liveTvTotal = 0
    m.liveTvChannels = []
    m.liveTvPrograms = []
    m.liveTunedChannelId = ""
    m.liveTuneSeq = 0
    m.liveCloseQueue = []
    m.liveCloseBusy = false
    m.libraryTypes = {}
    m.browseGroups = ""
    m.currentBrowseItems = []
    m.photoItems = []
    m.photoIndex = 0
    m.photoReturnFocus = invalid
    m.devices = []
    m.playOnItemId = ""
    m.settingsSection = 0
    m.settingsSelected = 0
    m.pendingAutoplayNext = invalid
    m.isAdmin = false
    m.dashEpoch = 0
    m.dashPending = 0
    m.dashRows = []
    m.dashSelected = 0
    m.dashFailures = 0
    m.dvrPermission = false
    m.dvrEpoch = 0
    m.liveSection = 0
    m.selectedChannelId = ""
    m.selectedTimerId = ""
    m.recordings = []
    m.timers = []
    m.confirmAction = ""
    m.confirmProgramId = ""
    m.confirmTimerId = ""
    m.confirmLabel = ""
    m.defaultTimer = invalid
    m.cast = []
    m.person = invalid
    m.peopleTitle = ""
    m.personItems = []
    m.peopleFocusBookmark = invalid
    m.playlistSeedIds = []
    m.playlistReturnItem = invalid
    m.playlistEntries = []
    m.playlistsBookmark = invalid
    m.playlistEpoch = 0
    m.playlistCanEdit = true
    m.playlistConfirm = ""
    m.playlistConfirmEntryId = ""
    m.playlistConfirmLabel = ""
    m.playlistFocusEntryId = ""
    m.playlistFocusNewIndex = -1
    m.playlistRefreshing = false
    m.playlistSource = "server"
    m.localPlaylist = invalid
    m.localPlaylistSectionRef = invalid
    m.localAvailableIds = {}
    m.localConfirm = ""
    m.localFocusEntryId = ""
    m.localFocusNewIndex = -1
    m.localRefreshing = false
    m.rows.ObserveField("rowItemSelected", "onRowSelect")
    m.episodeRows.ObserveField("rowItemSelected", "onEpisodeSelect")
    m.peopleRows.ObserveField("rowItemSelected", "onPeopleSelect")
    m.channelRows.ObserveField("rowItemSelected", "onChannelSelect")
    m.guideRows.ObserveField("rowItemSelected", "onGuideSelect")
    m.quickTimer.ObserveField("fire", "pollQuick")
    m.progressTimer.ObserveField("fire", "onProgressTimer")
    m.heroTimer.ObserveField("fire", "onHeroTimer")
    m.autoTimer.ObserveField("fire", "onAutoTimer")
    m.video.ObserveField("state", "onVideoState")
    m.heroTimer.control = "stop"
    initHeroButtons()
    initAccount()
    showAccount()
end sub

sub initHeroButtons()
    m.heroButtons.RemoveChildrenIndex(m.heroButtons.GetChildCount(), 0)
    addPill(m.heroButtons, 0, 0, 200, 58, "Play")
    addPill(m.heroButtons, 216, 0, 248, 58, "More Info")
    paintHeroButtons()
end sub

sub onReady()
    m.top.SignalBeacon("AppLaunchComplete")
end sub

sub showHome()
    m.history = []
    showPage({ kind: "home", title: "Home", activeNav: "home" })
end sub

sub showPage(page as object, pushHistory = false as boolean, returnFocus = invalid as dynamic)
    if pushHistory and m.page <> invalid and m.page.kind <> "boot"
        m.history.Push({ page: m.page, focus: capturePageFocus() })
    end if
    if page.activeNav = invalid then
        if page.kind = "home" then
            page.activeNav = "home"
        else if page.kind = "libraries" then
            page.activeNav = "libraries"
        else if page.kind = "livetv" then
            page.activeNav = "livetv"
        else if page.kind = "search" then
            page.activeNav = "search"
        else if page.kind = "devices" then
            page.activeNav = "devices"
        else if page.kind = "playlists" or page.kind = "playlist" or page.kind = "playlistPicker" then
            page.activeNav = "playlists"
        else if page.kind = "profile" then
            page.activeNav = "profile"
        else
            page.activeNav = m.activeNav
        end if
    end if
    m.activeNav = page.activeNav
    m.page = page
    m.returnFocus = returnFocus
    m.epoch++
    m.searchEpoch++
    m.dvrEpoch++
    m.playlistEpoch++
    m.liveTuneSeq++
    m.artPending = {}
    m.artQueue = []
    m.busy = false
    m.item = invalid
    m.featured = invalid
    m.featuredList = []
    m.heroIndex = 0
    m.heroTimer.control = "stop"
    m.rows.content = invalid
    m.rows.visible = false
    m.seasons.RemoveChildrenIndex(m.seasons.GetChildCount(), 0)
    m.seasons.visible = false
    m.episodeRows.content = invalid
    m.episodeRows.visible = false
    m.channelRows.content = invalid
    m.channelRows.visible = false
    m.guideRows.content = invalid
    m.guideRows.visible = false
    m.peopleRows.content = invalid
    m.peopleRows.visible = false
    m.seasonItems = []
    m.seasonIndex = 0
    m.seasonId = ""
    m.episodeOffset = 0
    m.episodeTotal = 0
    m.episodeHasMore = false
    m.firstEpisode = invalid
    m.nextEpisode = invalid
    m.playbackFinished = false
    setDetailLayout(false)
    m.hero.visible = false
    m.heroDots.RemoveChildrenIndex(m.heroDots.GetChildCount(), 0)
    m.detail.visible = false
    m.photoView.visible = false
    m.heroBackdrop.uri = ""
    m.heroLogo.uri = ""
    m.detailBackdrop.uri = ""
    m.detailArt.uri = ""
    m.photoImage.uri = ""
    trimArtworkCache()
    m.settingsView.visible = false
    m.dashboardView.visible = false
    m.liveTabs.visible = false
    m.confirmAction = ""
    m.dashEpoch++
    m.dashPending = 0
    m.autoTimer.control = "stop"
    m.pendingAutoplayNext = invalid
    m.photoItems = []
    m.photoReturnFocus = invalid
    m.actions.RemoveChildrenIndex(m.actions.GetChildCount(), 0)
    m.actions.visible = false
    m.actionIds = []
    m.actionLabels = []
    m.actionPrimary = []
    m.actionVertical = false
    m.browseGroups = ""
    m.auth.visible = false
    m.profile.visible = false
    m.loading.visible = false
    m.loading.translation = [64, 112]
    m.empty.visible = false
    m.heading.visible = true
    m.heading.text = textOrEmpty(page.title)
    m.subheading.visible = false
    m.subheading.text = ""
    m.status.text = ""
    m.topbar.visible = true
    m.navGroup.visible = m.token <> ""
    m.focusArea = "nav"
    m.selected = 0
    m.navSelected = navIndexOf(m.activeNav)
    m.top.SetFocus(true)
    paintNav()
    paintHeroButtons()
    paintActions()
    kind = page.kind
    if kind = "home"
        m.homeData = {}
        m.homeLeft = 3
        m.homeError = invalid
        m.heading.visible = false
        m.subheading.visible = false
        m.loading.visible = true
        m.status.text = "Loading your library..."
        fetch("resume", "/UserItems/Resume", { userId: m.userId, limit: "16", mediaTypes: "Video", fields: "Overview,Genres", enableUserData: "true" })
        fetch("nextUp", "/Shows/NextUp", { userId: m.userId, limit: "16", fields: "Overview,Genres", enableUserData: "true" })
        fetch("latest", "/Items/Latest", { userId: m.userId, limit: "24", includeItemTypes: "Movie,Episode", fields: "Overview,Genres", groupItems: "false" })
    else if kind = "libraries"
        m.subheading.text = "Choose a library to browse."
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading libraries..."
        fetch("listing", "/UserViews", { userId: m.userId })
    else if kind = "livetv"
        m.heading.text = "Live TV"
        m.subheading.text = "Loading channels..."
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading Live TV channels..."
        if page.section <> invalid then m.liveSection = page.section else m.liveSection = 0
        offset = 0
        if page.offset <> invalid then offset = page.offset
        m.liveTvOffset = offset
        fetch("dvrProbe", "/LiveTv/Timers", { isActive: "false", isScheduled: "true" })
        if m.liveSection = 1
            m.liveTabs.visible = true
            paintLiveTabs()
            fetch("dvrRecordings", "/LiveTv/Recordings", { userId: m.userId, limit: "100", enableUserData: "true", fields: "Overview" })
        else if m.liveSection = 2
            m.liveTabs.visible = true
            paintLiveTabs()
            fetch("dvrTimers", "/LiveTv/Timers", { isActive: "false", isScheduled: "true" })
        else
            fetch("liveChannels", "/LiveTv/Channels", {
                userId: m.userId, startIndex: offset.ToStr(), limit: "40",
                addCurrentProgram: "true", enableTotalRecordCount: "true"
            })
        end if
    else if kind = "people"
        m.heading.text = "Cast & Crew"
        m.heading.visible = true
        m.subheading.text = m.peopleTitle
        m.subheading.visible = m.peopleTitle <> ""
        setActions(["Back"], ["back"], 64, 224, false, 180, 58, -1)
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        showPeopleRows()
    else if kind = "person"
        if m.person = invalid or not validId(m.person.Id)
            showDetailError("Person unavailable.", "Choose a cast or director entry again. Press Back to return.")
            return
        end if
        setDetailLayout(true)
        m.heading.visible = false
        m.subheading.visible = false
        m.detail.visible = true
        m.detailBackdrop.uri = "pkg:/images/hero-placeholder.png"
        m.detailArt.uri = "pkg:/images/hero-placeholder.png"
        art = personArtPath(m.person, 300)
        if art <> "" then requestArt(art, m.detailArt, "uri")
        m.detailKicker.text = "CAST & CREW"
        m.detailTitle.text = textOrEmpty(m.person.Name)
        role = textOrEmpty(m.person.Role)
        if role = "" then role = textOrEmpty(m.person.Type)
        if role = "" then role = "Person"
        m.detailMeta.text = role
        m.detailCopy.text = "Loading related titles..."
        setActions(["Refresh", "Back"], ["personRefresh", "back"], 416, 560, false, 0, 60, -1)
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        m.status.text = "Loading related titles..."
        fetch("personItems", "/Users/" + urlEscape(m.userId) + "/Items", { userId: m.userId,
            personIds: m.person.Id, recursive: "true", startIndex: "0", limit: "50",
            fields: "Overview,Genres", enableTotalRecordCount: "true" })
    else if kind = "playlists"
        if m.playlistSource = "local" and page.mode <> "pick"
            showLocalPlaylistPage()
            return
        end if
        m.heading.text = "Playlists"
        if page.mode = "pick" and m.playlistReturnItem <> invalid
            m.heading.text = "Add to Playlist"
            m.subheading.text = textOrEmpty(m.playlistReturnItem.Name)
            setActions(["This Device (Local)", "New Playlist", "Refresh", "Back"], ["localPickAdd", "playlistNew", "playlistRefresh", "back"], 64, 224, false, 260, 58, -1)
        else
            m.subheading.text = "Server playlists on your Jellyfin library."
            setActions(["Create", "Refresh", "Local Playlists", "Back"], ["playlistCreate", "playlistRefresh", "playlistsLocal", "back"], 64, 224, false, 220, 58, -1)
        end if
        m.heading.visible = true
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading playlists..."
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        fetch("playlistList", "/Users/" + urlEscape(m.userId) + "/Items", { userId: m.userId,
            recursive: "true", startIndex: "0", limit: "50", includeItemTypes: "Playlist", fields: "Overview,Genres" })
    else if kind = "playlist"
        m.heading.text = textOrEmpty(page.title)
        m.heading.visible = true
        m.subheading.text = "Loading playlist items..."
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading playlist items..."
        m.playlistCanEdit = true
        m.playlistConfirm = ""
        m.playlistFocusEntryId = ""
        m.playlistFocusNewIndex = -1
        m.playlistRefreshing = false
        updatePlaylistActions()
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        fetch("playlistMeta", "/Playlists/" + urlEscape(page.id), {})
        fetch("playlistEntries", "/Playlists/" + urlEscape(page.id) + "/Items", { userId: m.userId,
            startIndex: "0", limit: "50" })
    else if kind = "devices"
        m.heading.text = "Devices"
        m.subheading.text = "Loading controllable sessions..."
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading devices..."
        fetch("devices", "/Sessions", { controllableByUserId: m.userId })
    else if kind = "listing" or kind = "search"
        query = { userId: m.userId, startIndex: page.offset.ToStr(), limit: "40", enableTotalRecordCount: "true" }
        if kind = "search"
            query.searchTerm = page.term
            query.recursive = "true"
            query.includeItemTypes = "Movie,Series,Episode,Audio,MusicAlbum,Playlist,Photo,Person,TvChannel,Video"
            m.heading.text = "Search"
            m.subheading.text = "Results for " + Chr(34) + textOrEmpty(page.term) + Chr(34)
            m.searchCategory = invalid
            m.searchGroups = []
        else
            query.parentId = page.id
            query.sortBy = "SortName"
            m.heading.text = textOrEmpty(page.title)
            m.subheading.text = "Browsing " + textOrEmpty(page.title)
        end if
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading titles..."
        fetch("listing", "/Items", query)
    else if kind = "searchCategory"
        group = searchGroupByLabel(textOrEmpty(page.group))
        if group = invalid
            ignore = goBack()
            return
        end if
        m.searchCategory = { label: group.label, types: group.types, term: textOrEmpty(page.term) }
        m.heading.text = group.label + " results"
        m.subheading.text = "Results for " + Chr(34) + textOrEmpty(page.term) + Chr(34)
        m.subheading.visible = true
        m.loading.visible = true
        m.loading.translation = [64, 232]
        m.status.text = "Loading " + group.label + " results..."
        setActions(["Refresh", "Back"], ["searchCategoryRetry", "back"], 64, 224, false, 220, 58, -1)
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        fetch("searchCategory", "/Items", searchCategoryQuery(page.offset.ToStr()))
        return
    else if kind = "detail"
        m.heading.visible = false
        m.subheading.visible = false
        m.loading.visible = true
        m.status.text = "Loading title..."
        fetch("detail", "/Items/" + urlEscape(page.id), { userId: m.userId, fields: "Overview,Genres,People" })
    else if kind = "profile"
        m.heading.visible = false
        m.subheading.visible = false
        m.loading.visible = false
        showProfileView()
        return
    else if kind = "settings"
        showSettingsView()
        return
    else if kind = "dashboard"
        if not m.isAdmin then
            showHome()
            return
        end if
        showDashboardView()
        return
    end if
end sub

sub showProfileView()
    m.profile.visible = true
    m.loading.visible = false
    m.empty.visible = false
    name = m.profileName
    if name = "" then name = "Jellyfin profile"
    m.profileInitialLabel.text = "J"
    if Len(name) > 0 then m.profileInitialLabel.text = UCase(Left(name, 1))
    m.profileNameLabel.text = name
    serverText = "Not connected"
    if m.server <> "" then serverText = m.server
    m.profileSubLabel.text = "Signed in to " + serverText
    m.profileServerValue.text = serverText
    m.profileSessionValue.text = "In memory only  /  cleared on sign out or exit"
    m.profilePlaybackValue.text = "Roku native player  /  Direct Play and HLS"
    paintProfileActions()
    m.focusArea = "nav"
    m.selected = 0
    m.navSelected = navIndexOf("profile")
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
    m.status.text = statusHint()
end sub

sub paintProfileActions()
    motion = "On"
    if m.reduceMotion then motion = "Off"
    quality = "Full"
    if m.artSaver then quality = "Data Saver"
    m.profilePlaybackValue.text = "Roku native player  /  " + quality + " art"
    m.profileDeviceValue.text = motion
    labels = []
    ids = []
    if m.isAdmin
        labels.Push("Dashboard")
        ids.Push("dashboard")
    end if
    labels.Push("Settings")
    ids.Push("settings")
    labels.Push("Sign Out")
    ids.Push("signout")
    setActions(labels, ids, 422, 770, false, 260, 66, -1)
end sub

function statusHint() as string
    if m.focusArea = "seasons" then return "Left/Right  Season    OK  Episodes    Up  Actions    Down  Episodes"
    if m.focusArea = "episodeRows" and m.page.kind = "livetv" and m.liveSection = 2
        return "OK  Select timer    Up  Actions    Options  Navigation"
    end if
    if m.focusArea = "episodeRows" then return "OK  Details    Play  Resume    Up  Seasons    Options  Navigation"
    if m.focusArea = "peopleRows" then return "OK  Person details    Up  Actions    Options  Navigation"
    if m.page.kind = "people" then return "Down  Cast & Directors    Back  Title details"
    if m.page.kind = "person" then return "Down  Related titles    OK  Details    Back  Cast & Crew"
    if m.page.kind = "dashboard" then return "Down  Summary    Refresh    Back  Profile"
    if m.focusArea = "settingsTabs" then return "Left/Right  Section    Down  Preferences    Back  Profile"
    if m.focusArea = "settingsList" then return "Up/Down  Preference    Left/Right/OK  Change    Back  Profile"
    if m.focusArea = "photo" then return "Left/Right  Previous/Next Photo    Back  Return"
    if m.focusArea = "liveTabs" then return "Left/Right  Live TV section    OK  Open    Back  Return"
    if m.page.kind = "livetv" and m.liveSection = 1 then return "OK  Recording details    Play  Play    Back  Live TV"
    if m.page.kind = "livetv" and m.liveSection = 2 then return "Down  Timers    Cancel Timer requires confirmation    Back  Live TV"
    if m.focusArea = "channels" then return "OK  Tune    Play  Tune    Up  Actions    Down  Guide"
    if m.focusArea = "guide" then return "OK  Tune Channel    Play  Tune    Up  Channels    Options  Navigation"
    if m.page.kind = "detail" then return "OK  Select    Play  Resume    Back  Return"
    if m.page.kind = "devices" then return "OK  Play On    Down  Devices    Refresh    Back  Return"
    if m.playlistSource = "local" and m.localConfirm = "remove"
        return "OK  Confirm Remove or Keep    Back  Cancel"
    end if
    if m.playlistSource = "local" and m.localPlaylist <> invalid
        return "OK  Select    Play  Play    Back  Return"
    end if
    if m.playlistSource = "local" then return "OK  Create    Back  Return"
    if m.page.kind = "playlists" then return "OK  Select    Down  Playlists    Back  Return"
    if m.page.kind = "playlist" then return "Down  Playlist Items    OK  Details    Back  Playlists"
    if m.focusArea = "rows" and m.page.kind = "playlists" and m.page.mode = "pick"
        return "OK  Add to playlist    Back  Title details"
    end if
    if m.page.kind = "profile" then return "Down  Actions    OK  Select    Back  Return"
    if m.page.kind = "searchCategory" then return "OK  Details    Up  Actions    Down  Results    Back  Search"
    if m.page.kind = "search" then return "Down  Groups    Up  Show All    OK  Details    Back  Return"
    if m.page.kind = "home" then return "OK  Open    Play  Resume    Options  Navigation"
    return "OK  Open    Play  Resume    Options  Navigation"
end function

sub setActions(labels as object, ids as object, x as integer, y as integer, vertical = false as boolean, fixedWidth = 0 as integer, buttonHeight = 64 as integer, primaryIndex = -1 as integer)
    m.actions.RemoveChildrenIndex(m.actions.GetChildCount(), 0)
    m.actionIds = ids
    m.actionLabels = labels
    m.actionVertical = vertical
    m.actionPrimary = []
    m.actions.translation = [x, y]
    cursor = 0
    for i = 0 to labels.Count() - 1
        w = fixedWidth
        if w <= 0 then w = buttonWidth(labels[i], buttonHeight)
        if vertical
            bx = 0
            by = cursor
            cursor = cursor + buttonHeight + 14
        else
            bx = cursor
            by = 0
            cursor = cursor + w + 16
        end if
        addPill(m.actions, bx, by, w, buttonHeight, labels[i])
        primary = false
        if i = primaryIndex then primary = true
        m.actionPrimary.Push(primary)
    end for
    m.actions.visible = labels.Count() > 0
    if m.selected >= labels.Count() then m.selected = 0
    if m.selected < 0 then m.selected = 0
    paintActions()
end sub

function buttonWidth(label as string, height as integer) as integer
    w = 72 + Len(label) * 17
    if w < 140 then w = 140
    if w > 460 then w = 460
    return w
end function

sub buildCapsule(group as object, w as integer, h as integer, leftUri as string, rightUri as string, centerColor as string)
    cap = Int(h / 2)
    midW = w - cap * 2
    if midW < 0 then midW = 0
    leftCap = group.CreateChild("Poster")
    leftCap.translation = [0, 0]
    leftCap.width = cap
    leftCap.height = h
    leftCap.loadWidth = 32
    leftCap.loadHeight = 64
    leftCap.loadDisplayMode = "scaleToFill"
    leftCap.uri = leftUri
    mid = group.CreateChild("Rectangle")
    mid.translation = [cap, 0]
    mid.width = midW
    mid.height = h
    mid.color = centerColor
    rightCap = group.CreateChild("Poster")
    rightCap.translation = [cap + midW, 0]
    rightCap.width = cap
    rightCap.height = h
    rightCap.loadWidth = 32
    rightCap.loadHeight = 64
    rightCap.loadDisplayMode = "scaleToFill"
    rightCap.uri = rightUri
end sub

sub buildRingCapsule(group as object, w as integer, h as integer)
    cap = Int(h / 2)
    midW = w - cap * 2
    if midW < 0 then midW = 0
    leftCap = group.CreateChild("Poster")
    leftCap.translation = [0, 0]
    leftCap.width = cap
    leftCap.height = h
    leftCap.loadWidth = 32
    leftCap.loadHeight = 64
    leftCap.loadDisplayMode = "scaleToFill"
    leftCap.uri = "pkg:/images/pill-ring-l.png"
    topBar = group.CreateChild("Rectangle")
    topBar.translation = [cap, 0]
    topBar.width = midW
    topBar.height = 3
    topBar.color = uiColor("white")
    botBar = group.CreateChild("Rectangle")
    botBar.translation = [cap, h - 3]
    botBar.width = midW
    botBar.height = 3
    botBar.color = uiColor("white")
    rightCap = group.CreateChild("Poster")
    rightCap.translation = [cap + midW, 0]
    rightCap.width = cap
    rightCap.height = h
    rightCap.loadWidth = 32
    rightCap.loadHeight = 64
    rightCap.loadDisplayMode = "scaleToFill"
    rightCap.uri = "pkg:/images/pill-ring-r.png"
end sub

sub initNavPills()
    for i = 0 to m.navItems.Count() - 1
        entry = m.navItems[i]
        parent = entry.node
        if parent <> invalid
            w = entry.w
            h = entry.h
            entry.bg.visible = false
            entry.accent.visible = false
            pillGroup = parent.CreateChild("Group")
            if entry.persistent
                buildCapsule(pillGroup, w, h, "pkg:/images/pill-dark-l.png", "pkg:/images/pill-dark-r.png", "0x2C2C36EB")
            else
                buildCapsule(pillGroup, w, h, "pkg:/images/pill-nav-l.png", "pkg:/images/pill-nav-r.png", uiColor("navActive"))
            end if
            ringGroup = parent.CreateChild("Group")
            ringGroup.translation = [-3, -3]
            buildRingCapsule(ringGroup, w + 6, h + 6)
            ringGroup.visible = false
            entry.pill = pillGroup
            entry.ring = ringGroup
            ' Move pill chrome behind icon & label so text stays sharp on top.
            parent.RemoveChild(entry.label)
            if entry.key = "search"
                icon = parent.FindNode("navSearchIcon")
                if icon <> invalid
                    parent.RemoveChild(icon)
                    parent.AppendChild(icon)
                end if
            else if entry.key = "profile"
                av = parent.FindNode("navProfileAvatar")
                if av <> invalid
                    parent.RemoveChild(av)
                    parent.AppendChild(av)
                end if
            end if
            parent.AppendChild(entry.label)
        end if
    end for
end sub

sub addPill(parent as object, x as integer, y as integer, w as integer, h as integer, labelText as string)
    button = parent.CreateChild("Group")
    button.translation = [x, y]
    ring = button.CreateChild("Group")
    ring.translation = [-3, -3]
    buildRingCapsule(ring, w + 6, h + 6)
    ring.visible = false
    bgDark = button.CreateChild("Group")
    buildCapsule(bgDark, w, h, "pkg:/images/pill-dark-l.png", "pkg:/images/pill-dark-r.png", "0x2C2C36EB")
    bgWhite = button.CreateChild("Group")
    buildCapsule(bgWhite, w, h, "pkg:/images/pill-white-l.png", "pkg:/images/pill-white-r.png", uiColor("white"))
    bgWhite.visible = false
    label = button.CreateChild("Label")
    label.translation = [16, 0]
    label.width = w - 32
    label.height = h
    label.horizAlign = "center"
    label.vertAlign = "center"
    label.font = "font:SmallBoldSystemFont"
    label.color = uiColor("text")
    label.text = labelText
    label.ellipsizeOnBoundary = true
end sub

sub paintPill(parent as object, index as integer, focused as boolean, primary as boolean)
    if parent = invalid then return
    if index < 0 or index >= parent.GetChildCount() then return
    button = parent.GetChild(index)
    if button = invalid or button.GetChildCount() < 4 then return
    ring = button.GetChild(0)
    bgDark = button.GetChild(1)
    bgWhite = button.GetChild(2)
    label = button.GetChild(3)
    ring.visible = focused
    bgWhite.visible = primary
    bgDark.visible = not primary
    if primary
        label.color = uiColor("ink")
    else
        label.color = uiColor("text")
    end if
end sub

sub paintActions()
    if m.actions = invalid or not m.actions.visible then return
    focused = m.focusArea = "actions"
    for i = 0 to m.actions.GetChildCount() - 1
        primary = false
        if i < m.actionPrimary.Count() then primary = m.actionPrimary[i]
        paintPill(m.actions, i, focused and m.selected = i, primary)
    end for
end sub

sub paintHeroButtons()
    focused = m.focusArea = "hero"
    for i = 0 to m.heroButtons.GetChildCount() - 1
        primary = false
        if i < m.heroPrimary.Count() then primary = m.heroPrimary[i]
        paintPill(m.heroButtons, i, focused and m.heroSelected = i, primary)
    end for
end sub

sub setDetailLayout(compact as boolean)
    if compact
        m.detailArtFrame.translation = [72, 152]
        m.detailArtFrame.width = 224
        m.detailArtFrame.height = 332
        m.detailArt.translation = [76, 156]
        m.detailArt.width = 216
        m.detailArt.height = 324
        m.detailKicker.translation = [340, 136]
        m.detailTitle.translation = [340, 168]
        m.detailTitle.width = 1456
        m.detailTitle.height = 86
        m.detailMeta.translation = [342, 258]
        m.detailMeta.width = 1456
        m.detailCopy.translation = [342, 304]
        m.detailCopy.width = 1450
        m.detailCopy.height = 180
    else
        m.detailArtFrame.translation = [72, 144]
        m.detailArtFrame.width = 268
        m.detailArtFrame.height = 398
        m.detailArt.translation = [76, 148]
        m.detailArt.width = 260
        m.detailArt.height = 390
        m.detailKicker.translation = [386, 136]
        m.detailTitle.translation = [386, 174]
        m.detailTitle.width = 1410
        m.detailTitle.height = 110
        m.detailMeta.translation = [388, 294]
        m.detailMeta.width = 1410
        m.detailCopy.translation = [388, 342]
        m.detailCopy.width = 1390
        m.detailCopy.height = 112
    end if
end sub

sub paintSeasonTabs()
    focused = m.focusArea = "seasons"
    for i = 0 to m.seasons.GetChildCount() - 1
        paintPill(m.seasons, i, focused and m.seasonIndex = i, i = m.seasonIndex)
    end for
end sub

sub focusSeasons()
    if not m.seasons.visible then return
    m.focusArea = "seasons"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
    paintSeasonTabs()
    m.status.text = statusHint()
end sub

sub focusEpisodeRows()
    if not m.episodeRows.visible then return
    m.focusArea = "episodeRows"
    m.episodeRows.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
    paintSeasonTabs()
    m.status.text = statusHint()
end sub

sub focusChannels()
    if not m.channelRows.visible then return
    m.focusArea = "channels"
    m.channelRows.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = statusHint()
end sub

sub focusGuide()
    if not m.guideRows.visible then return
    m.focusArea = "guide"
    m.guideRows.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = statusHint()
end sub

sub paintLiveTabs()
    if m.liveTabs = invalid then return
    m.liveTabs.RemoveChildrenIndex(m.liveTabs.GetChildCount(), 0)
    tabs = ["Channels", "Recordings", "Timers"]
    for i = 0 to tabs.Count() - 1
        label = tabs[i]
        if i > 0 and not m.dvrPermission then label = label + " (unavailable)"
        addPill(m.liveTabs, i * 236, 0, 220, 58, label)
    end for
    for i = 0 to m.liveTabs.GetChildCount() - 1
        paintPill(m.liveTabs, i, m.focusArea = "liveTabs" and m.liveSection = i, m.liveSection = i)
    end for
end sub

sub focusLiveTabs()
    m.focusArea = "liveTabs"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintLiveTabs()
    m.status.text = "Left/Right  Live TV section    OK  Open    Back  Return"
end sub

sub showLiveSection(sectionIndex as integer)
    if sectionIndex > 0 and not m.dvrPermission
        m.status.text = "DVR is not permitted for this Jellyfin account."
        return
    end if
    m.liveSection = sectionIndex
    if m.page <> invalid and m.page.kind = "livetv" then m.page.section = sectionIndex
    m.dvrEpoch++
    m.confirmAction = ""
    m.rows.content = invalid
    m.rows.visible = false
    m.episodeRows.content = invalid
    m.episodeRows.visible = false
    m.channelRows.content = invalid
    m.channelRows.visible = false
    m.guideRows.content = invalid
    m.guideRows.visible = false
    m.empty.visible = false
    m.loading.visible = false
    if sectionIndex = 0
        showPage({ kind: "livetv", title: "Live TV", section: 0, offset: m.liveTvOffset, activeNav: "livetv" })
        return
    end if
    m.liveTabs.visible = true
    m.heading.visible = false
    m.subheading.visible = false
    setActions(["Refresh", "Back"], ["dvrRefresh", "back"], 740, 224, false, 220, 58, -1)
    m.focusArea = "actions"
    m.selected = 0
    m.top.SetFocus(true)
    paintLiveTabs()
    paintActions()
    if sectionIndex = 1
        m.status.text = "Loading recordings..."
        fetch("dvrRecordings", "/LiveTv/Recordings", { userId: m.userId, limit: "100", enableUserData: "true", fields: "Overview" })
    else
        m.status.text = "Loading scheduled timers..."
        fetch("dvrTimers", "/LiveTv/Timers", { isActive: "false", isScheduled: "true" })
    end if
end sub

sub showLiveTvDvrDenied()
    m.rows.content = invalid
    m.rows.visible = false
    m.episodeRows.content = invalid
    m.episodeRows.visible = false
    m.channelRows.visible = false
    m.guideRows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = "DVR permission denied"
    m.emptyHint.text = "Jellyfin denied access to recordings or timers for this account."
    setActions(["Back"], ["back"], 740, 224, false, 220, 58, -1)
    m.status.text = "DVR permission denied by Jellyfin."
end sub

sub finishDvrRecordings(data as dynamic)
    items = responseItems(data)
    limit = items.Count()
    if limit > 100 then limit = 100
    recordings = []
    for i = 0 to limit - 1
        if type(items[i]) = "roAssociativeArray" and validId(items[i].Id) then recordings.Push(items[i])
    end for
    m.recordings = recordings
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "Recordings", recordings)
    if root.GetChildCount() = 0
        m.liveTabs.visible = true
        paintLiveTabs()
        setActions(["Refresh", "Back"], ["dvrRefresh", "back"], 740, 224, false, 220, 58, -1)
        displayRows(root, "No recordings", "Jellyfin returned no finished or in-progress recordings.")
        return
    end if
    displayRows(root, "", "")
    m.rows.translation = [64, 330]
    m.liveTabs.visible = true
    paintLiveTabs()
    setActions(["Refresh", "Back"], ["dvrRefresh", "back"], 740, 224, false, 220, 58, -1)
    m.status.text = "OK  Recording details    Play  Play    Back  Live TV"
end sub

sub finishDvrTimers(data as dynamic)
    items = responseItems(data)
    limit = items.Count()
    if limit > 100 then limit = 100
    timers = []
    for i = 0 to limit - 1
        if type(items[i]) = "roAssociativeArray" and validId(items[i].Id) then timers.Push(items[i])
    end for
    m.timers = timers
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Scheduled recordings"
    for each timer in timers
        card = row.CreateChild("ContentNode")
        card.AddField("media", "assocarray", false)
        card.AddField("posterUri", "string", false)
        card.AddField("progress", "integer", false)
        card.AddField("code", "string", false)
        card.AddField("subtitle", "string", false)
        card.media = timer
        card.title = textOrEmpty(timer.Name)
        status = textOrEmpty(timer.Status)
        if status = "" then status = "Scheduled"
        times = formatGuideTime(textOrEmpty(timer.StartDate), textOrEmpty(timer.EndDate))
        card.code = status
        card.subtitle = textOrEmpty(timer.ChannelName) + "  /  " + times
        card.progress = 0
        card.HDPosterUrl = "pkg:/images/hero-placeholder.png"
        card.posterUri = ""
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    if root.GetChildCount() = 0
        m.empty.visible = true
        m.emptyTitle.text = "No scheduled timers"
        m.emptyHint.text = "No upcoming recordings are scheduled on this Jellyfin server."
        setActions(["Refresh", "Back"], ["dvrRefresh", "back"], 740, 224, false, 220, 58, -1)
        m.status.text = ""
        return
    end if
    m.episodeRows.content = root
    m.episodeRows.visible = true
    m.episodeRows.translation = [64, 330]
    m.selectedTimerId = ""
    labels = ["Refresh"]
    ids = ["dvrRefresh"]
    if m.dvrPermission
        labels.Push("Cancel Timer")
        ids.Push("cancelTimer")
    end if
    labels.Push("Back")
    ids.Push("back")
    setActions(labels, ids, 740, 224, false, 220, 58, -1)
    m.status.text = "Down  Timers    Cancel Timer requires confirmation    Back  Live TV"
end sub

sub startRecordConfirmation(programId as string, label as string)
    if not m.dvrPermission or programId = "" then
        m.status.text = "Recording is not permitted for this account."
        return
    end if
    m.dvrEpoch++
    m.confirmAction = "record"
    m.confirmProgramId = programId
    m.confirmLabel = truncateText(label, 40)
    m.selected = 0
    setActions(["Confirm Record", "Keep"], ["confirmRecord", "cancelConfirm"], 740, 224, false, 240, 58, -1)
    m.focusArea = "actions"
    m.top.SetFocus(true)
    paintActions()
    m.status.text = "Record " + m.confirmLabel + "? Choose Confirm Record or Keep."
end sub

sub startCancelConfirmation(timerId as string, label as string)
    if not m.dvrPermission then
        m.status.text = "Canceling timers is not permitted for this account."
        return
    end if
    if timerId = "" then
        m.status.text = "No scheduled timer is available to cancel."
        return
    end if
    m.dvrEpoch++
    m.confirmAction = "cancel"
    m.confirmTimerId = timerId
    m.confirmLabel = truncateText(label, 40)
    m.selected = 0
    setActions(["Confirm Cancel", "Keep Timer"], ["confirmCancel", "cancelConfirm"], 740, 224, false, 240, 58, -1)
    m.focusArea = "actions"
    m.top.SetFocus(true)
    paintActions()
    m.status.text = "Cancel " + m.confirmLabel + "? Choose Confirm Cancel or Keep Timer."
end sub

sub cancelConfirmation()
    m.confirmAction = ""
    m.confirmProgramId = ""
    m.confirmTimerId = ""
    if m.liveSection = 2 then showLiveSection(2) else if m.liveSection = 1 then showLiveSection(1) else showLiveSection(0)
end sub

sub executeConfirmedDvr()
    if m.confirmAction = "record" and m.confirmProgramId <> ""
        m.busy = true
        m.status.text = "Requesting server timer defaults..."
        fetch("dvrDefaults", "/LiveTv/Timers/Defaults", { programId: m.confirmProgramId })
    else if m.confirmAction = "cancel" and m.confirmTimerId <> ""
        m.busy = true
        m.status.text = "Canceling scheduled timer..."
        sendApi("dvrCancel", "DELETE", "/LiveTv/Timers/" + urlEscape(m.confirmTimerId), {}, {}, "onApi")
    end if
    m.confirmAction = ""
end sub

function selectedTimerIdFromRows() as string
    if m.selectedTimerId <> "" then return m.selectedTimerId
    if m.episodeRows.visible and m.episodeRows.content <> invalid
        indices = m.episodeRows.rowItemFocused
        if indices.Count() = 2
            row = m.episodeRows.content.GetChild(indices[0])
            if row <> invalid
                card = row.GetChild(indices[1])
                if card <> invalid and card.HasField("media") then return textOrEmpty(card.media.Id)
            end if
        end if
    end if
    if m.timers.Count() > 0 then return textOrEmpty(m.timers[0].Id)
    return ""
end function

sub showPhotoAt(index as integer)
    if m.photoItems.Count() = 0 then return
    if index < 0 then index = 0
    if index >= m.photoItems.Count() then index = m.photoItems.Count() - 1
    m.photoIndex = index
    m.loading.visible = false
    m.empty.visible = false
    m.rows.visible = false
    m.detail.visible = false
    m.hero.visible = false
    m.heroTimer.control = "stop"
    m.channelRows.visible = false
    m.guideRows.visible = false
    m.seasons.visible = false
    m.episodeRows.visible = false
    m.actions.visible = false
    m.heading.visible = false
    m.subheading.visible = false
    m.photoView.visible = true
    m.focusArea = "photo"
    m.top.SetFocus(true)
    item = m.photoItems[index]
    m.photoImage.uri = "pkg:/images/hero-placeholder.png"
    m.photoArtPath = posterPath(item, 1920)
    if m.photoArtPath <> "" then requestArt(m.photoArtPath, m.photoImage, "uri", "photo")
    m.photoCaption.text = (index + 1).ToStr() + " / " + m.photoItems.Count().ToStr() + "  -  " + textOrEmpty(item.Name)
    m.status.text = "Left/Right  Previous/Next Photo    Back  Return"
end sub

function settingsSections() as object
    return [
        { name: "Display", items: [
            { key: "reduceMotion", label: "Motion", hint: "Automatic hero rotation and featured title cycling." },
            { key: "artSaver", label: "Artwork", hint: "Smaller authenticated artwork requests on this TV." }
        ] },
        { name: "Playback", items: [
            { key: "maxBitrate", label: "Max Bitrate", hint: "Maximum bitrate requested for on-demand and Live TV streams." },
            { key: "autoplayNext", label: "Autoplay Next", hint: "Continue to the next episode when playback finishes." }
        ] }
    ]
end function

function settingValue(key as string) as string
    if key = "reduceMotion"
        if m.reduceMotion then return "Off" else return "On"
    else if key = "artSaver"
        if m.artSaver then return "Data Saver" else return "Full"
    else if key = "maxBitrate"
        if m.maxBitrate = 8000000 then return "8 Mbps"
        if m.maxBitrate = 3000000 then return "3 Mbps"
        return "Auto (20 Mbps)"
    else if key = "autoplayNext"
        if m.autoplayNext then return "On" else return "Off"
    end if
    return ""
end function

sub setSettingValue(key as string, delta as integer)
    if key = "reduceMotion"
        m.reduceMotion = not m.reduceMotion
        m.registry.Write("reduceMotion", boolText(m.reduceMotion))
    else if key = "artSaver"
        m.artSaver = not m.artSaver
        m.registry.Write("artSaver", boolText(m.artSaver))
    else if key = "autoplayNext"
        m.autoplayNext = not m.autoplayNext
        m.registry.Write("autoplayNext", boolText(m.autoplayNext))
    else if key = "maxBitrate"
        if m.maxBitrate = 20000000
            m.maxBitrate = 8000000
        else if m.maxBitrate = 8000000
            m.maxBitrate = 3000000
        else
            m.maxBitrate = 20000000
        end if
        bitrateText = "20000000"
        if m.maxBitrate = 8000000 then bitrateText = "8000000"
        if m.maxBitrate = 3000000 then bitrateText = "3000000"
        m.registry.Write("maxBitrate", bitrateText)
    end if
    m.registry.Flush()
    paintSettings()
    m.status.text = settingHint(key)
end sub

function boolText(value as boolean) as string
    if value then return "true"
    return "false"
end function

function settingHint(key as string) as string
    sections = settingsSections()
    for each section in sections
        for each item in section.items
            if item.key = key then return item.label + ": " + settingValue(key) + "  -  " + item.hint
        end for
    end for
    return ""
end function

sub showSettingsView()
    m.loading.visible = false
    m.empty.visible = false
    m.heading.visible = false
    m.subheading.visible = false
    m.rows.visible = false
    m.detail.visible = false
    m.photoView.visible = false
    m.settingsView.visible = true
    m.settingsSection = 0
    m.settingsSelected = 0
    paintSettings()
    m.focusArea = "settingsTabs"
    m.selected = 0
    m.top.SetFocus(true)
    m.status.text = statusHint()
end sub

sub paintSettings()
    sections = settingsSections()
    m.settingsTabs.RemoveChildrenIndex(m.settingsTabs.GetChildCount(), 0)
    m.settingsList.RemoveChildrenIndex(m.settingsList.GetChildCount(), 0)
    for i = 0 to sections.Count() - 1
        addPill(m.settingsTabs, i * 236, 0, 220, 58, sections[i].name)
    end for
    items = sections[m.settingsSection].items
    for i = 0 to items.Count() - 1
        row = m.settingsList.CreateChild("Group")
        row.translation = [0, i * 112]
        ring = row.CreateChild("Rectangle")
        ring.translation = [-4, -4]
        ring.width = 1608
        ring.height = 104
        ring.color = uiColor("accent")
        ring.visible = false
        bg = row.CreateChild("Rectangle")
        bg.width = 1600
        bg.height = 96
        bg.color = uiColor("surface")
        label = row.CreateChild("Label")
        label.translation = [28, 0]
        label.width = 700
        label.height = 96
        label.font = "font:MediumBoldSystemFont"
        label.color = uiColor("text")
        label.vertAlign = "center"
        label.text = items[i].label
        value = row.CreateChild("Label")
        value.translation = [900, 0]
        value.width = 672
        value.height = 96
        value.font = "font:MediumBoldSystemFont"
        value.color = uiColor("accentSoft")
        value.horizAlign = "right"
        value.vertAlign = "center"
        value.text = settingValue(items[i].key)
    end for
    paintSettingsFocus()
end sub

sub paintSettingsFocus()
    tabsFocused = m.focusArea = "settingsTabs"
    listFocused = m.focusArea = "settingsList"
    for i = 0 to m.settingsTabs.GetChildCount() - 1
        paintPill(m.settingsTabs, i, tabsFocused and m.settingsSection = i, m.settingsSection = i)
    end for
    for i = 0 to m.settingsList.GetChildCount() - 1
        row = m.settingsList.GetChild(i)
        if row <> invalid and row.GetChildCount() >= 4
            focused = listFocused and m.settingsSelected = i
            row.GetChild(0).visible = focused
            row.GetChild(1).color = uiColor("raised")
            row.GetChild(2).color = uiColor("text")
            row.GetChild(3).color = uiColor("accentSoft")
            if focused
                row.GetChild(3).color = uiColor("white")
            end if
        end if
    end for
end sub

sub focusSettingsTabs()
    m.focusArea = "settingsTabs"
    m.top.SetFocus(true)
    paintNav()
    paintSettingsFocus()
    m.status.text = statusHint()
end sub

sub focusSettingsList()
    m.focusArea = "settingsList"
    m.top.SetFocus(true)
    paintNav()
    paintSettingsFocus()
    items = settingsSections()[m.settingsSection].items
    if m.settingsSelected < items.Count() then m.status.text = settingHint(items[m.settingsSelected].key)
end sub

sub onAutoTimer()
    m.autoTimer.control = "stop"
    nextItem = m.pendingAutoplayNext
    m.pendingAutoplayNext = invalid
    if nextItem <> invalid and not m.video.visible and m.page.kind = "detail"
        openItem(nextItem, true)
    end if
end sub

sub showDashboardView()
    m.loading.visible = false
    m.empty.visible = false
    m.heading.text = "Server Dashboard"
    m.subheading.text = "Read-only server summary"
    m.subheading.visible = true
    m.rows.visible = false
    m.detail.visible = false
    m.photoView.visible = false
    m.settingsView.visible = false
    m.dashboardView.visible = true
    setActions(["Refresh", "Back"], ["dashRefresh", "back"], 64, 224, false, 240, 60, -1)
    m.dashSelected = 0
    m.focusArea = "actions"
    m.selected = 0
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    loadDashboard()
end sub

sub loadDashboard()
    m.dashEpoch++
    m.dashPending = 5
    m.dashFailures = 0
    m.dashInfo = invalid
    m.dashFolders = invalid
    m.dashCounts = invalid
    m.dashSessions = invalid
    m.dashUsers = invalid
    m.status.text = "Loading server dashboard..."
    fetch("dashInfo", "/System/Info", {})
    fetch("dashFolders", "/Library/VirtualFolders", {})
    fetch("dashCounts", "/Items/Counts", {})
    fetch("dashSessions", "/Sessions", {})
    fetch("dashUsers", "/Users", {})
end sub

sub onDashResult(tag as string, result as object)
    m.dashPending--
    if result.code = 403
        showDashboardDenied()
        return
    end if
    if result.code >= 200 and result.code < 300
        if tag = "dashInfo" then m.dashInfo = result.data
        if tag = "dashFolders" then m.dashFolders = responseItems(result.data)
        if tag = "dashCounts" then m.dashCounts = result.data
        if tag = "dashSessions" then m.dashSessions = responseItems(result.data)
        if tag = "dashUsers" then m.dashUsers = responseItems(result.data)
    else
        m.dashFailures++
    end if
    paintDashboard()
end sub

sub paintDashboard()
    rows = []
    if not dashboardHasData()
        m.dashRows = []
        m.dashboardList.RemoveChildrenIndex(m.dashboardList.GetChildCount(), 0)
        m.dashboardView.visible = false
        m.rows.visible = false
        m.empty.visible = true
        m.emptyTitle.text = "No dashboard data"
        m.emptyHint.text = "The server returned no readable dashboard summaries."
        m.status.text = ""
        return
    end if
    if type(m.dashInfo) = "roAssociativeArray"
        rows.Push({ section: true, label: "SERVER" })
        name = truncateText(textOrEmpty(m.dashInfo.ServerName), 90)
        version = truncateText(textOrEmpty(m.dashInfo.Version), 40)
        product = truncateText(textOrEmpty(m.dashInfo.ProductName), 60)
        if name <> "" then rows.Push({ section: false, label: "Name", value: name })
        if product <> "" then rows.Push({ section: false, label: "Product", value: product })
        if version <> "" then rows.Push({ section: false, label: "Version", value: version })
    end if
    if type(m.dashFolders) = "roArray"
        rows.Push({ section: true, label: "LIBRARIES" })
        rows.Push({ section: false, label: "Libraries", value: m.dashFolders.Count().ToStr() })
        limit = m.dashFolders.Count()
        if limit > 12 then limit = 12
        for i = 0 to limit - 1
            folder = m.dashFolders[i]
            if type(folder) = "roAssociativeArray"
                label = truncateText(textOrEmpty(folder.Name), 60)
                if label = "" then label = "Library " + (i + 1).ToStr()
                ct = textOrEmpty(folder.CollectionType)
                if ct <> "" then label = label + "  /  " + ct
                rows.Push({ section: false, label: label, value: "" })
            end if
        end for
    end if
    if type(m.dashCounts) = "roAssociativeArray"
        rows.Push({ section: true, label: "ITEMS" })
        rows.Push({ section: false, label: "Movies", value: dashCount(m.dashCounts.MovieCount) })
        rows.Push({ section: false, label: "Series", value: dashCount(m.dashCounts.SeriesCount) })
        rows.Push({ section: false, label: "Episodes", value: dashCount(m.dashCounts.EpisodeCount) })
        rows.Push({ section: false, label: "Collections", value: dashCount(m.dashCounts.BoxSetCount) })
    end if
    if type(m.dashSessions) = "roArray" or type(m.dashUsers) = "roArray"
        rows.Push({ section: true, label: "SESSIONS & USERS" })
        active = 0
        playing = []
        if type(m.dashSessions) = "roArray"
            limit = m.dashSessions.Count()
            if limit > 100 then limit = 100
            for i = 0 to limit - 1
                session = m.dashSessions[i]
                if type(session) = "roAssociativeArray"
                    if session.IsActive = true then active++
                    if type(session.NowPlayingItem) = "roAssociativeArray"
                        title = truncateText(textOrEmpty(session.NowPlayingItem.Name), 60)
                        if title <> "" and playing.Count() < 4 then playing.Push(title)
                    end if
                end if
            end for
        end if
        rows.Push({ section: false, label: "Active sessions", value: active.ToStr() })
        for each title in playing
            rows.Push({ section: false, label: "Now playing", value: title })
        end for
        if type(m.dashUsers) = "roArray"
            total = m.dashUsers.Count()
            disabled = 0
            limit = total
            if limit > 100 then limit = 100
            for i = 0 to limit - 1
                user = m.dashUsers[i]
                if type(user) = "roAssociativeArray" and type(user.Policy) = "roAssociativeArray"
                    if user.Policy.IsDisabled = true then disabled++
                end if
            end for
            rows.Push({ section: false, label: "Users", value: total.ToStr() + "  /  " + (total - disabled).ToStr() + " enabled" })
        end if
    end if
    if rows.Count() > 40
        bounded = []
        for i = 0 to 39
            bounded.Push(rows[i])
        end for
        rows = bounded
    end if
    m.dashRows = rows
    m.dashboardList.RemoveChildrenIndex(m.dashboardList.GetChildCount(), 0)
    y = 0
    for each row in rows
        if row.section
            header = m.dashboardList.CreateChild("Label")
            header.translation = [0, y + 6]
            header.width = 1792
            header.height = 24
            header.font = "font:SmallBoldSystemFont"
            header.color = uiColor("accentSoft")
            header.text = row.label
            y = y + 30
        else
            bg = m.dashboardList.CreateChild("Rectangle")
            bg.translation = [0, y]
            bg.width = 1600
            bg.height = 40
            bg.color = uiColor("surface")
            left = m.dashboardList.CreateChild("Label")
            left.translation = [24, y]
            left.width = 760
            left.height = 40
            left.font = "font:SmallSystemFont"
            left.color = uiColor("muted")
            left.vertAlign = "center"
            left.text = truncateText(row.label, 60)
            right = m.dashboardList.CreateChild("Label")
            right.translation = [820, y]
            right.width = 756
            right.height = 40
            right.font = "font:SmallBoldSystemFont"
            right.color = uiColor("text")
            right.horizAlign = "right"
            right.vertAlign = "center"
            right.text = truncateText(row.value, 60)
            y = y + 44
        end if
    end for
    if m.dashPending = 0
        if m.dashFailures > 0
            m.status.text = "Partial dashboard: some reads were unavailable."
        else
            m.status.text = "Read-only server summary. Refresh to reload."
        end if
    end if
end sub

function dashboardHasData() as boolean
    if type(m.dashInfo) = "roAssociativeArray"
        if textOrEmpty(m.dashInfo.ServerName) <> "" then return true
        if textOrEmpty(m.dashInfo.Version) <> "" then return true
    end if
    if type(m.dashFolders) = "roArray" and m.dashFolders.Count() > 0 then return true
    if type(m.dashCounts) = "roAssociativeArray"
        for each key in ["MovieCount", "SeriesCount", "EpisodeCount", "BoxSetCount"]
            value = m.dashCounts[key]
            if isNumber(value) and value > 0 then return true
        end for
    end if
    if type(m.dashSessions) = "roArray" and m.dashSessions.Count() > 0 then return true
    if type(m.dashUsers) = "roArray" and m.dashUsers.Count() > 0 then return true
    return false
end function

function dashCount(value as dynamic) as string
    if isNumber(value) then return value.ToStr()
    return "-"
end function

sub showDashboardDenied()
    m.dashPending = 0
    m.dashRows = []
    m.dashboardList.RemoveChildrenIndex(m.dashboardList.GetChildCount(), 0)
    m.dashboardView.visible = false
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = "Dashboard permission denied"
    m.emptyHint.text = "The Jellyfin server denied an administrative read. Roku access is read-only."
    setActions(["Back"], ["back"], 64, 224, false, 240, 60, -1)
    m.status.text = "Server authorization denied dashboard access."
end sub

sub focusDashboardRows()
    if m.dashRows.Count() = 0 then return
    m.focusArea = "dashboardRows"
    m.dashSelected = 0
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = "Read-only server summary. Up  Actions    Back  Return"
end sub

function closePhotoViewer() as boolean
    m.photoView.visible = false
    m.photoArtPath = ""
    m.photoImage.uri = ""
    m.photoItems = []
    m.focusArea = "nav"
    m.top.SetFocus(true)
    paintNav()
    bookmark = m.photoReturnFocus
    m.photoReturnFocus = invalid
    if bookmark <> invalid
        m.returnFocus = bookmark
        if m.rows.content <> invalid
            m.rows.visible = true
            restoreRowBookmark(m.rows.content)
        end if
    end if
    m.status.text = statusHint()
    return true
end function

sub playCurrentItem(resume as boolean)
    if m.item = invalid then return
    t = textOrEmpty(m.item.Type)
    if t = "Series" or t = "Season"
        if m.firstEpisode <> invalid then openItem(m.firstEpisode, true)
        return
    end if
    startPlayback(resume)
end sub

function seasonLabel(item as object) as string
    if type(item) <> "roAssociativeArray" then return "Season"
    idx = -1
    if isNumber(item.IndexNumber) then idx = Int(item.IndexNumber)
    if idx = 0 then return "Specials"
    if idx > 0 then return "Season " + idx.ToStr()
    name = textOrEmpty(item.Name)
    if name <> "" then return name
    return "Season"
end function

function seasonRank(item as object) as integer
    if type(item) <> "roAssociativeArray" then return 100000
    if isNumber(item.IndexNumber)
        idx = Int(item.IndexNumber)
        if idx > 0 then return idx
        if idx = 0 then return 50000
    end if
    return 90000
end function

function navIndexOf(id as string) as integer
    for i = 0 to m.navIds.Count() - 1
        if m.navIds[i] = id then return i
    end for
    return 0
end function

function navLabelText() as string
    if m.profileName <> "" then return truncateText(m.profileName, 16)
    return "Profile"
end function

sub paintNav()
    if m.navGroup = invalid then return
    m.navGroup.visible = m.token <> ""
    if not m.navGroup.visible then return
    m.navLiveTv.visible = m.liveTvAvailable
    if not m.liveTvAvailable and m.navSelected = 2
        m.navSelected = 3
    end if
    for i = 0 to m.navItems.Count() - 1
        entry = m.navItems[i]
        active = entry.key = m.activeNav
        focused = m.focusArea = "nav" and m.navSelected = i
        entry.bg.visible = false
        entry.accent.visible = false
        if entry.pill <> invalid
            entry.pill.visible = entry.persistent or active or focused
        end if
        if entry.ring <> invalid
            entry.ring.visible = focused
        end if
        if focused or active
            entry.label.color = uiColor("text")
        else if entry.key = "search"
            entry.label.color = uiColor("dim")
        else
            entry.label.color = uiColor("muted")
        end if
        if entry.key = "profile" then entry.label.text = navLabelText()
    end for
end sub

sub focusNav()
    if not m.navGroup.visible then return
    m.focusArea = "nav"
    m.navSelected = navIndexOf(m.activeNav)
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
end sub

sub focusRows()
    if not m.rows.visible then return
    m.focusArea = "rows"
    m.rows.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
    m.status.text = statusHint()
end sub

sub focusHero()
    if not m.hero.visible then return
    m.focusArea = "hero"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
    m.status.text = statusHint()
end sub

sub focusActions()
    if m.auth.visible
        m.focusArea = "actions"
        m.top.SetFocus(true)
        paintActions()
        return
    end if
    if m.actions <> invalid and m.actions.visible and m.actions.GetChildCount() > 0
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintHeroButtons()
        paintActions()
        m.status.text = statusHint()
        return
    end if
    if m.seasons.visible
        focusSeasons()
        return
    end if
    if m.page.kind = "livetv" and m.channelRows.visible
        focusChannels()
        return
    end if
    if m.episodeRows.visible
        focusEpisodeRows()
        return
    end if
    if m.rows.visible
        focusRows()
        return
    end if
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    paintHeroButtons()
end sub

sub restoreFocus()
    if m.auth.visible
        m.focusArea = "actions"
        m.top.SetFocus(true)
        paintActions()
        return
    end if
    if m.focusArea = "channels" and m.channelRows.visible
        m.channelRows.SetFocus(true)
    else if m.focusArea = "guide" and m.guideRows.visible
        m.guideRows.SetFocus(true)
    else if m.focusArea = "rows" and m.rows.visible
        m.rows.SetFocus(true)
    else if m.focusArea = "hero" and m.hero.visible
        m.top.SetFocus(true)
        paintHeroButtons()
    else if m.focusArea = "actions" and m.actions.visible
        m.top.SetFocus(true)
        paintActions()
    else if m.focusArea = "nav" and m.navGroup.visible
        m.top.SetFocus(true)
        paintNav()
    else
        m.focusArea = "nav"
        m.top.SetFocus(true)
        paintNav()
    end if
end sub

sub moveNav(delta as integer)
    nextIndex = m.navSelected + delta
    if not m.liveTvAvailable
        if delta > 0 and m.navSelected <= 1 and nextIndex = 2 then nextIndex = 3
        if delta < 0 and m.navSelected >= 3 and nextIndex = 2 then nextIndex = 1
    end if
    if nextIndex < 0 then nextIndex = 0
    if nextIndex > m.navIds.Count() - 1 then nextIndex = m.navIds.Count() - 1
    m.navSelected = nextIndex
    paintNav()
end sub

function enterContentFromNav() as boolean
    if m.page.kind = "home" and m.hero.visible
        m.heroSelected = 0
        focusHero()
        return true
    end if
    if m.actions.visible and m.actions.GetChildCount() > 0 and (m.page.kind = "detail" or m.page.kind = "profile")
        focusActions()
        return true
    end if
    if m.seasons.visible
        focusSeasons()
        return true
    end if
    if m.episodeRows.visible
        focusEpisodeRows()
        return true
    end if
    if m.rows.visible
        if m.actions.visible and m.actions.GetChildCount() > 0
            focusActions()
        else
            focusRows()
        end if
        return true
    end if
    if m.actions.visible and m.actions.GetChildCount() > 0
        focusActions()
        return true
    end if
    return false
end function

function handleAuthKey(key as string) as boolean
    count = m.actionIds.Count()
    if count = 0 then return false
    if key = "up" or key = "left"
        if m.selected > 0
            m.selected--
            paintActions()
        end if
        return true
    else if key = "down" or key = "right"
        if m.selected < count - 1
            m.selected++
            paintActions()
        end if
        return true
    else if key = "OK"
        activate(m.actionIds[m.selected])
        return true
    end if
    return false
end function

function onKeyEvent(key as string, press as boolean) as boolean
    if not press or m.top.dialog <> invalid then return false
    if m.video.visible
        if key = "back"
            endPlayback("")
            return true
        end if
        return false
    end if
    if key = "back" and m.photoView.visible then return closePhotoViewer()
    if m.liveTabs.visible
        if key = "back"
            if m.confirmAction <> ""
                cancelConfirmation()
                return true
            end if
            ignore = goBack()
            return true
        else if m.focusArea = "liveTabs"
            if key = "left" or key = "right"
                delta = 1
                if key = "left" then delta = -1
                nextSection = m.liveSection + delta
                if nextSection < 0 then nextSection = 0
                if nextSection > 2 then nextSection = 2
                if nextSection > 0 and not m.dvrPermission
                    m.status.text = "DVR is not permitted for this Jellyfin account."
                    return true
                end if
                m.liveSection = nextSection
                paintLiveTabs()
                return true
            else if key = "down" or key = "OK"
                showLiveSection(m.liveSection)
                return true
            else if key = "up" or key = "options"
                focusNav()
                return true
            end if
            return false
        end if
    end if
    if m.dashboardView.visible
        if key = "back"
            ignore = goBack()
            return true
        else if m.focusArea = "actions"
            if key = "down"
                focusDashboardRows()
                return true
            else if key = "up" or key = "options"
                focusNav()
                return true
            end if
            return false
        else if m.focusArea = "dashboardRows"
            if key = "up"
                focusActions()
                return true
            else if key = "options"
                focusNav()
                return true
            end if
            return false
        end if
    end if
    if m.settingsView.visible
        if key = "back"
            ignore = goBack()
            return true
        else if m.focusArea = "settingsTabs"
            if key = "left" or key = "right"
                delta = 1
                if key = "left" then delta = -1
                count = settingsSections().Count()
                m.settingsSection = (m.settingsSection + delta + count) mod count
                m.settingsSelected = 0
                paintSettings()
                m.status.text = statusHint()
                return true
            else if key = "down"
                focusSettingsList()
                return true
            else if key = "options"
                focusNav()
                return true
            end if
            return false
        else if m.focusArea = "settingsList"
            items = settingsSections()[m.settingsSection].items
            if key = "up"
                if m.settingsSelected > 0
                    m.settingsSelected--
                    paintSettingsFocus()
                else
                    focusSettingsTabs()
                end if
                return true
            else if key = "down"
                if m.settingsSelected < items.Count() - 1
                    m.settingsSelected++
                    paintSettingsFocus()
                end if
                m.status.text = settingHint(items[m.settingsSelected].key)
                return true
            else if key = "left" or key = "right" or key = "OK"
                setSettingValue(items[m.settingsSelected].key, 1)
                return true
            else if key = "options"
                focusNav()
                return true
            end if
            return false
        end if
    end if
    if m.focusArea = "photo"
        if key = "left"
            showPhotoAt(m.photoIndex - 1)
            return true
        else if key = "right"
            showPhotoAt(m.photoIndex + 1)
            return true
        else if key = "OK" or key = "options"
            return closePhotoViewer()
        end if
        return false
    end if
    if key = "back" and m.playlistConfirm <> "" then
        cancelPlaylistConfirmation()
        return true
    end if
    if key = "back" and m.localConfirm <> "" then
        cancelLocalConfirmation()
        return true
    end if
    if key = "back" then return goBack()
    if m.auth.visible then return handleAuthKey(key)
    if key = "options"
        if m.focusArea <> "nav" and m.navGroup.visible
            focusNav()
            return true
        end if
        return false
    end if
    if m.focusArea = "nav"
        if key = "left"
            moveNav(-1)
            return true
        else if key = "right"
            moveNav(1)
            return true
        else if key = "OK"
            activate(m.navIds[m.navSelected])
            return true
        else if key = "down"
            return enterContentFromNav()
        else if key = "play"
            if m.page.kind = "livetv" and m.liveTvChannels.Count() > 0
                tuneLiveChannel(textOrEmpty(m.liveTvChannels[0].Id))
                return true
            else if m.page.kind = "detail" and m.item <> invalid
                playCurrentItem(true)
                return true
            else if m.page.kind = "home" and m.featured <> invalid
                openItem(m.featured, true)
                return true
            end if
        end if
        return false
    end if
    if m.focusArea = "hero"
        count = m.heroIds.Count()
        if key = "left"
            if m.heroSelected > 0
                m.heroSelected--
                paintHeroButtons()
            end if
            return true
        else if key = "right"
            if m.heroSelected < count - 1
                m.heroSelected++
                paintHeroButtons()
            end if
            return true
        else if key = "OK"
            activate(m.heroIds[m.heroSelected])
            return true
        else if key = "up"
            focusNav()
            return true
        else if key = "down"
            if m.rows.visible
                focusRows()
                return true
            end if
            return false
        else if key = "play" and m.featured <> invalid
            openItem(m.featured, true)
            return true
        end if
        return false
    end if
    if m.focusArea = "actions"
        count = m.actionIds.Count()
        if count = 0 then return false
        if key = "left"
            if m.selected > 0
                m.selected--
                paintActions()
            end if
            return true
        else if key = "right"
            if m.selected < count - 1
                m.selected++
                paintActions()
            end if
            return true
        else if key = "OK"
            activate(m.actionIds[m.selected])
            return true
        else if key = "up"
            if m.liveTabs.visible then focusLiveTabs() else focusNav()
            return true
        else if key = "down"
            if m.seasons.visible
                focusSeasons()
                return true
            else if m.episodeRows.visible
                focusEpisodeRows()
                return true
            else if m.peopleRows.visible
                focusPeopleRows()
                return true
            else if m.page.kind = "livetv" and m.channelRows.visible
                focusChannels()
                return true
            else if m.page.kind = "dashboard" and m.dashRows.Count() > 0
                focusDashboardRows()
                return true
            else if m.rows.visible
                focusRows()
                return true
            else if m.episodeRows.visible
                focusEpisodeRows()
                return true
            end if
            return false
        else if key = "play" and m.page.kind = "detail"
            playCurrentItem(true)
            return true
        end if
        return false
    end if
    if m.focusArea = "seasons"
        count = m.seasons.GetChildCount()
        if count = 0 then return false
        if key = "left" or key = "right"
            delta = 1
            if key = "left" then delta = -1
            nextIndex = m.seasonIndex + delta
            if nextIndex < 0 then nextIndex = 0
            if nextIndex >= count then nextIndex = count - 1
            if nextIndex <> m.seasonIndex
                m.seasonIndex = nextIndex
                m.seasonId = textOrEmpty(m.seasonItems[m.seasonIndex].Id)
                paintSeasonTabs()
                m.episodeOffset = 0
                m.nextEpisode = invalid
                fetchEpisodes(m.seasonId, 0)
            end if
            return true
        else if key = "OK"
            if m.episodeRows.visible then focusEpisodeRows()
            return true
        else if key = "up"
            focusActions()
            return true
        else if key = "down"
            if m.episodeRows.visible then focusEpisodeRows()
            return true
        else if key = "options"
            focusNav()
            return true
        end if
        return false
    end if
    if m.focusArea = "peopleRows" or m.peopleRows.HasFocus()
        if key = "up" and m.peopleRows.itemFocused = 0
            focusActions()
            return true
        else if key = "options"
            focusNav()
            return true
        else if key = "play"
            return true
        end if
        return false
    end if
    if m.focusArea = "episodeRows" or m.episodeRows.HasFocus()
        if key = "up" and m.episodeRows.itemFocused = 0
            if m.seasons.visible
                focusSeasons()
            else
                focusActions()
            end if
            return true
        else if key = "options"
            focusNav()
            return true
        else if key = "play"
            chooseEpisodeItem(m.episodeRows.rowItemFocused, true)
            return true
        end if
        return false
    end if
    if m.focusArea = "channels" or m.channelRows.HasFocus()
        if key = "up" and m.channelRows.itemFocused = 0
            focusActions()
            return true
        else if key = "down"
            if m.guideRows.visible then focusGuide()
            return true
        else if key = "play"
            chooseLiveItem(m.channelRows.rowItemFocused, true)
            return true
        else if key = "options"
            focusNav()
            return true
        end if
        return false
    end if
    if m.focusArea = "guide" or m.guideRows.HasFocus()
        if key = "up" and m.guideRows.itemFocused = 0
            focusChannels()
            return true
        else if key = "play"
            chooseGuideItem(m.guideRows.rowItemFocused, true)
            return true
        else if key = "options"
            focusNav()
            return true
        end if
        return false
    end if
    if m.focusArea = "rows" or m.rows.HasFocus()
        if key = "up" and m.rows.itemFocused = 0
            if m.page.kind = "home" and m.hero.visible
                focusHero()
                return true
            else if m.actions.visible and m.actions.GetChildCount() > 0
                focusActions()
                return true
            else
                focusNav()
                return true
            end if
        else if key = "options"
            focusNav()
            return true
        else if key = "play"
            chooseRowItem(m.rows.rowItemFocused, true)
            return true
        end if
        return false
    end if
    return false
end function

function goBack() as boolean
    if m.page.kind = "quick" or m.page.kind = "signin"
        showAccount()
        return true
    end if
    if m.history.Count() > 0
        previous = m.history.Pop()
        showPage(previous.page, false, previous.focus)
        return true
    end if
    if m.page.kind <> "home" and m.page.kind <> "account"
        showHome()
        return true
    end if
    return false
end function

function capturePageFocus() as dynamic
    if m.focusArea = "episodeRows" and m.episodeRows.content <> invalid
        return captureRowBookmark(m.episodeRows, "episodes")
    end if
    if m.focusArea = "rows" and m.rows.content <> invalid
        return captureRowBookmark(m.rows, "rows")
    end if
    if m.focusArea = "peopleRows" and m.peopleRows.content <> invalid
        return captureRowBookmark(m.peopleRows, "people")
    end if
    return invalid
end function

function captureRowBookmark(list as object, source as string) as dynamic
    indices = list.rowItemFocused
    if indices.Count() <> 2 then return invalid
    row = list.content.GetChild(indices[0])
    if row = invalid then return invalid
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return invalid
    return { source: source, row: row.title, itemId: card.media.Id, seasonId: m.seasonId }
end function

sub restoreRowBookmark(root as object)
    bookmark = m.returnFocus
    if bookmark = invalid or m.focusArea <> "nav" then return
    m.returnFocus = invalid
    source = "rows"
    if bookmark.source <> invalid then source = bookmark.source
    if source = "episodes" and m.seasonId = bookmark.seasonId
        restoreListBookmark(m.episodeRows, root, bookmark, true)
        return
    end if
    if source = "people" and m.peopleRows.visible
        restoreListBookmark(m.peopleRows, root, bookmark, false, true)
        return
    end if
    if source = "rows" and m.rows.visible
        restoreListBookmark(m.rows, root, bookmark, false)
    end if
end sub

sub restoreListBookmark(list as object, root as object, bookmark as object, episodeList as boolean, personList = false as boolean)
    for rowIndex = 0 to root.GetChildCount() - 1
        row = root.GetChild(rowIndex)
        if row.title = bookmark.row
            for itemIndex = 0 to row.GetChildCount() - 1
                card = row.GetChild(itemIndex)
                if card.HasField("media") and card.media.Id = bookmark.itemId
                    list.jumpToRowItem = [rowIndex, itemIndex]
                    if personList then focusPeopleRows() else if episodeList then focusEpisodeRows() else focusRows()
                    return
                end if
            end for
        end if
    end for
end sub

sub activate(action as string)
    if handleAccountAction(action) then return
    if action = "home"
        showHome()
    else if action = "libraries"
        showPage({ kind: "libraries", title: "Libraries", activeNav: "libraries" }, true)
    else if action = "livetv"
        showPage({ kind: "livetv", title: "Live TV", offset: 0, activeNav: "livetv" }, true)
    else if action = "liveRetry"
        showPage({ kind: "livetv", title: "Live TV", offset: m.liveTvOffset, activeNav: "livetv" })
    else if action = "liveguide"
        if m.liveTvChannels.Count() > 0
            m.status.text = "Refreshing guide..."
            fetchLiveGuide(m.liveTvChannels)
        end if
    else if action = "liveprev" or action = "livenext"
        offset = m.liveTvOffset
        if action = "liveprev" then offset = offset - 40 else offset = offset + 40
        if offset < 0 then offset = 0
        showPage({ kind: "livetv", title: "Live TV", offset: offset, activeNav: "livetv" })
    else if action = "liveTabChannels"
        showLiveSection(0)
    else if action = "liveTabRecordings"
        showLiveSection(1)
    else if action = "liveTabTimers"
        showLiveSection(2)
    else if action = "dvrRefresh"
        showLiveSection(m.liveSection)
    else if action = "recordProgram"
        if m.dvrPermission
            label = ""
            if m.liveTvChannels.Count() > 0 and type(m.liveTvChannels[0].CurrentProgram) = "roAssociativeArray"
                label = textOrEmpty(m.liveTvChannels[0].CurrentProgram.Name)
            end if
            startRecordConfirmation(m.selectedChannelId, label)
        end if
    else if action = "cancelTimer"
        if m.dvrPermission
            timerId = selectedTimerIdFromRows()
            label = ""
            for each timer in m.timers
                if textOrEmpty(timer.Id) = timerId then label = textOrEmpty(timer.Name)
            end for
            startCancelConfirmation(timerId, label)
        end if
    else if action = "confirmRecord" or action = "confirmCancel"
        executeConfirmedDvr()
    else if action = "cancelConfirm"
        cancelConfirmation()
    else if action = "search"
        openKeyboard("search", "Search your library", m.searchTerm)
    else if action = "searchShowAll"
        showSearchAll()
    else if action = "searchCategoryRetry"
        if m.searchCategory <> invalid
            showPage({ kind: "searchCategory", title: m.searchCategory.label,
                group: m.searchCategory.label, term: m.searchCategory.term,
                offset: m.page.offset, activeNav: "search" })
        end if
    else if action = "dashboard"
        if m.isAdmin then showPage({ kind: "dashboard", title: "Server Dashboard", activeNav: "profile" }, true)
    else if action = "dashRefresh"
        if m.isAdmin then showPage({ kind: "dashboard", title: "Server Dashboard", activeNav: "profile" })
    else if action = "settings"
        showPage({ kind: "settings", title: "Settings", activeNav: m.activeNav }, true)
    else if action = "playlists"
        m.playlistReturnItem = invalid
        m.playlistSource = "server"
        showPage({ kind: "playlists", title: "Playlists", activeNav: "playlists" }, true)
    else if action = "playlistsLocal"
        m.localConfirm = ""
        m.playlistSource = "local"
        if m.page.mode = "pick" and m.playlistReturnItem <> invalid
            addItemToLocalPlaylist(m.playlistReturnItem.Id)
        else
            showPage({ kind: "playlists", title: "Local Playlist", activeNav: "playlists" })
        end if
    else if action = "playlistsServer"
        m.localConfirm = ""
        m.playlistSource = "server"
        showPage({ kind: "playlists", title: "Playlists", activeNav: "playlists" })
    else if action = "playlistAddTo"
        if m.item <> invalid
            m.playlistSource = "server"
            m.playlistReturnItem = m.item
            showPage({ kind: "playlists", title: "Add to Playlist", mode: "pick", activeNav: "playlists" }, true)
        end if
    else if action = "playlistRefresh"
        if m.page.kind = "playlist"
            showPage({ kind: "playlist", title: textOrEmpty(m.page.title), id: m.page.id, activeNav: "playlists" })
        else
            mode = ""
            if m.page.mode = "pick" then mode = "pick"
            showPage({ kind: "playlists", title: "Playlists", mode: mode, activeNav: "playlists" })
        end if
    else if action = "playlistCreate"
        startPlaylistCreate(false)
    else if action = "playlistNew"
        startPlaylistCreate(true)
    else if action = "playlistPlay"
        playPlaylist()
    else if action = "playlistRename"
        openKeyboard("playlistRename", "Rename Playlist", textOrEmpty(m.page.title))
    else if action = "playlistRemove"
        startPlaylistRemoveConfirmation()
    else if action = "playlistRemoveConfirm"
        executePlaylistRemove()
    else if action = "playlistCancelConfirm"
        cancelPlaylistConfirmation()
    else if action = "playlistMoveUp"
        movePlaylistEntry(-1)
    else if action = "playlistMoveDown"
        movePlaylistEntry(1)
    else if action = "localPickAdd"
        if m.playlistReturnItem <> invalid then addItemToLocalPlaylist(m.playlistReturnItem.Id)
    else if action = "localCreate"
        openKeyboard("localCreate", "Create Local Playlist", "")
    else if action = "localPlay"
        playLocalPlaylist()
    else if action = "localRename"
        openKeyboard("localRename", "Rename Local Playlist", textOrEmpty(m.localPlaylist.Name))
    else if action = "localRemove"
        startLocalRemoveConfirmation()
    else if action = "localRemoveConfirm"
        executeLocalRemove()
    else if action = "localCancelConfirm"
        cancelLocalConfirmation()
    else if action = "localMoveUp"
        moveLocalEntry(-1)
    else if action = "localMoveDown"
        moveLocalEntry(1)
    else if action = "localRefresh"
        m.localConfirm = ""
        m.localPlaylist = loadLocalPlaylist()
        showLocalPlaylistPage()
    else if action = "devices"
        showPage({ kind: "devices", title: "Devices", activeNav: "devices" }, true)
    else if action = "deviceRefresh"
        showPage({ kind: "devices", title: "Devices", activeNav: "devices" })
    else if action = "profile"
        showPage({ kind: "profile", title: "Profile", activeNav: "profile" }, true)
    else if action = "motion"
        m.reduceMotion = not m.reduceMotion
        value = "false"
        if m.reduceMotion then value = "true"
        m.registry.Write("reduceMotion", value)
        m.registry.Flush()
        paintProfileActions()
    else if action = "featured" or action = "heroPlay"
        if m.featured <> invalid
            if action = "heroPlay"
                openItem(m.featured, true)
            else
                openItem(m.featured, false)
            end if
        end if
    else if action = "previous" or action = "more"
        if m.page.kind = "listing" or m.page.kind = "search" or m.page.kind = "searchCategory"
            offset = 0
            if m.page.offset <> invalid then offset = m.page.offset
            if action = "previous" then offset = offset - 40 else offset = offset + 40
            if offset < 0 then offset = 0
            nextPage = { kind: m.page.kind, title: m.page.title, id: m.page.id,
                group: m.page.group, term: m.page.term, offset: offset, activeNav: m.page.activeNav }
            showPage(nextPage)
        end if
    else if action = "back"
        ignore = goBack()
    else if action = "play"
        if m.item <> invalid and (textOrEmpty(m.item.Type) = "Series" or textOrEmpty(m.item.Type) = "Season")
            if m.firstEpisode <> invalid then openItem(m.firstEpisode, true)
        else
            startPlayback(false)
        end if
    else if action = "resume"
        startPlayback(true)
    else if action = "watched" and not m.busy
        if m.item = invalid then return
        method = "POST"
        if itemWatched(m.item) then method = "DELETE"
        m.busy = true
        m.status.text = "Updating watch state..."
        sendApi("watched", method, "/UserPlayedItems/" + urlEscape(m.item.Id), { userId: m.userId }, {}, "onApi")
    else if action = "favorite" and not m.busy
        if m.item = invalid then return
        method = "POST"
        if itemFavorite(m.item) then method = "DELETE"
        m.busy = true
        m.status.text = "Updating favorite..."
        sendApi("favorite", method, "/UserFavoriteItems/" + urlEscape(m.item.Id), { userId: m.userId }, {}, "onApi")
    else if action = "next" and m.nextEpisode <> invalid
        openItem(m.nextEpisode, true)
    else if action = "moreepisodes"
        if m.item = invalid then return
        ' Go straight to the series/season browse page: the history stack may
        ' contain Home or Search when an episode was opened from a poster row.
        seriesId = textOrEmpty(m.item.SeriesId)
        seasonId = ""
        if validId(seriesId)
            if validId(m.item.SeasonId) then seasonId = m.item.SeasonId
            showPage({ kind: "detail", title: textOrEmpty(m.item.SeriesName), id: seriesId,
                seasonId: seasonId, activeNav: m.activeNav }, true)
        else if validId(m.item.ParentId)
            showPage({ kind: "listing", title: textOrEmpty(m.item.SeriesName), id: m.item.ParentId,
                offset: 0, activeNav: m.activeNav }, true)
        else if m.history.Count() > 0 and m.history[m.history.Count() - 1].page.kind = "detail"
            ignore = goBack()
        else
            showHome()
        end if
    else if action = "prevEpisodes"
        if m.episodeOffset >= 40 then fetchEpisodes(m.seasonId, m.episodeOffset - 40)
    else if action = "nextEpisodes"
        if m.episodeHasMore then fetchEpisodes(m.seasonId, m.episodeOffset + 40)
    else if action = "people"
        openPeoplePage()
    else if action = "personRefresh"
        if m.person <> invalid
            showPage({ kind: "person", title: textOrEmpty(m.person.Name), id: m.person.Id, activeNav: m.activeNav })
        end if
    end if
end sub

sub onRowSelect(event as object)
    if not m.rows.HasFocus() then return
    if m.page.kind = "devices"
        onDeviceSelect(event)
    else if m.page.kind = "playlists" and m.playlistSource = "local"
        indices = event.GetData()
        if indices.Count() <> 2 then return
        row = m.rows.content.GetChild(indices[0])
        if row = invalid then return
        card = row.GetChild(indices[1])
        if card <> invalid and card.HasField("media")
            if card.media.Available = false
                m.status.text = "This local item is no longer available on the server."
                return
            end if
            chooseRowItem(indices, false)
        end if
    else if m.page.kind = "playlists"
        indices = event.GetData()
        if indices.Count() <> 2 then return
        row = m.rows.content.GetChild(indices[0])
        if row = invalid then return
        card = row.GetChild(indices[1])
        if card <> invalid and card.HasField("media") then choosePlaylistCard(card.media)
    else
        chooseRowItem(event.GetData(), false)
    end if
end sub

sub onEpisodeSelect(event as object)
    if m.episodeRows.HasFocus() then chooseEpisodeItem(event.GetData(), false)
end sub

sub onChannelSelect(event as object)
    if m.channelRows.HasFocus() then chooseLiveItem(event.GetData(), false)
end sub

sub onGuideSelect(event as object)
    if m.guideRows.HasFocus() then chooseGuideItem(event.GetData(), false)
end sub

sub chooseLiveItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.channelRows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return
    tuneLiveChannel(textOrEmpty(card.media.Id))
end sub

sub chooseGuideItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.guideRows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return
    tuneLiveChannel(textOrEmpty(card.media.ChannelId))
end sub

sub chooseRowItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.rows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid then return
    if not card.HasField("media") then return
    if textOrEmpty(card.media.Type) = "Photo"
        showPhotoFromRow(row, indices[1])
        return
    end if
    openItem(card.media, autoplay)
end sub

sub chooseEpisodeItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.episodeRows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return
    if m.page.kind = "livetv" and m.liveSection = 2
        m.selectedTimerId = textOrEmpty(card.media.Id)
        m.status.text = "Timer selected. Choose Cancel Timer to cancel with confirmation."
        focusActions()
        return
    end if
    openItem(card.media, autoplay)
end sub

sub showPhotoFromRow(row as object, index as integer)
    m.photoReturnFocus = invalid
    selected = row.GetChild(index)
    if selected <> invalid and selected.HasField("media")
        m.photoReturnFocus = { source: "rows", row: row.title, itemId: textOrEmpty(selected.media.Id) }
    end if
    m.photoItems = []
    for i = 0 to row.GetChildCount() - 1
        card = row.GetChild(i)
        if card <> invalid and card.HasField("media") then m.photoItems.Push(card.media)
    end for
    showPhotoAt(index)
end sub

sub openItem(item as object, autoplay as boolean)
    if type(item) <> "roAssociativeArray" then return
    if not validId(item.Id) then return
    t = textOrEmpty(item.Type)
    ' Jellyfin marks Series and Season as IsFolder=true; they still use the
    ' seasons/episodes detail scene rather than a generic folder listing.
    detailTypes = ["Series", "Season", "Episode", "Movie", "Audio", "MusicVideo", "Book", "AudioBook", "Photo"]
    folder = item.IsFolder = true or t = "CollectionFolder" or t = "Folder" or t = "MusicArtist" or t = "MusicAlbum" or t = "PhotoAlbum"
    if folder
        matched = false
        for each candidate in detailTypes
            if t = candidate then matched = true
        end for
        if not matched
            collectionType = ""
            if m.libraryTypes[LCase(textOrEmpty(item.Id))] <> invalid
                collectionType = m.libraryTypes[LCase(textOrEmpty(item.Id))]
            end if
            showPage({ kind: "listing", title: textOrEmpty(item.Name), id: item.Id, offset: 0,
                collectionType: collectionType, itemType: t, activeNav: m.activeNav }, true)
            return
        end if
    end if
    seasonId = ""
    if t = "Season" then seasonId = item.Id
    showPage({ kind: "detail", title: textOrEmpty(item.Name), id: item.Id, autoplay: autoplay,
        seasonId: seasonId, activeNav: m.activeNav }, true)
end sub

sub fetchEpisodes(seasonId as string, offset as integer)
    if seasonId = "" then return
    m.episodeOffset = offset
    m.status.text = "Loading episodes..."
    fetch("episodes", "/Items", {
        userId: m.userId, parentId: seasonId, startIndex: offset.ToStr(), limit: "40",
        enableTotalRecordCount: "true", fields: "Overview,Genres", enableUserData: "true"
    })
end sub

sub finishSeasons(data as dynamic)
    items = responseItems(data)
    seasons = []
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id)
            if textOrEmpty(item.Type) = "Season" then seasons.Push(item)
        end if
    end for
    ' Numbered seasons ascend; Specials (0) follow, then unnumbered seasons.
    for i = 0 to seasons.Count() - 2
        for j = i + 1 to seasons.Count() - 1
            if seasonRank(seasons[j]) < seasonRank(seasons[i])
                swap = seasons[i]
                seasons[i] = seasons[j]
                seasons[j] = swap
            end if
        end for
    end for
    m.seasonItems = seasons
    m.seasons.RemoveChildrenIndex(m.seasons.GetChildCount(), 0)
    cursor = 0
    for i = 0 to seasons.Count() - 1
        label = seasonLabel(seasons[i])
        w = buttonWidth(label, 58)
        if w > 260 then w = 260
        if w < 150 then w = 150
        addPill(m.seasons, cursor, 0, w, 58, label)
        cursor = cursor + w + 14
    end for
    m.seasons.visible = seasons.Count() > 0
    if seasons.Count() = 0
        m.episodeRows.visible = false
        m.status.text = "No seasons are available for this series."
        paintSeasonTabs()
        return
    end if
    selected = 0
    wanted = ""
    if m.page.seasonId <> invalid then wanted = m.page.seasonId
    if wanted = "" and m.item <> invalid then
        if textOrEmpty(m.item.Type) = "Season" then wanted = m.item.Id
    end if
    if wanted <> ""
        for i = 0 to seasons.Count() - 1
            if LCase(textOrEmpty(seasons[i].Id)) = LCase(wanted) then selected = i
        end for
    end if
    m.seasonIndex = selected
    m.seasonId = textOrEmpty(seasons[selected].Id)
    paintSeasonTabs()
    fetchEpisodes(m.seasonId, 0)
end sub

sub finishEpisodes(data as dynamic)
    items = responseItems(data)
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Episodes"
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id) and GetInterface(item.Name, "ifString") <> invalid
            card = row.CreateChild("ContentNode")
            card.AddField("media", "assocarray", false)
            card.AddField("posterUri", "string", false)
            card.AddField("progress", "integer", false)
            card.AddField("code", "string", false)
            card.media = item
            card.title = item.Name
            card.code = episodeCode(item)
            runtime = formatRuntime(item.RunTimeTicks)
            played = ""
            if itemWatched(item) then played = "  /  Watched"
            card.subtitle = runtime + played
            card.progress = progressPercent(item)
            card.HDPosterUrl = "pkg:/images/hero-placeholder.png"
            card.posterUri = ""
            artPath = posterPath(item, 640)
            if artPath = "" and validId(item.SeriesId)
                artPath = "/Items/" + urlEscape(item.SeriesId) + "/Images/Backdrop/0?maxWidth=640&quality=85"
            end if
            if artPath <> "" then requestArt(artPath, card, "posterUri")
        end if
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    m.episodeTotal = 0
    m.episodeHasMore = items.Count() = 40
    if type(data) = "roAssociativeArray" and data.TotalRecordCount <> invalid
        if isNumber(data.TotalRecordCount)
            m.episodeTotal = Int(data.TotalRecordCount)
            m.episodeHasMore = m.episodeOffset + items.Count() < m.episodeTotal
        end if
    end if
    m.nextEpisode = findNextEpisode(items)
    if items.Count() > 0 and type(items[0]) = "roAssociativeArray"
        m.firstEpisode = items[0]
    else
        m.firstEpisode = invalid
    end if
    if root.GetChildCount() = 0
        m.episodeRows.content = invalid
        m.episodeRows.visible = false
        m.status.text = "No episodes are available for this season."
    else
        m.episodeRows.content = root
        m.episodeRows.visible = true
        m.status.text = statusHint()
    end if
    updateDetailActions()
end sub

function findNextEpisode(items as object) as dynamic
    if m.item = invalid or textOrEmpty(m.item.Type) <> "Episode" then return invalid
    currentSeason = -1
    currentIndex = -1
    if isNumber(m.item.ParentIndexNumber) then currentSeason = Int(m.item.ParentIndexNumber)
    if isNumber(m.item.IndexNumber) then currentIndex = Int(m.item.IndexNumber)
    best = invalid
    bestIndex = 100000000
    foundCurrent = false
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id)
            if LCase(textOrEmpty(item.Id)) = LCase(textOrEmpty(m.item.Id))
                foundCurrent = true
            else if currentIndex > 0 and isNumber(item.IndexNumber) and isNumber(item.ParentIndexNumber)
                if Int(item.ParentIndexNumber) = currentSeason
                    n = Int(item.IndexNumber)
                    if n > currentIndex and n < bestIndex
                        bestIndex = n
                        best = item
                    end if
                end if
            else if foundCurrent
                return item
            end if
        end if
    end for
    if best <> invalid then return best
    return invalid
end function

sub finishSimilar(data as dynamic)
    items = responseItems(data)
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "More Like This", items)
    if root.GetChildCount() > 0
        displayRows(root, "", "")
    end if
end sub

sub finishDevices(data as dynamic)
    items = responseItems(data)
    m.loading.visible = false
    m.empty.visible = false
    sessions = []
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id)
            if LCase(textOrEmpty(item.DeviceId)) <> LCase(m.deviceId) and LCase(textOrEmpty(item.Id)) <> LCase(m.deviceId)
                sessions.Push(item)
                if sessions.Count() >= 100 then exit for
            end if
        end if
    end for
    m.devices = sessions
    m.heading.text = "Devices"
    m.subheading.visible = true
    m.subheading.text = sessions.Count().ToStr() + " controllable sessions  /  SupportsRemoteControl required"
    setActions(["Refresh", "Back"], ["deviceRefresh", "back"], 64, 224, false, 240, 60, -1)
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Signed-in devices"
    allowed = 0
    for each session in sessions
        permitted = session.SupportsRemoteControl = true
        if permitted then allowed++
        card = row.CreateChild("ContentNode")
        card.AddField("media", "assocarray", false)
        card.AddField("posterUri", "string", false)
        card.AddField("progress", "integer", false)
        card.AddField("number", "string", false)
        card.AddField("program", "string", false)
        card.AddField("subtitle", "string", false)
        card.media = session
        name = textOrEmpty(session.DeviceName)
        if name = "" then name = textOrEmpty(session.Client)
        if name = "" then name = "Jellyfin device"
        card.title = name
        client = textOrEmpty(session.Client)
        if textOrEmpty(session.ApplicationVersion) <> "" then client = client + " " + session.ApplicationVersion
        if client = "" then client = textOrEmpty(session.DeviceType)
        if client = "" then client = "Device"
        card.number = UCase(client)
        now = ""
        if type(session.NowPlayingItem) = "roAssociativeArray"
            now = textOrEmpty(session.NowPlayingItem.Name)
            if now = "" then now = "Playing"
            if session.PlayState <> invalid and session.PlayState.IsPaused = true then now = "Paused: " + now
        else
            now = "Idle"
        end if
        if not permitted then now = now + "  /  Remote control not allowed"
        card.subtitle = client + "  /  " + now
        card.progress = deviceProgressPercent(session)
        card.HDPosterUrl = "pkg:/images/hero-placeholder.png"
        card.posterUri = ""
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    if root.GetChildCount() = 0
        setActions(["Refresh", "Back"], ["deviceRefresh", "back"], 64, 224, false, 240, 60, -1)
        displayRows(root, "No controllable devices", "Jellyfin did not report any other signed-in sessions you may control.")
        return
    end if
    displayRows(root, "", "")
    if allowed = 0
        m.status.text = "No device advertises remote control. Play On is unavailable."
    else if m.playOnItemId <> ""
        m.status.text = "OK on a permitted device sends Play On for the selected title."
    else
        m.status.text = "Open a title first to enable Play On from Devices."
    end if
end sub

function deviceProgressPercent(session as object) as integer
    if type(session) <> "roAssociativeArray" then return 0
    if type(session.NowPlayingItem) <> "roAssociativeArray" then return 0
    if type(session.PlayState) <> "roAssociativeArray" then return 0
    positionTicks = session.PlayState.PositionTicks
    runtime = session.NowPlayingItem.RunTimeTicks
    if not isNumber(positionTicks) or not isNumber(runtime) then return 0
    if runtime <= 0 or positionTicks <= 0 then return 0
    pct = Int((positionTicks / (runtime * 1.0)) * 100)
    if pct < 1 then pct = 1
    if pct > 99 then pct = 99
    return pct
end function

sub showDevicesError(title as string, hint as string)
    m.loading.visible = false
    m.rows.content = invalid
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = title
    m.emptyHint.text = hint
    setActions(["Retry", "Back"], ["deviceRefresh", "back"], 64, 224, false, 240, 60, -1)
    m.focusArea = "nav"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = hint
end sub

sub onDeviceSelect(event as object)
    if not m.rows.HasFocus() then return
    indices = event.GetData()
    if indices.Count() <> 2 then return
    row = m.rows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return
    session = card.media
    name = textOrEmpty(session.DeviceName)
    if name = "" then name = textOrEmpty(session.Client)
    if session.SupportsRemoteControl <> true
        m.status.text = "Remote control is not allowed on " + name + "."
        return
    end if
    if m.playOnItemId = ""
        m.status.text = "Open a title first, then choose Play On from Devices."
        return
    end if
    m.busy = true
    m.status.text = "Sending Play On to " + name + "..."
    path = "/Sessions/" + urlEscape(textOrEmpty(session.Id)) + "/Playing"
    sendApi("playOn", "POST", path, { playCommand: "PlayNow", itemIds: m.playOnItemId }, {}, "onApi")
end sub

sub finishLiveChannels(data as dynamic)
    items = responseItems(data)
    m.loading.visible = false
    m.empty.visible = false
    m.liveTvChannels = []
    channels = []
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id)
            channels.Push(item)
        end if
    end for
    ' Favorites first, then numbered channels (numeric order), then unnumbered.
    for i = 0 to channels.Count() - 2
        for j = i + 1 to channels.Count() - 1
            if liveChannelSortKey(channels[j], false) < liveChannelSortKey(channels[i], false)
                swap = channels[i]
                channels[i] = channels[j]
                channels[j] = swap
            end if
        end for
    end for
    for each item in channels
        if itemFavorite(item)
            m.liveTvChannels.Push(item)
        end if
    end for
    for each item in channels
        if not itemFavorite(item)
            m.liveTvChannels.Push(item)
        end if
    end for
    m.liveTvTotal = 0
    if type(data) = "roAssociativeArray" and isNumber(data.TotalRecordCount)
        m.liveTvTotal = Int(data.TotalRecordCount)
    end if
    m.heading.text = "Live TV"
    m.subheading.visible = true
    if m.liveTvTotal > 0
        m.subheading.text = m.liveTvTotal.ToStr() + " channels  /  Page " + (Int(m.liveTvOffset / 40) + 1).ToStr()
    else
        m.subheading.text = channels.Count().ToStr() + " channels"
    end if
    labels = []
    ids = []
    if m.liveTvOffset > 0
        labels.Push("Previous")
        ids.Push("liveprev")
    end if
    hasMore = channels.Count() = 40
    if m.liveTvTotal > 0 then hasMore = m.liveTvOffset + channels.Count() < m.liveTvTotal
    if hasMore
        labels.Push("Next Page")
        ids.Push("livenext")
    end if
    labels.Push("Guide")
    ids.Push("liveguide")
    m.selectedChannelId = ""
    if m.dvrPermission and m.liveTvChannels.Count() > 0
        first = m.liveTvChannels[0]
        if type(first.CurrentProgram) = "roAssociativeArray" and validId(first.CurrentProgram.Id)
            m.selectedChannelId = textOrEmpty(first.CurrentProgram.Id)
            labels.Push("Record")
            ids.Push("recordProgram")
        end if
    end if
    labels.Push("Back")
    ids.Push("back")
    m.liveTabs.visible = true
    paintLiveTabs()
    setActions(labels, ids, 740, 224, false, 220, 58, -1)
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Channels"
    for each item in m.liveTvChannels
        card = row.CreateChild("ContentNode")
        card.AddField("media", "assocarray", false)
        card.AddField("posterUri", "string", false)
        card.AddField("progress", "integer", false)
        card.AddField("number", "string", false)
        card.AddField("program", "string", false)
        card.media = item
        card.title = textOrEmpty(item.Name)
        number = textOrEmpty(item.Number)
        if number = "" then number = textOrEmpty(item.ChannelNumber)
        if number = "" then number = "TV"
        card.number = "CH " + number
        programText = ""
        percent = 0
        if item.CurrentProgram <> invalid then programText = "Now: " + textOrEmpty(item.CurrentProgram.Name)
        card.program = programText
        card.progress = percent
        card.HDPosterUrl = "pkg:/images/placeholder.png"
        card.posterUri = ""
        artPath = posterPath(item, 300)
        if artPath <> "" then requestArt(artPath, card, "posterUri")
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    if root.GetChildCount() = 0
        m.channelRows.content = invalid
        m.channelRows.visible = false
        m.guideRows.visible = false
        m.liveTabs.visible = true
        setActions(["Back"], ["back"], 740, 224, false, 220, 58, -1)
        m.empty.visible = true
        m.emptyTitle.text = "No Live TV channels"
        m.emptyHint.text = "Live TV is not set up on this Jellyfin server. Choose another destination."
        m.focusArea = "nav"
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        m.status.text = ""
        return
    end if
    m.channelRows.content = root
    m.channelRows.visible = true
    m.status.text = statusHint()
    fetchLiveGuide(m.liveTvChannels)
end sub

function liveChannelSortKey(item as object, favorite as boolean) as string
    number = textOrEmpty(item.Number)
    if number = "" then number = textOrEmpty(item.ChannelNumber)
    rank = "2"
    key = "999999"
    if number <> ""
        rank = "0"
        num = Val(number)
        if num > 0 and num < 999999
            key = Right("000000" + Int(num).ToStr(), 6)
        else
            rank = "1"
            key = LCase(number)
        end if
    end if
    return rank + "_" + key + "_" + LCase(textOrEmpty(item.Name)) + "_" + LCase(textOrEmpty(item.Id))
end function

sub fetchLiveGuide(channels as object)
    if channels.Count() = 0 then return
    ids = []
    limit = channels.Count()
    if limit > 20 then limit = 20
    for i = 0 to limit - 1
        ids.Push(textOrEmpty(channels[i].Id))
    end for
    query = { userId: m.userId, channelIds: JoinString(ids, ","), startIndex: "0", limit: "200" }
    window = utcGuideWindow()
    if window.min <> "" and window.max <> ""
        query.minStartDate = window.min
        query.maxStartDate = window.max
    end if
    m.status.text = "Loading guide..."
    fetch("liveGuide", "/LiveTv/Programs", query)
end sub

function JoinString(parts as object, separator as string) as string
    result = ""
    for i = 0 to parts.Count() - 1
        if result <> "" then result = result + separator
        result = result + parts[i]
    end for
    return result
end function

function utcGuideWindow() as object
    result = { min: "", max: "" }
    try
        dt = CreateObject("roDateTime")
        nowSeconds = dt.ToSeconds()
        result.min = formatUtcDateTime(dt, nowSeconds)
        result.max = formatUtcDateTime(dt, nowSeconds + 14400)
    catch e
        result = { min: "", max: "" }
    end try
    return result
end function

function formatUtcDateTime(dt as object, epochSeconds as integer) as string
    dt.FromSeconds(epochSeconds)
    dt.AsUTC()
    return Right("0000" + dt.GetYear().ToStr(), 4) + "-" + Right("00" + dt.GetMonth().ToStr(), 2) + "-" + Right("00" + dt.GetDay().ToStr(), 2) + "T" + Right("00" + dt.GetHours().ToStr(), 2) + ":" + Right("00" + dt.GetMinutes().ToStr(), 2) + ":" + Right("00" + dt.GetSeconds().ToStr(), 2) + "Z"
end function

sub finishLiveGuide(data as dynamic)
    items = responseItems(data)
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Guide  /  Now & Next (UTC)"
    channelNames = {}
    channelNumbers = {}
    for each channel in m.liveTvChannels
        channelNames[LCase(textOrEmpty(channel.Id))] = textOrEmpty(channel.Name)
        num = textOrEmpty(channel.Number)
        if num = "" then num = textOrEmpty(channel.ChannelNumber)
        channelNumbers[LCase(textOrEmpty(channel.Id))] = num
    end for
    for each item in items
        if type(item) = "roAssociativeArray" and validId(item.Id) and GetInterface(item.Name, "ifString") <> invalid
            channelId = LCase(textOrEmpty(item.ChannelId))
            if channelNames[channelId] = invalid then channelNames[channelId] = textOrEmpty(item.ChannelName)
            card = row.CreateChild("ContentNode")
            card.AddField("media", "assocarray", false)
            card.AddField("posterUri", "string", false)
            card.AddField("progress", "integer", false)
            card.AddField("code", "string", false)
            card.media = item
            card.title = item.Name
            card.code = formatGuideTime(textOrEmpty(item.StartDate), textOrEmpty(item.EndDate))
            num = channelNumbers[channelId]
            if num = "" then num = "LIVE"
            card.subtitle = "CH " + num + "  /  " + textOrEmpty(channelNames[channelId])
            card.progress = 0
            card.HDPosterUrl = "pkg:/images/hero-placeholder.png"
            card.posterUri = ""
            artPath = posterPath(item, 640)
            if artPath = "" then artPath = "/Items/" + urlEscape(textOrEmpty(item.ChannelId)) + "/Images/Primary?maxWidth=640&quality=85"
            if artPath <> "" then requestArt(artPath, card, "posterUri")
        end if
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    if root.GetChildCount() = 0
        m.guideRows.content = invalid
        m.guideRows.visible = false
        m.status.text = "Guide data is unavailable for these channels."
    else
        m.guideRows.content = root
        m.guideRows.visible = true
        m.status.text = statusHint()
    end if
end sub

function formatGuideTime(startDate as string, endDate as string) as string
    startText = ""
    endText = ""
    if Len(startDate) >= 16 then startText = Mid(startDate, 12, 5)
    if Len(endDate) >= 16 then endText = Mid(endDate, 12, 5)
    if startText = "" and endText = "" then return "LIVE"
    if endText = "" then return startText
    return startText + "-" + endText
end function

sub onLaunch()
    link = m.top.launch
    if type(link) <> "roAssociativeArray" then return
    if not validId(link.id) then return
    if link.mediaType <> "movie" and link.mediaType <> "episode" and link.mediaType <> "series" and link.mediaType <> "season" and link.mediaType <> "shortformvideo"
        return
    end if
    m.pendingLink = link
    openPendingLink()
end sub

sub openPendingLink()
    if m.pendingLink = invalid or m.token = "" then return
    if m.page.kind = "account" or m.page.kind = "signin" or m.page.kind = "quick" or m.page.kind = "boot" then return
    link = m.pendingLink
    m.pendingLink = invalid
    if m.video.visible then endPlayback("")
    if m.top.dialog <> invalid
        m.top.dialog.UnobserveField("buttonSelected")
        m.top.dialog.close = true
    end if
    if link.mediaType = "series" or link.mediaType = "season"
        seasonId = ""
        if link.mediaType = "season" then seasonId = link.id
        showPage({ kind: "detail", title: "Opening title", id: link.id, seasonId: seasonId, activeNav: m.activeNav }, true)
    else
        showPage({ kind: "detail", title: "Opening title", id: link.id, autoplay: true, activeNav: m.activeNav }, true)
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
    resume = m.homeData.resume
    nextUp = m.homeData.nextUp
    latest = m.homeData.latest
    root = CreateObject("roSGNode", "ContentNode")
    m.featuredList = []
    seen = {}
    for each candidates in [resume, nextUp, latest]
        if m.featuredList.Count() >= 10 then exit for
        for each candidate in candidates
            if m.featuredList.Count() >= 10 then exit for
            if type(candidate) = "roAssociativeArray"
                if validId(candidate.Id) and textOrEmpty(candidate.Name) <> ""
                    key = LCase(candidate.Id)
                    if seen[key] = invalid
                        seen[key] = true
                        m.featuredList.Push(candidate)
                    end if
                end if
            end if
        end for
    end for
    if m.featuredList.Count() > 0
        m.heroIndex = 0
        paintHero()
        m.hero.visible = true
        m.heading.visible = false
        m.heroTimer.control = "stop"
        if m.featuredList.Count() > 1 and not m.reduceMotion then m.heroTimer.control = "start"
    else
        m.featured = invalid
        m.hero.visible = false
        m.heroTimer.control = "stop"
        m.heading.visible = true
        m.heading.text = "Home"
    end if
    appendRow(root, "Continue Watching", resume)
    appendRow(root, "Next Up", nextUp)
    appendRow(root, "Latest", latest)
    if root.GetChildCount() = 0
        title = "Nothing here yet"
        hint = "No titles were returned. Open Libraries to browse folders, or choose Search to find something."
        if m.homeError <> invalid
            title = "Can't load your library"
            hint = failureMessage(m.homeError) + " Press Home to try again."
        end if
        displayRows(root, title, hint)
    else
        displayRows(root, "", "")
    end if
end sub

sub finishListing(data as dynamic)
    items = responseItems(data)
    root = CreateObject("roSGNode", "ContentNode")
    if m.page.kind = "libraries"
        for each view in items
            if type(view) = "roAssociativeArray" and validId(view.Id)
                m.libraryTypes[LCase(textOrEmpty(view.CollectionType))] = LCase(textOrEmpty(view.CollectionType))
                m.libraryTypes[LCase(textOrEmpty(view.Id))] = LCase(textOrEmpty(view.CollectionType))
            end if
        end for
        appendRow(root, "Your libraries", items)
    else if m.page.kind = "search"
        appendSearchGroups(root, items)
    else
        m.currentBrowseItems = items
        category = ""
        if m.page.collectionType <> invalid then category = m.page.collectionType
        if m.page.itemType = "MusicArtist" or m.page.itemType = "MusicAlbum" then category = "music"
        if m.page.itemType = "PhotoAlbum" then category = "photos"
        if category = "music" or category = "photos" or category = "books"
            m.browseGroups = appendLibraryGroups(root, items, category)
        else
            m.browseGroups = ""
            appendRow(root, "All titles", items)
        end if
    end if
    if m.page.kind = "libraries"
        m.heading.text = "Libraries"
        m.subheading.text = "Choose a library to browse."
        m.subheading.visible = true
    else if m.page.kind = "search"
        m.heading.text = "Search"
        m.subheading.text = "Results for " + Chr(34) + textOrEmpty(m.page.term) + Chr(34)
        m.subheading.visible = true
    else
        m.heading.text = textOrEmpty(m.page.title)
        total = invalid
        if type(data) = "roAssociativeArray" and data.TotalRecordCount <> invalid then total = data.TotalRecordCount
        pageNum = Int(m.page.offset / 40) + 1
        if isNumber(total)
            m.subheading.text = Int(total).ToStr() + " titles  /  Page " + pageNum.ToStr()
        else
            m.subheading.text = "Page " + pageNum.ToStr()
        end if
        if m.browseGroups <> ""
            m.subheading.text = m.subheading.text + "  /  Down: " + m.browseGroups
        end if
        m.subheading.visible = true
    end if
    if m.page.kind = "listing" or m.page.kind = "search"
        labels = []
        ids = []
        if m.page.kind = "search"
            labels.Push("Edit Search")
            ids.Push("search")
            if m.searchGroups.Count() > 0
                labels.Push("Show All")
                ids.Push("searchShowAll")
            end if
        end if
        if m.page.offset > 0
            labels.Push("Previous Page")
            ids.Push("previous")
        end if
        hasMore = items.Count() = 40
        if type(data) = "roAssociativeArray" and data.TotalRecordCount <> invalid
            totalNum = data.TotalRecordCount
            if isNumber(totalNum) then hasMore = m.page.offset + items.Count() < totalNum
        end if
        if hasMore
            labels.Push("Next Page")
            ids.Push("more")
        end if
        if labels.Count() > 0
            setActions(labels, ids, 64, 224, false, 0, 60, -1)
        else
            m.actions.visible = false
        end if
    end if
    if root.GetChildCount() = 0
        title = "No titles here"
        hint = "This library returned no browsable titles. Choose another library or go Home."
        if m.page.kind = "search"
            title = "No matches found"
            hint = "Try a different search term. Choose Search in the navigation bar to search again."
        else if m.page.kind = "libraries"
            title = "No libraries found"
            hint = "Your Jellyfin account did not return any libraries. Check your server permissions or sign in again."
        end if
        displayRows(root, title, hint)
    else
        displayRows(root, "", "")
    end if
end sub

function responseItems(data as dynamic) as object
    if type(data) = "roArray" then return data
    if type(data) = "roAssociativeArray"
        if type(data.Items) = "roArray" then return data.Items
    end if
    return []
end function

function appendLibraryGroups(root as object, items as object, category as string) as string
    groups = []
    if category = "music"
        groups = [
            { label: "Artists", types: ["MusicArtist", "Artist"] },
            { label: "Albums", types: ["MusicAlbum"] },
            { label: "Tracks", types: ["Audio"] },
            { label: "Music Videos", types: ["MusicVideo"] }
        ]
    else if category = "photos"
        groups = [
            { label: "Albums", types: ["PhotoAlbum", "Folder"] },
            { label: "Photos", types: ["Photo"] }
        ]
    else if category = "books"
        groups = [
            { label: "Books", types: ["Book", "AudioBook"] },
            { label: "Folders", types: ["Folder", "CollectionFolder"] }
        ]
    end if
    labels = []
    for each group in groups
        matches = []
        for each item in items
            if type(item) = "roAssociativeArray"
                itemType = textOrEmpty(item.Type)
                for each candidate in group.types
                    if itemType = candidate then matches.Push(item)
                end for
            end if
        end for
        if matches.Count() > 0 then labels.Push(group.label)
        appendRow(root, group.label, matches)
    end for
    return joinParts(labels, ", ")
end function

function searchCategoryGroups() as object
    return [
        { label: "Movies", types: ["Movie"] },
        { label: "Series", types: ["Series"] },
        { label: "Episodes", types: ["Episode"] },
        { label: "Music", types: ["Audio", "MusicAlbum", "MusicArtist"] },
        { label: "Playlists", types: ["Playlist"] },
        { label: "Photos", types: ["Photo", "PhotoAlbum"] },
        { label: "People", types: ["Person"] },
        { label: "Channels", types: ["TvChannel", "LiveTvChannel"] }
    ]
end function

function searchGroupByLabel(label as string) as dynamic
    for each group in searchCategoryGroups()
        if group.label = label then return group
    end for
    return invalid
end function

function searchCategoryQuery(offset as string) as object
    if m.searchCategory = invalid then return {}
    types = ""
    for each candidate in m.searchCategory.types
        if types <> "" then types = types + ","
        types = types + candidate
    end for
    return { userId: m.userId, startIndex: offset, limit: "40",
        enableTotalRecordCount: "true", searchTerm: m.searchCategory.term,
        recursive: "true", includeItemTypes: types }
end function

sub showSearchAll()
    if m.searchGroups.Count() = 0 then return
    index = 0
    if m.focusArea = "rows" and m.rows.content <> invalid
        indices = m.rows.rowItemFocused
        if indices.Count() = 2 then index = indices[0]
        m.searchReturnBookmark = captureRowBookmark(m.rows, "rows")
    end if
    if index < 0 then index = 0
    if index >= m.searchGroups.Count() then index = m.searchGroups.Count() - 1
    group = m.searchGroups[index]
    showPage({ kind: "searchCategory", title: group.label, group: group.label,
        term: textOrEmpty(m.page.term), offset: 0, activeNav: "search" }, true)
end sub

sub finishSearchCategory(data as dynamic)
    if m.page.kind <> "searchCategory" or m.searchCategory = invalid then return
    items = responseItems(data)
    m.loading.visible = false
    m.empty.visible = false
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, m.searchCategory.label, items)
    total = invalid
    if type(data) = "roAssociativeArray" and isNumber(data.TotalRecordCount) then total = Int(data.TotalRecordCount)
    pageNum = Int(m.page.offset / 40) + 1
    if total <> invalid
        m.subheading.text = total.ToStr() + " matches  /  Page " + pageNum.ToStr()
    else
        m.subheading.text = "Page " + pageNum.ToStr()
    end if
    labels = []
    ids = []
    if m.page.offset > 0
        labels.Push("Previous Page")
        ids.Push("previous")
    end if
    hasMore = items.Count() = 40
    if total <> invalid then hasMore = m.page.offset + items.Count() < total
    if hasMore
        labels.Push("Next Page")
        ids.Push("more")
    end if
    labels.Push("Back")
    ids.Push("back")
    setActions(labels, ids, 64, 224, false, 0, 60, -1)
    if root.GetChildCount() = 0
        displayRows(root, "No " + m.searchCategory.label + " matches", "No matches in this category for " + Chr(34) + m.searchCategory.term + Chr(34) + ".")
        m.status.text = statusHint()
        return
    end if
    displayRows(root, "", "")
    restoreRowBookmark(root)
    m.status.text = statusHint()
end sub

sub showSearchCategoryError(hint as string)
    m.loading.visible = false
    m.rows.content = invalid
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = "Can't load search results"
    m.emptyHint.text = hint + " Choose Retry or Back."
    setActions(["Retry", "Back"], ["searchCategoryRetry", "back"], 64, 224, false, 220, 58, -1)
    m.status.text = hint + " Choose Retry or Back."
end sub

sub appendSearchGroups(root as object, items as object)
    groups = searchCategoryGroups()
    m.searchGroups = []
    for each group in groups
        matches = []
        for each item in items
            if type(item) = "roAssociativeArray"
                itemType = textOrEmpty(item.Type)
                for each candidate in group.types
                    if itemType = candidate then matches.Push(item)
                end for
            end if
        end for
        if matches.Count() > 0 then m.searchGroups.Push(group)
        appendRow(root, group.label, matches)
    end for
end sub

sub appendRow(root as object, name as string, items as object)
    row = CreateObject("roSGNode", "ContentNode")
    row.title = name
    for each item in items
        if type(item) = "roAssociativeArray"
            if validId(item.Id) and GetInterface(item.Name, "ifString") <> invalid
                card = row.CreateChild("ContentNode")
                card.AddField("media", "assocarray", false)
                card.AddField("posterUri", "string", false)
                card.AddField("progress", "integer", false)
                card.AddField("subtitle", "string", false)
                card.media = item
                card.title = item.Name
                card.subtitle = cardSubtitle(item)
                card.progress = progressPercent(item)
                card.HDPosterUrl = "pkg:/images/placeholder.png"
                card.posterUri = ""
                artPath = posterPath(item, 300)
                if artPath <> "" then requestArt(artPath, card, "posterUri")
            end if
        end if
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
end sub

sub displayRows(root as object, emptyTitle as string, emptyHint as string)
    m.loading.visible = false
    if root.GetChildCount() = 0
        m.returnFocus = invalid
        if m.actions.visible and m.page.kind = "search" and m.navSelected = navIndexOf("search") then focusActions()
        m.rows.visible = false
        m.empty.visible = true
        m.emptyTitle.text = emptyTitle
        m.emptyHint.text = emptyHint
        if m.focusArea = "rows"
            m.focusArea = "nav"
            m.top.SetFocus(true)
            paintNav()
        end if
        return
    end if
    m.empty.visible = false
    m.rows.content = root
    m.rows.visible = true
    if m.page.kind = "home" and m.hero.visible
        m.rows.translation = [48, 628]
    else if m.page.kind = "detail"
        m.rows.translation = [64, 654]
    else if m.actions.visible and m.page.kind <> "detail" and m.page.kind <> "profile" and not m.auth.visible
        m.rows.translation = [64, 300]
    else
        m.rows.translation = [64, 236]
    end if
    m.status.text = statusHint()
    restoreRowBookmark(root)
end sub

sub showDetail(data as dynamic)
    if type(data) <> "roAssociativeArray" or not validId(data.Id) or GetInterface(data.Name, "ifString") = invalid
        showDetailError("Title unavailable.", "Jellyfin did not return details for this title. Press Back to return.")
        return
    end if
    m.loading.visible = false
    m.empty.visible = false
    m.item = data
    m.cast = collectPeople(data.People)
    itemType = textOrEmpty(data.Type)
    if itemType = "Movie" or itemType = "Episode" or itemType = "Audio" or itemType = "MusicVideo" or itemType = "Recording"
        m.playOnItemId = data.Id
    end if
    seriesBrowse = itemType = "Series" or itemType = "Season"
    setDetailLayout(seriesBrowse)
    m.detailBackdrop.uri = "pkg:/images/hero-placeholder.png"
    backdrop = backdropPath(data, 1600)
    if backdrop <> "" then requestArt(backdrop, m.detailBackdrop, "uri")
    m.detailArt.uri = "pkg:/images/placeholder.png"
    poster = posterPath(data, 450)
    if poster <> "" then requestArt(poster, m.detailArt, "uri")
    kicker = UCase(itemType)
    if kicker = "" then kicker = "TITLE"
    m.detailKicker.text = kicker
    title = textOrEmpty(data.Name)
    m.detailTitle.text = title
    m.detailMeta.text = detailMetaLine(data)
    copy = textOrEmpty(data.Overview)
    if copy = "" then copy = "No overview is available for this title."
    if seriesBrowse
        m.detailCopy.height = 180
        m.detailCopy.text = truncateText(copy, 260)
    else
        m.detailCopy.height = 290
        m.detailCopy.text = truncateText(copy, 620)
    end if
    m.detail.visible = true
    m.heading.visible = false
    m.subheading.visible = false
    m.rows.visible = false
    m.navSelected = navIndexOf(m.activeNav)
    updateDetailActions()
    m.status.text = statusHint()
    paintNav()
    if seriesBrowse
        seriesId = textOrEmpty(data.SeriesId)
        if itemType = "Series" then seriesId = data.Id
        if validId(seriesId)
            m.status.text = "Loading seasons..."
            fetch("seasons", "/Shows/" + urlEscape(seriesId) + "/Seasons", { userId: m.userId, fields: "Overview,Genres" })
        else
            m.status.text = "Seasons are unavailable for this title."
        end if
    else if itemType = "Movie"
        fetch("similar", "/Items/" + urlEscape(data.Id) + "/Similar", { userId: m.userId, limit: "12", fields: "Overview,Genres" })
    else if itemType = "Book" or itemType = "AudioBook"
        m.status.text = "Books are not playable on this Roku channel."
    else if itemType = "Audio" or itemType = "MusicVideo"
        m.status.text = "Audio playback uses the native Roku player; decoder support varies by device."
    else if itemType = "Recording"
        m.status.text = "Recording playback uses the native Roku player and Jellyfin stream negotiation."
    else if itemType = "Episode" and m.nextEpisode = invalid and validId(data.SeasonId)
        fetch("episodeContext", "/Items", { userId: m.userId, parentId: data.SeasonId,
            startIndex: "0", limit: "100", enableTotalRecordCount: "true", fields: "Overview,Genres" })
    end if
    if m.page.autoplay = true
        m.page.autoplay = false
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintActions()
        startPlayback(true)
    else if m.focusArea = "nav"
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintActions()
    else
        paintActions()
    end if
end sub

sub showDetailError(title as string, hint as string)
    m.loading.visible = false
    m.detail.visible = false
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = title
    m.emptyHint.text = hint
    m.focusArea = "nav"
    m.top.SetFocus(true)
    paintNav()
end sub

function collectPeople(people as dynamic) as object
    result = []
    if type(people) <> "roArray" then return result
    seen = {}
    for each entry in people
        if type(entry) = "roAssociativeArray" and validId(entry.Id)
            name = textOrEmpty(entry.Name)
            id = textOrEmpty(entry.Id)
            if name <> "" and seen[id] <> true
                seen[id] = true
                person = {
                    Id: id, Name: name,
                    Role: textOrEmpty(entry.Role),
                    Type: textOrEmpty(entry.Type),
                    PrimaryImageTag: textOrEmpty(entry.PrimaryImageTag)
                }
                result.Push(person)
                if result.Count() >= 20 then exit for
            end if
        end if
    end for
    return result
end function

function personArtPath(person as object, width as integer) as string
    if type(person) <> "roAssociativeArray" then return ""
    name = textOrEmpty(person.Name)
    if name = "" then return ""
    if m.artSaver then width = Int(width / 2)
    quality = "90"
    if m.artSaver then quality = "70"
    path = "/Persons/" + urlEscape(name) + "/Images/Primary?maxWidth=" + width.ToStr() + "&quality=" + quality
    tag = textOrEmpty(person.PrimaryImageTag)
    if tag <> "" then path = path + "&tag=" + urlEscape(tag)
    return path
end function

sub showPeopleRows()
    root = CreateObject("roSGNode", "ContentNode")
    directors = []
    cast = []
    artUsed = 0
    for each person in m.cast
        isDirector = LCase(person.Type) = "director" or InStr(1, LCase(person.Role), "director") > 0
        if isDirector then directors.Push(person) else cast.Push(person)
    end for
    if directors.Count() > 0 then appendPersonRow(root, "Directors", directors, artUsed)
    artUsed = artUsed + directors.Count()
    if cast.Count() > 0 then appendPersonRow(root, "Cast", cast, artUsed)
    if root.GetChildCount() = 0
        m.empty.visible = true
        m.emptyTitle.text = "No cast or directors"
        m.emptyHint.text = "Jellyfin did not return people for this title."
        setActions(["Back"], ["back"], 64, 224, false, 180, 58, -1)
        m.status.text = "No cast or directors are listed for this title."
        return
    end if
    m.empty.visible = false
    m.peopleRows.content = root
    m.peopleRows.visible = true
    if m.peopleFocusBookmark <> invalid
        restoreListBookmark(m.peopleRows, root, m.peopleFocusBookmark, false, true)
    else
        restoreRowBookmark(root)
    end if
    m.status.text = statusHint()
end sub

sub appendPersonRow(root as object, name as string, people as object, artOffset as integer)
    row = CreateObject("roSGNode", "ContentNode")
    row.title = name
    for i = 0 to people.Count() - 1
        person = people[i]
        card = row.CreateChild("ContentNode")
        card.AddField("media", "assocarray", false)
        card.AddField("posterUri", "string", false)
        card.AddField("subtitle", "string", false)
        card.media = person
        card.title = person.Name
        subtitle = person.Role
        if subtitle = "" then subtitle = person.Type
        card.subtitle = subtitle
        card.posterUri = ""
        if artOffset + i < 20
            path = personArtPath(person, 300)
            if path <> "" then requestArt(path, card, "posterUri")
        end if
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
end sub

sub focusPeopleRows()
    if not m.peopleRows.visible then return
    m.focusArea = "peopleRows"
    m.peopleRows.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = statusHint()
end sub

sub choosePersonItem(indices as object, autoplay as boolean)
    if indices.Count() <> 2 then return
    row = m.peopleRows.content.GetChild(indices[0])
    if row = invalid then return
    card = row.GetChild(indices[1])
    if card = invalid or not card.HasField("media") then return
    m.peopleFocusBookmark = { source: "people", row: row.title, itemId: textOrEmpty(card.media.Id) }
    openPersonPage(card.media)
end sub

sub onPeopleSelect(event as object)
    if m.peopleRows.HasFocus() then choosePersonItem(event.GetData(), false)
end sub

sub openPeoplePage()
    if m.item = invalid then return
    m.peopleTitle = textOrEmpty(m.item.Name)
    showPage({ kind: "people", title: "Cast & Crew", id: m.item.Id, activeNav: m.activeNav }, true)
end sub

sub openPersonPage(person as object)
    if type(person) <> "roAssociativeArray" or not validId(person.Id) then return
    m.person = person
    showPage({ kind: "person", title: textOrEmpty(person.Name), id: person.Id, activeNav: m.activeNav }, true)
end sub

sub finishPersonItems(data as dynamic)
    items = responseItems(data)
    limit = items.Count()
    if limit > 50 then limit = 50
    entries = []
    for i = 0 to limit - 1
        if type(items[i]) = "roAssociativeArray" and validId(items[i].Id) and GetInterface(items[i].Name, "ifString") <> invalid
            entries.Push(items[i])
        end if
    end for
    m.personItems = entries
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "Related Titles", entries)
    if root.GetChildCount() = 0
        m.detailCopy.text = "No related titles for this person in your library."
        displayRows(root, "No related titles", "This person has no related titles in your Jellyfin library.")
        m.status.text = "No related titles for this person."
        return
    end if
    m.detailCopy.text = entries.Count().ToStr() + " related title"
    if entries.Count() <> 1 then m.detailCopy.text = m.detailCopy.text + "s"
    m.detailCopy.text = m.detailCopy.text + " in your library."
    displayRows(root, "", "")
    m.rows.translation = [64, 654]
    m.status.text = statusHint()
end sub

sub showPersonError(title as string, hint as string)
    m.rows.content = invalid
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = title
    m.emptyHint.text = hint
    m.detailCopy.text = hint
    setActions(["Retry", "Back"], ["personRefresh", "back"], 416, 560, false, 0, 60, -1)
    m.status.text = hint
end sub

sub finishPlaylistList(data as dynamic)
    items = responseItems(data)
    limit = items.Count()
    if limit > 50 then limit = 50
    entries = []
    for i = 0 to limit - 1
        if type(items[i]) = "roAssociativeArray" and validId(items[i].Id) and GetInterface(items[i].Name, "ifString") <> invalid
            entries.Push(items[i])
        end if
    end for
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "Server Playlists", entries)
    if root.GetChildCount() = 0
        if m.page.mode = "pick"
            displayRows(root, "No playlists", "Create a server playlist first from the Playlists destination.")
        else
            displayRows(root, "No playlists", "Jellyfin returned no server playlists. Choose Create to start one.")
        end if
        setActions(["Create", "Refresh", "Back"], ["playlistCreate", "playlistRefresh", "back"], 64, 224, false, 220, 58, -1)
        m.status.text = statusHint()
        return
    end if
    m.rows.translation = [64, 300]
    displayRows(root, "", "")
    m.rows.translation = [64, 300]
    if m.page.mode = "pick" and m.playlistReturnItem <> invalid
        m.status.text = "OK  Add title to this playlist    Back  Return to title"
    else
        m.status.text = "OK  Open playlist    Back  Return"
    end if
    restoreRowBookmark(root)
end sub

function playlistSubtitle(item as object) as string
    count = 0
    if isNumber(item.ChildCount) then count = Int(item.ChildCount)
    if count = 1 then return "1 title"
    if count > 1 then return count.ToStr() + " titles"
    return "Server playlist"
end function

sub openPlaylistDetail(item as object)
    if type(item) <> "roAssociativeArray" or not validId(item.Id) then return
    showPage({ kind: "playlist", title: textOrEmpty(item.Name), id: item.Id, activeNav: "playlists" }, true)
end sub

sub addItemToPlaylist(playlistId as string, itemId as string)
    if not validId(playlistId) or not validId(itemId) then return
    m.busy = true
    m.status.text = "Adding title to playlist..."
    sendApi("playlistAdd", "POST", "/Playlists/" + urlEscape(playlistId) + "/Items", {
        ids: itemId, userId: m.userId
    }, {}, "onApi")
end sub

sub choosePlaylistCard(item as object)
    if type(item) <> "roAssociativeArray" or not validId(item.Id) then return
    if m.page.mode = "pick" and m.playlistReturnItem <> invalid
        addItemToPlaylist(item.Id, m.playlistReturnItem.Id)
        return
    end if
    openPlaylistDetail(item)
end sub

sub startPlaylistCreate(withItem = false as boolean)
    m.playlistSeedIds = []
    if withItem and m.playlistReturnItem <> invalid then m.playlistSeedIds = [m.playlistReturnItem.Id]
    openKeyboard("playlistName", "New Playlist", "")
end sub

sub submitPlaylistName(name as string)
    trimmed = name.Trim()
    if trimmed = "" or Len(trimmed) > 100
        m.status.text = "Playlist name must be 1-100 characters."
        return
    end if
    m.busy = true
    m.status.text = "Creating server playlist..."
    sendApi("playlistCreate", "POST", "/Playlists", {}, {
        Name: trimmed, Ids: m.playlistSeedIds, UserId: m.userId
    }, "onApi")
end sub

sub playPlaylist()
    if m.playlistEntries.Count() = 0
        m.status.text = "This playlist has no playable items."
        return
    end if
    openItem(m.playlistEntries[0], true)
end sub

sub finishPlaylistMeta(data as dynamic)
    if m.page.kind <> "playlist" or type(data) <> "roAssociativeArray" then return
    canEdit = true
    if type(data.Shares) = "roArray"
        for each share in data.Shares
            if type(share) = "roAssociativeArray" and textOrEmpty(share.UserId) = m.userId and share.CanEdit = false
                canEdit = false
            end if
        end for
    end if
    m.playlistCanEdit = canEdit
    if m.playlistConfirm = "remove" and not canEdit then m.playlistConfirm = ""
    updatePlaylistActions()
    count = 0
    if type(data.ItemIds) = "roArray" then count = data.ItemIds.Count()
    if count > 0
        m.subheading.text = count.ToStr() + " item"
        if count <> 1 then m.subheading.text = m.subheading.text + "s"
    else
        m.subheading.text = "Server playlist"
    end if
end sub

sub finishPlaylistEntries(data as dynamic)
    if m.page.kind <> "playlist" then return
    items = responseItems(data)
    limit = items.Count()
    if limit > 50 then limit = 50
    entries = []
    for i = 0 to limit - 1
        if type(items[i]) = "roAssociativeArray" and type(items[i].Item) = "roAssociativeArray"
            entry = items[i].Item
            if validId(entry.Id)
                entry.PlaylistItemId = textOrEmpty(items[i].PlaylistItemId)
                entries.Push(entry)
            end if
        end if
    end for
    m.playlistEntries = entries
    root = CreateObject("roSGNode", "ContentNode")
    appendRow(root, "Playlist Items", entries)
    if root.GetChildCount() = 0
        updatePlaylistActions()
        displayRows(root, "Empty playlist", "This server playlist has no items yet.")
        m.status.text = "This playlist has no items."
        m.playlistRefreshing = false
        return
    end if
    updatePlaylistActions()
    displayRows(root, "", "")
    m.rows.translation = [64, 300]
    restoreRowBookmark(root)
    restorePlaylistFocus()
    if m.playlistRefreshing
        m.playlistRefreshing = false
        m.status.text = "Playlist updated."
    else
        m.status.text = statusHint()
    end if
end sub

sub showPlaylistsError(title as string, hint as string)
    m.loading.visible = false
    m.playlistRefreshing = false
    m.rows.content = invalid
    m.rows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = title
    m.emptyHint.text = hint
    setActions(["Retry", "Back"], ["playlistRefresh", "back"], 64, 224, false, 220, 58, -1)
    m.status.text = hint
end sub

sub updatePlaylistActions()
    if m.page.kind <> "playlist" then return
    if m.playlistConfirm = "remove"
        m.selected = 0
        setActions(["Confirm Remove", "Keep"], ["playlistRemoveConfirm", "playlistCancelConfirm"], 64, 224, false, 240, 58, -1)
        m.focusArea = "actions"
        m.top.SetFocus(true)
        paintActions()
        return
    end if
    labels = ["Play", "Refresh", "Back"]
    ids = ["playlistPlay", "playlistRefresh", "back"]
    if m.playlistCanEdit
        labels = ["Play", "Rename", "Remove", "Move Up", "Move Down", "Refresh", "Back"]
        ids = ["playlistPlay", "playlistRename", "playlistRemove", "playlistMoveUp", "playlistMoveDown", "playlistRefresh", "back"]
    end if
    setActions(labels, ids, 64, 224, false, 220, 58, -1)
end sub

function playlistSelectedEntry() as dynamic
    if m.playlistEntries.Count() = 0 then return invalid
    index = 0
    if m.focusArea = "rows" and m.rows.content <> invalid
        indices = m.rows.rowItemFocused
        if indices.Count() = 2 then index = indices[0]
    end if
    if index < 0 then index = 0
    if index >= m.playlistEntries.Count() then index = m.playlistEntries.Count() - 1
    return { index: index, entry: m.playlistEntries[index] }
end function

sub submitPlaylistRename(name as string)
    trimmed = name.Trim()
    if trimmed = "" or Len(trimmed) > 100
        m.status.text = "Playlist name must be 1-100 characters."
        return
    end if
    if m.page.kind <> "playlist" then return
    m.busy = true
    m.playlistEpoch++
    m.status.text = "Renaming playlist..."
    sendApi("playlistRename", "POST", "/Playlists/" + urlEscape(m.page.id), {}, { Name: trimmed }, "onApi")
end sub

sub startPlaylistRemoveConfirmation()
    selected = playlistSelectedEntry()
    if selected = invalid then
        m.status.text = "This playlist has no entries to remove."
        return
    end if
    m.playlistConfirm = "remove"
    m.playlistConfirmEntryId = textOrEmpty(selected.entry.PlaylistItemId)
    m.playlistConfirmLabel = truncateText(textOrEmpty(selected.entry.Name), 32)
    m.status.text = "Remove " + m.playlistConfirmLabel + " from this playlist? Choose Confirm Remove or Keep."
    updatePlaylistActions()
end sub

sub cancelPlaylistConfirmation()
    m.playlistConfirm = ""
    m.playlistConfirmEntryId = ""
    updatePlaylistActions()
    restorePlaylistFocus()
    m.status.text = statusHint()
end sub

sub executePlaylistRemove()
    entryId = m.playlistConfirmEntryId
    m.playlistConfirm = ""
    m.playlistConfirmEntryId = ""
    if not validId(entryId) then
        updatePlaylistActions()
        m.status.text = "That entry is no longer in this playlist. Refreshing..."
        refreshPlaylistEntries()
        return
    end if
    selected = playlistSelectedEntry()
    exclude = -1
    nextIndex = 0
    if selected <> invalid
        exclude = selected.index
        nextIndex = selected.index
        if nextIndex >= m.playlistEntries.Count() - 1 and m.playlistEntries.Count() > 1 then nextIndex = m.playlistEntries.Count() - 2
    end if
    if nextIndex < 0 then nextIndex = 0
    m.playlistFocusEntryId = ""
    for i = 0 to m.playlistEntries.Count() - 1
        if i <> exclude and i = nextIndex
            m.playlistFocusEntryId = textOrEmpty(m.playlistEntries[i].PlaylistItemId)
            exit for
        end if
    end for
    m.playlistEpoch++
    m.busy = true
    m.status.text = "Removing " + m.playlistConfirmLabel + "..."
    updatePlaylistActions()
    sendApi("playlistRemove", "DELETE", "/Playlists/" + urlEscape(m.page.id) + "/Items", {
        entryIds: entryId
    }, {}, "onApi")
end sub

sub movePlaylistEntry(delta as integer)
    selected = playlistSelectedEntry()
    if selected = invalid then
        m.status.text = "This playlist has no entries to reorder."
        return
    end if
    newIndex = selected.index + delta
    if newIndex < 0 or newIndex >= m.playlistEntries.Count()
        if delta < 0 then m.status.text = "This entry is already first." else m.status.text = "This entry is already last."
        return
    end if
    entryId = textOrEmpty(selected.entry.PlaylistItemId)
    if not validId(entryId) then
        m.status.text = "That entry is no longer in this playlist. Refreshing..."
        refreshPlaylistEntries()
        return
    end if
    m.playlistFocusEntryId = entryId
    m.playlistFocusNewIndex = newIndex
    m.playlistEpoch++
    m.busy = true
    m.status.text = "Moving entry..."
    sendApi("playlistMove", "POST", "/Playlists/" + urlEscape(m.page.id) + "/Items/" + urlEscape(entryId) + "/Move/" + newIndex.ToStr(), {}, {}, "onApi")
end sub

sub refreshPlaylistEntries()
    if m.page.kind <> "playlist" then return
    m.playlistEpoch++
    m.playlistRefreshing = true
    m.status.text = "Refreshing playlist..."
    fetch("playlistMeta", "/Playlists/" + urlEscape(m.page.id), {})
    fetch("playlistEntries", "/Playlists/" + urlEscape(m.page.id) + "/Items", { userId: m.userId,
        startIndex: "0", limit: "50" })
end sub

sub restorePlaylistFocus()
    if m.playlistFocusEntryId <> "" and m.playlistEntries.Count() > 0
        target = m.playlistFocusNewIndex
        for i = 0 to m.playlistEntries.Count() - 1
            if m.playlistEntries[i].PlaylistItemId = m.playlistFocusEntryId
                target = i
                exit for
            end if
        end for
        if target < 0 then target = 0
        if target >= m.playlistEntries.Count() then target = m.playlistEntries.Count() - 1
        if m.rows.visible and m.rows.content <> invalid
            m.rows.jumpToRowItem = [0, target]
        end if
        m.playlistFocusEntryId = ""
        m.playlistFocusNewIndex = -1
    end if
    if m.focusArea = "actions"
        if m.selected >= m.actionIds.Count() then m.selected = m.actionIds.Count() - 1
        if m.selected < 0 then m.selected = 0
        paintActions()
    else if m.focusArea = "rows" and m.rows.visible
        focusRows()
    end if
end sub

sub showLocalPlaylistPage()
    m.playlistEpoch++
    m.loading.visible = false
    m.heading.text = "Local Playlist"
    m.heading.visible = true
    m.subheading.text = "On this device for " + textOrEmpty(m.profileName) + "."
    m.subheading.visible = true
    m.localPlaylist = loadLocalPlaylist()
    m.localConfirm = ""
    m.localResolved = {}
    m.localBatch = 0
    m.rows.content = invalid
    m.rows.visible = false
    m.empty.visible = false
    if m.localPlaylist = invalid
        setActions(["Create", "Server Playlists", "Back"], ["localCreate", "playlistsServer", "back"], 64, 224, false, 240, 58, -1)
        m.empty.visible = true
        m.emptyTitle.text = "No local playlist"
        m.emptyHint.text = "Create a device-local playlist scoped to this server and profile."
        m.focusArea = "actions"
        m.selected = 0
        m.top.SetFocus(true)
        paintNav()
        paintActions()
        m.status.text = statusHint()
        return
    end if
    m.selected = 0
    updateLocalActions()
    m.focusArea = "actions"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    if m.localPlaylist.entries.Count() = 0
        displayRows(CreateObject("roSGNode", "ContentNode"), "Empty local playlist", "Add titles from any item's Add to Playlist action.")
        m.status.text = statusHint()
        return
    end if
    m.loading.visible = true
    m.loading.translation = [64, 232]
    m.status.text = "Resolving local playlist items..."
    fetch("localItems", "/Users/" + urlEscape(m.userId) + "/Items", { userId: m.userId,
        ids: localItemIdsQuery(0), limit: "50" })
end sub

function localItemIdsQuery(batch as integer) as string
    if m.localPlaylist = invalid then return ""
    start = batch * 50
    ids = ""
    for i = start to start + 49
        if i >= m.localPlaylist.entries.Count() then exit for
        if ids <> "" then ids = ids + ","
        ids = ids + m.localPlaylist.entries[i].itemId
    end for
    return ids
end function

sub finishLocalItems(data as dynamic)
    if m.playlistSource <> "local" or m.localPlaylist = invalid then return
    if m.localResolved = invalid then m.localResolved = {}
    for each item in responseItems(data)
        if type(item) = "roAssociativeArray" and validId(item.Id)
            m.localResolved[textOrEmpty(item.Id)] = item
        end if
    end for
    if m.localBatch = 0 and m.localPlaylist.entries.Count() > 50
        m.localBatch = 1
        fetch("localItems", "/Users/" + urlEscape(m.userId) + "/Items", { userId: m.userId,
            ids: localItemIdsQuery(1), limit: "50" })
        return
    end if
    m.localBatch = 0
    renderLocalRows()
end sub

sub renderLocalRows()
    if m.localPlaylist = invalid then return
    root = CreateObject("roSGNode", "ContentNode")
    row = CreateObject("roSGNode", "ContentNode")
    row.title = "Local Playlist Items"
    for each entry in m.localPlaylist.entries
        resolved = invalid
        if m.localResolved <> invalid then resolved = m.localResolved[entry.itemId]
        cardItem = { Id: entry.itemId, Name: "Unavailable item", Type: "Unavailable",
            PlaylistItemId: entry.entryId, Available: false }
        if type(resolved) = "roAssociativeArray" and validId(resolved.Id)
            cardItem = {
                Id: resolved.Id, Name: textOrEmpty(resolved.Name), Type: textOrEmpty(resolved.Type),
                ProductionYear: resolved.ProductionYear, RunTimeTicks: resolved.RunTimeTicks,
                ImageTags: resolved.ImageTags, SeriesId: resolved.SeriesId,
                SeriesPrimaryImageTag: resolved.SeriesPrimaryImageTag,
                UserData: resolved.UserData, Genres: resolved.Genres,
                PlaylistItemId: entry.entryId, Available: true
            }
        end if
        card = row.CreateChild("ContentNode")
        card.AddField("media", "assocarray", false)
        card.AddField("posterUri", "string", false)
        card.AddField("progress", "integer", false)
        card.AddField("subtitle", "string", false)
        card.media = cardItem
        card.title = cardItem.Name
        if cardItem.Available
            card.subtitle = cardSubtitle(cardItem)
        else
            card.subtitle = "Unavailable on server"
        end if
        card.posterUri = ""
        card.progress = progressPercent(cardItem)
        card.HDPosterUrl = "pkg:/images/placeholder.png"
        artPath = posterPath(cardItem, 300)
        if artPath <> "" then requestArt(artPath, card, "posterUri")
    end for
    if row.GetChildCount() > 0 then root.AppendChild(row)
    displayRows(root, "", "")
    m.rows.translation = [64, 300]
    updateLocalActions()
    restoreLocalFocus()
    unavailable = 0
    for each entry in m.localPlaylist.entries
        if m.localResolved[entry.itemId] = invalid then unavailable++
    end for
    if unavailable > 0
        m.status.text = unavailable.ToStr() + " unavailable local item"
        if unavailable <> 1 then m.status.text = m.status.text + "s"
        m.status.text = m.status.text + ". Remove or refresh."
    else
        m.status.text = statusHint()
    end if
end sub

sub updateLocalActions()
    if m.playlistSource <> "local" then return
    if m.localConfirm = "remove"
        m.selected = 0
        setActions(["Confirm Remove", "Keep"], ["localRemoveConfirm", "localCancelConfirm"], 64, 224, false, 240, 58, -1)
        m.focusArea = "actions"
        m.top.SetFocus(true)
        paintActions()
        return
    end if
    if m.localPlaylist = invalid
        setActions(["Create", "Server Playlists", "Back"], ["localCreate", "playlistsServer", "back"], 64, 224, false, 240, 58, -1)
        return
    end if
    labels = ["Play", "Rename", "Remove", "Move Up", "Move Down", "Refresh", "Server Playlists", "Back"]
    ids = ["localPlay", "localRename", "localRemove", "localMoveUp", "localMoveDown", "localRefresh", "playlistsServer", "back"]
    setActions(labels, ids, 64, 224, false, 200, 58, -1)
end sub

sub createLocalPlaylist(name as string)
    trimmed = name.Trim()
    if trimmed = "" or Len(trimmed) > 100
        m.status.text = "Playlist name must be 1-100 characters."
        return
    end if
    m.localPlaylist = { name: trimmed, scope: localPlaylistScope(), entries: [] }
    persistLocalPlaylist()
    showLocalPlaylistPage()
    m.status.text = "Local playlist created."
end sub

sub addItemToLocalPlaylist(itemId as string)
    if not validId(itemId) then return
    model = loadLocalPlaylist()
    if model = invalid
        model = { name: "My Local Playlist", scope: localPlaylistScope(), entries: [] }
    end if
    if model.entries.Count() >= 100
        m.status.text = "This device's local playlist is full (100 entries)."
        return
    end if
    entryId = newLocalEntryId()
    if not validId(entryId)
        m.status.text = "Could not create a local entry ID."
        return
    end if
    model.entries.Push({ entryId: entryId, itemId: itemId, available: true })
    m.localPlaylist = model
    m.localResolved = {}
    persistLocalPlaylist()
    ignore = goBack()
    m.status.text = "Added to local playlist."
end sub

sub submitLocalRename(name as string)
    trimmed = name.Trim()
    if trimmed = "" or Len(trimmed) > 100
        m.status.text = "Playlist name must be 1-100 characters."
        return
    end if
    if m.localPlaylist = invalid then return
    m.localPlaylist.name = trimmed
    persistLocalPlaylist()
    m.heading.text = trimmed
    updateLocalActions()
    m.status.text = "Local playlist renamed."
end sub

sub playLocalPlaylist()
    if m.localPlaylist = invalid or m.localPlaylist.entries.Count() = 0
        m.status.text = "This local playlist has no items."
        return
    end if
    for each entry in m.localPlaylist.entries
        resolved = invalid
        if m.localResolved <> invalid then resolved = m.localResolved[entry.itemId]
        if type(resolved) = "roAssociativeArray" and validId(resolved.Id)
            openItem(resolved, true)
            return
        end if
    end for
    m.status.text = "No available items in this local playlist."
end sub

sub startLocalRemoveConfirmation()
    selected = localPlaylistSelectedEntry()
    if selected = invalid
        m.status.text = "This local playlist has no entries to remove."
        return
    end if
    m.localConfirm = "remove"
    m.localFocusEntryId = textOrEmpty(selected.entry.entryId)
    m.status.text = "Remove " + truncateText(textOrEmpty(selected.entry.itemId), 32) + " from this device's playlist?"
    updateLocalActions()
end sub

sub cancelLocalConfirmation()
    m.localConfirm = ""
    updateLocalActions()
    restoreLocalFocus()
    m.status.text = statusHint()
end sub

sub executeLocalRemove()
    entryId = m.localFocusEntryId
    m.localConfirm = ""
    m.localFocusEntryId = ""
    if m.localPlaylist <> invalid
        index = localPlaylistEntryIndex(entryId)
        if index >= 0
            m.localPlaylist.entries.Delete(index)
            persistLocalPlaylist()
            m.localResolved = {}
        else
            m.status.text = "That local entry is no longer in this playlist."
        end if
    end if
    showLocalPlaylistPage()
    if index >= 0 then m.status.text = "Removed from local playlist."
end sub

sub moveLocalEntry(delta as integer)
    selected = localPlaylistSelectedEntry()
    if selected = invalid then return
    newIndex = selected.index + delta
    if newIndex < 0 or newIndex >= m.localPlaylist.entries.Count()
        if delta < 0 then m.status.text = "This entry is already first." else m.status.text = "This entry is already last."
        return
    end if
    moved = m.localPlaylist.entries[selected.index]
    remaining = []
    for i = 0 to m.localPlaylist.entries.Count() - 1
        if i <> selected.index then remaining.Push(m.localPlaylist.entries[i])
    end for
    reordered = []
    for i = 0 to remaining.Count()
        if i = newIndex then reordered.Push(moved)
        if i < remaining.Count() then reordered.Push(remaining[i])
    end for
    m.localPlaylist.entries = reordered
    m.localFocusEntryId = moved.entryId
    m.localFocusNewIndex = newIndex
    persistLocalPlaylist()
    showLocalPlaylistPage()
    m.status.text = "Local playlist reordered."
end sub

sub restoreLocalFocus()
    if m.localFocusEntryId <> "" and m.localPlaylist <> invalid
        target = m.localFocusNewIndex
        found = localPlaylistEntryIndex(m.localFocusEntryId)
        if found >= 0 then target = found
        if target < 0 then target = 0
        if target >= m.localPlaylist.entries.Count() then target = m.localPlaylist.entries.Count() - 1
        if target >= 0 and m.rows.visible and m.rows.content <> invalid
            m.rows.jumpToRowItem = [0, target]
        end if
        m.localFocusEntryId = ""
        m.localFocusNewIndex = -1
    end if
    if m.focusArea = "actions"
        if m.selected >= m.actionIds.Count() then m.selected = m.actionIds.Count() - 1
        if m.selected < 0 then m.selected = 0
        paintActions()
    else if m.focusArea = "rows" and m.rows.visible
        focusRows()
    end if
end sub

sub showLiveTvError(title as string, hint as string)
    m.loading.visible = false
    m.channelRows.content = invalid
    m.channelRows.visible = false
    m.guideRows.content = invalid
    m.guideRows.visible = false
    m.empty.visible = true
    m.emptyTitle.text = title
    m.emptyHint.text = hint
    setActions(["Retry", "Back"], ["liveRetry", "back"], 64, 224, false, 240, 60, -1)
    m.focusArea = "nav"
    m.top.SetFocus(true)
    paintNav()
    paintActions()
    m.status.text = hint
end sub

sub updateDetailActions()
    if m.item = invalid then return
    labels = []
    ids = []
    itemType = textOrEmpty(m.item.Type)
    if itemType = "Series" or itemType = "Season"
        labels.Push("Play")
        ids.Push("play")
        if m.episodeOffset > 0
            labels.Push("Previous Episodes")
            ids.Push("prevEpisodes")
        end if
        if m.episodeHasMore
            labels.Push("Next Episodes")
            ids.Push("nextEpisodes")
        end if
        labels.Push("Add to Playlist")
        ids.Push("playlistAddTo")
        if m.cast.Count() > 0
            labels.Push("Cast & Crew")
            ids.Push("people")
        end if
        labels.Push("Back")
        ids.Push("back")
        setActions(labels, ids, 340, 592, false, 0, 56, 0)
        return
    end if
    if itemType = "Book" or itemType = "AudioBook"
        setActions(["Back"], ["back"], 386, 540, false, 0, 54, -1)
        return
    end if
    if itemType <> "Audio" and itemType <> "MusicVideo" and detailResumeTicks() > 0
        labels.Push("Resume")
        ids.Push("resume")
        labels.Push("Start Over")
        ids.Push("play")
    else
        labels.Push("Play")
        ids.Push("play")
    end if
    if itemType <> "Audio" and itemType <> "MusicVideo"
        if itemWatched(m.item)
            labels.Push("Mark Unwatched")
        else
            labels.Push("Mark Watched")
        end if
        ids.Push("watched")
    end if
    if itemType = "Movie"
        if itemFavorite(m.item)
            labels.Push("Unfavorite")
        else
            labels.Push("Favorite")
        end if
        ids.Push("favorite")
    else if itemType = "Episode"
        if m.nextEpisode <> invalid
            labels.Push("Next Episode")
            ids.Push("next")
        else
            labels.Push("More Episodes")
            ids.Push("moreepisodes")
        end if
    end if
    labels.Push("Add to Playlist")
    ids.Push("playlistAddTo")
    if m.cast.Count() > 0
        labels.Push("Cast & Crew")
        ids.Push("people")
    end if
    labels.Push("Back")
    ids.Push("back")
    setActions(labels, ids, 386, 568, false, 0, 54, 0)
end sub

function posterPath(item as object, width as integer) as string
    if type(item) <> "roAssociativeArray" then return ""
    if m.artSaver then width = Int(width / 2)
    quality = "90"
    if m.artSaver then quality = "70"
    if type(item.ImageTags) = "roAssociativeArray"
        if textOrEmpty(item.ImageTags.Primary) <> "" then return "/Items/" + urlEscape(item.Id) + "/Images/Primary?maxWidth=" + width.ToStr() + "&quality=" + quality + "&tag=" + urlEscape(textOrEmpty(item.ImageTags.Primary))
    end if
    if validId(item.SeriesId) and textOrEmpty(item.SeriesPrimaryImageTag) <> ""
        return "/Items/" + urlEscape(item.SeriesId) + "/Images/Primary?maxWidth=" + width.ToStr() + "&quality=" + quality + "&tag=" + urlEscape(textOrEmpty(item.SeriesPrimaryImageTag))
    end if
    return ""
end function

function backdropPath(item as object, width as integer) as string
    if type(item) <> "roAssociativeArray" then return ""
    if m.artSaver then width = Int(width / 2)
    quality = "85"
    if m.artSaver then quality = "70"
    if type(item.BackdropImageTags) = "roArray"
        if item.BackdropImageTags.Count() > 0 and validId(item.Id)
            return "/Items/" + urlEscape(item.Id) + "/Images/Backdrop/0?maxWidth=" + width.ToStr() + "&quality=" + quality + "&tag=" + urlEscape(textOrEmpty(item.BackdropImageTags[0]))
        end if
    end if
    if validId(item.SeriesId)
        return "/Items/" + urlEscape(item.SeriesId) + "/Images/Backdrop/0?maxWidth=" + width.ToStr() + "&quality=" + quality
    end if
    return ""
end function

function logoPath(item as object, width as integer) as string
    if type(item) <> "roAssociativeArray" then return ""
    if type(item.ImageTags) = "roAssociativeArray"
        tag = textOrEmpty(item.ImageTags.Logo)
        if tag <> "" and validId(item.Id)
            return "/Items/" + urlEscape(item.Id) + "/Images/Logo?maxWidth=" + width.ToStr() + "&quality=90&tag=" + urlEscape(tag)
        end if
    end if
    if validId(item.ParentLogoItemId) and textOrEmpty(item.ParentLogoImageTag) <> ""
        return "/Items/" + urlEscape(item.ParentLogoItemId) + "/Images/Logo?maxWidth=" + width.ToStr() + "&quality=90&tag=" + urlEscape(textOrEmpty(item.ParentLogoImageTag))
    end if
    return ""
end function

function cardSubtitle(item as object) as string
    t = textOrEmpty(item.Type)
    if t = "Episode"
        name = textOrEmpty(item.SeriesName)
        ep = episodeCode(item)
        if name <> "" and ep <> "" then return name + "  /  " + ep
        if name <> "" then return name
        return ep
    else if t = "Series"
        if isNumber(item.ProductionYear) then return Int(item.ProductionYear).ToStr()
        return "Series"
    else if t = "Movie"
        if isNumber(item.ProductionYear) then return Int(item.ProductionYear).ToStr()
        if textOrEmpty(item.OfficialRating) <> "" then return item.OfficialRating
        return "Movie"
    else if t = "Season"
        if isNumber(item.IndexNumber) then return "Season " + Int(item.IndexNumber).ToStr()
        return "Season"
    else if t = "Audio" or t = "MusicAlbum" or t = "MusicArtist" or t = "Artist"
        parts = []
        artist = creatorLine(item)
        if artist <> "" then parts.Push(artist)
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
        if isNumber(item.UserDataRating) then parts.Push(Int(item.UserDataRating).ToStr())
        return joinParts(parts, "  /  ")
    else if t = "Book" or t = "AudioBook"
        parts = []
        author = creatorLine(item)
        if author <> "" then parts.Push(author)
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
        return joinParts(parts, "  /  ")
    else if t = "Recording"
        parts = []
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
        runtime = formatRuntime(item.RunTimeTicks)
        if runtime <> "" then parts.Push(runtime)
        if parts.Count() > 0 then return joinParts(parts, "  /  ")
        return "Recording"
    else if t = "Playlist"
        return playlistSubtitle(item)
    else if t = "Photo"
        if isNumber(item.ProductionYear) then return Int(item.ProductionYear).ToStr()
        return "Photo"
    else if t = "CollectionFolder" or t = "Folder" or t = "UserView" or t = "PhotoAlbum"
        ct = textOrEmpty(item.CollectionType)
        label = "Library"
        if ct = "movies" then label = "Movies"
        if ct = "tvshows" then label = "Series"
        if ct = "music" then label = "Music"
        if ct = "photos" then label = "Photos"
        if ct = "books" then label = "Books"
        if ct = "boxsets" then label = "Collections"
        if ct = "playlists" then label = "Playlists"
        if t = "PhotoAlbum" then label = "Photo Album"
        if LCase(label) = LCase(textOrEmpty(item.Name)) then label = "Library"
        return label
    end if
    return textOrEmpty(item.Type)
end function

function creatorLine(item as object) as string
    if type(item.Artists) = "roArray" and item.Artists.Count() > 0
        return joinParts(item.Artists, ", ")
    end if
    if textOrEmpty(item.AlbumArtist) <> "" then return item.AlbumArtist
    if type(item.People) = "roArray"
        names = []
        for each person in item.People
            if type(person) = "roAssociativeArray" and LCase(textOrEmpty(person.Role)) = "author"
                if textOrEmpty(person.Name) <> "" then names.Push(person.Name)
            end if
        end for
        if names.Count() > 0 then return joinParts(names, ", ")
    end if
    return ""
end function

function episodeCode(item as object) as string
    hasSeason = isNumber(item.ParentIndexNumber) and item.ParentIndexNumber > 0
    hasEpisode = isNumber(item.IndexNumber) and item.IndexNumber > 0
    if hasSeason and hasEpisode then return "S" + Int(item.ParentIndexNumber).ToStr() + " E" + Int(item.IndexNumber).ToStr()
    if hasEpisode then return "E" + Int(item.IndexNumber).ToStr()
    if hasSeason then return "S" + Int(item.ParentIndexNumber).ToStr()
    return ""
end function

function itemMetaLine(item as object) as string
    if type(item) <> "roAssociativeArray" then return ""
    parts = []
    t = textOrEmpty(item.Type)
    if t = "Episode"
        if textOrEmpty(item.SeriesName) <> "" then parts.Push(item.SeriesName)
        ep = episodeCode(item)
        if ep <> "" then parts.Push(ep)
    else
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
        if textOrEmpty(item.OfficialRating) <> "" then parts.Push(item.OfficialRating)
    end if
    rt = formatRuntime(item.RunTimeTicks)
    if rt <> "" then parts.Push(rt)
    genres = genreList(item, 3)
    if genres <> "" then parts.Push(genres)
    return joinParts(parts, "  " + Chr(183) + "  ")
end function

function detailMetaLine(item as object) as string
    if type(item) <> "roAssociativeArray" then return ""
    parts = []
    t = textOrEmpty(item.Type)
    if t = "Episode"
        if textOrEmpty(item.SeriesName) <> "" then parts.Push(item.SeriesName)
        ep = episodeCode(item)
        if ep <> "" then parts.Push(ep)
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
    else if t = "Book" or t = "AudioBook" or t = "Audio" or t = "MusicVideo"
        creator = creatorLine(item)
        if creator <> "" then parts.Push(creator)
        if t = "Audio" and textOrEmpty(item.Album) <> "" then parts.Push(item.Album)
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
    else
        if isNumber(item.ProductionYear) then parts.Push(Int(item.ProductionYear).ToStr())
        if textOrEmpty(item.OfficialRating) <> "" then parts.Push(item.OfficialRating)
    end if
    rt = formatRuntime(item.RunTimeTicks)
    if rt <> "" then parts.Push(rt)
    genres = genreList(item, 4)
    if genres <> "" then parts.Push(genres)
    return joinParts(parts, "  " + Chr(183) + "  ")
end function

function genreList(item as object, limit as integer) as string
    if type(item.Genres) <> "roArray" then return ""
    genres = []
    for each genre in item.Genres
        if GetInterface(genre, "ifString") <> invalid
            if genre <> ""
                genres.Push(genre)
                if genres.Count() >= limit then exit for
            end if
        end if
    end for
    return joinParts(genres, ", ")
end function

function joinParts(parts as object, separator as string) as string
    result = ""
    for each part in parts
        if part <> ""
            if result <> "" then result = result + separator
            result = result + part
        end if
    end for
    return result
end function

function formatRuntime(ticks as dynamic) as string
    if not isNumber(ticks) then return ""
    if ticks <= 0 then return ""
    totalMinutes = Int((ticks / 10000000.0#) / 60.0)
    if totalMinutes < 1 then return ""
    hours = Int(totalMinutes / 60)
    minutes = totalMinutes - hours * 60
    if hours > 0 then return hours.ToStr() + "h " + minutes.ToStr() + "m"
    return minutes.ToStr() + "m"
end function

function truncateText(value as string, maxLength as integer) as string
    if maxLength < 4 then return value
    if Len(value) <= maxLength then return value
    return Left(value, maxLength - 3) + "..."
end function

function progressPercent(item as object) as integer
    if type(item) <> "roAssociativeArray" then return 0
    if itemWatched(item) then return 0
    ticks = itemTicks(item)
    if ticks <= 0 then return 0
    if not isNumber(item.RunTimeTicks) then return 0
    if item.RunTimeTicks <= 0 then return 0
    ticksSeconds = ticks / 10000000.0#
    runtimeSeconds = item.RunTimeTicks / 10000000.0#
    if runtimeSeconds <= 0 then return 0
    pct = Int((ticksSeconds / runtimeSeconds) * 100.0)
    if pct < 1 then pct = 1
    if pct > 99 then pct = 99
    return pct
end function

sub paintHero()
    if m.featuredList.Count() = 0 then return
    if m.heroIndex < 0 or m.heroIndex >= m.featuredList.Count() then m.heroIndex = 0
    item = m.featuredList[m.heroIndex]
    m.featured = item
    logo = logoPath(item, 460)
    if logo <> ""
        m.heroLogoPath = logo
        m.heroLogo.visible = true
        m.heroLogo.uri = ""
        m.heroTitle.translation = [64, 196]
        m.heroMeta.translation = [66, 282]
        m.heroCopy.translation = [66, 326]
        m.heroCopy.height = 68
        requestArt(logo, m.heroLogo, "uri", "heroLogo")
    else
        m.heroLogoPath = ""
        m.heroLogo.visible = false
        m.heroLogo.uri = ""
        m.heroTitle.translation = [64, 186]
        m.heroMeta.translation = [66, 274]
        m.heroCopy.translation = [66, 318]
        m.heroCopy.height = 72
    end if
    if m.heroProgressFill <> invalid and m.featuredList.Count() > 0
        barW = Int(1824 * (m.heroIndex + 1) / m.featuredList.Count())
        if barW < 120 then barW = 120
        m.heroProgressFill.width = barW
    end if
    m.heroTitle.text = textOrEmpty(item.Name)
    m.heroMeta.text = itemMetaLine(item)
    m.heroCopy.text = truncateText(textOrEmpty(item.Overview), 190)
    m.heroBackdrop.uri = "pkg:/images/hero-placeholder.png"
    backdrop = backdropPath(item, 1600)
    if backdrop <> ""
        m.heroArtPath = backdrop
        requestArt(backdrop, m.heroBackdrop, "uri", "heroBackdrop")
    else
        m.heroArtPath = ""
    end if
    paintHeroDots()
    paintHeroButtons()
end sub

sub paintHeroDots()
    if m.heroDots = invalid then return
    count = m.featuredList.Count()
    existing = m.heroDots.GetChildCount()
    if count <= 1 then count = 0
    if existing > count then m.heroDots.RemoveChildrenIndex(existing - count, count)
    if count = 0 then return
    ' One 32px marker plus an 8px dot and a 10px gap for each other title.
    total = 32 + (count - 1) * 18
    x = Int((1824 - total) / 2)
    for i = 0 to count - 1
        if i < existing
            dot = m.heroDots.GetChild(i)
        else
            dot = m.heroDots.CreateChild("Poster")
            dot.height = 8
            dot.loadHeight = 8
            dot.loadDisplayMode = "scaleToFill"
        end if
        dot.translation = [x, 1]
        if i = m.heroIndex
            if dot.width <> 32
                dot.width = 32
                dot.loadWidth = 32
                dot.uri = "pkg:/images/dot-active.png"
            end if
            x = x + 42
        else
            if dot.width <> 8
                dot.width = 8
                dot.loadWidth = 8
                dot.uri = "pkg:/images/dot-inactive.png"
            end if
            x = x + 18
        end if
    end for
end sub

sub onHeroTimer()
    if m.page.kind <> "home" then return
    if not m.hero.visible or m.video.visible then return
    if m.top.dialog <> invalid then return
    if m.focusArea = "hero" then return
    if m.featuredList.Count() <= 1 then return
    m.heroIndex = m.heroIndex + 1
    if m.heroIndex >= m.featuredList.Count() then m.heroIndex = 0
    paintHero()
end sub

function artAllowed(kind as string, key as string) as boolean
    if kind = "photo" and key <> m.photoArtPath then return false
    if kind = "heroBackdrop" and key <> m.heroArtPath then return false
    if kind = "heroLogo" and key <> m.heroLogoPath then return false
    return true
end function

sub requestArt(path as string, target as object, field as string, kind = "" as string)
    if path = "" or target = invalid then return
    cached = m.artCache[path]
    if cached <> invalid
        if artAllowed(kind, path) then applyArt(target, field, cached)
        return
    end if
    pending = m.artPending[path]
    if pending = invalid
        pending = []
        m.artPending[path] = pending
        m.artQueue.Push(path)
    end if
    pending.Push({ nodeRef: target, field: field, kind: kind })
    startArtworkRequests()
end sub

sub startArtworkRequests()
    while m.imageTasks.Count() < 4 and m.artQueue.Count() > 0
        path = m.artQueue.Shift()
        m.imageId++
        key = "art-" + m.imageId.ToStr()
        task = CreateObject("roSGNode", "ImageTask")
        task.id = key
        m.imageTasks[key] = task
        task.ObserveField("response", "onArt")
        task.request = { key: path, server: m.server, path: path, authorization: authHeader(), epoch: m.epoch }
        task.control = "RUN"
    end while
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
    startArtworkRequests()
    if result = invalid then return
    key = result.key
    pending = invalid
    if result.epoch = m.epoch
        pending = m.artPending[key]
        m.artPending.Delete(key)
    end if
    ok = result.ok and textOrEmpty(result.uri) <> "" and result.epoch = m.epoch
    if ok
        cacheArtwork(key, result.uri, result.size)
        if pending <> invalid
            for each target in pending
                if target.nodeRef <> invalid
                    if artAllowed(target.kind, key) then applyArt(target.nodeRef, target.field, result.uri)
                end if
            end for
        end if
    else
        if textOrEmpty(result.uri) <> ""
            files = CreateObject("roFileSystem")
            if files.Exists(result.uri) then files.Delete(result.uri)
        end if
        if pending <> invalid
            for each target in pending
                if target.nodeRef <> invalid and target.kind = "heroLogo" and key = m.heroLogoPath
                    target.nodeRef.visible = false
                end if
            end for
        end if
    end if
end sub

sub cacheArtwork(key as string, uri as string, size as integer)
    m.artCache[key] = uri
    m.artOrder.Push({ key: key, size: size })
    m.artBytes += size
end sub

' Trim oldest files only after detaching the page. RowList can reload an
' offscreen poster from its temporary URI until its content is released.
sub trimArtworkCache()
    maxFiles = 96
    maxBytes = 12 * 1024 * 1024
    if m.artOrder.Count() <= maxFiles and m.artBytes <= maxBytes then return
    files = CreateObject("roFileSystem")
    retained = []
    for each entry in m.artOrder
        if m.artCache.Count() > maxFiles or m.artBytes > maxBytes
            uri = m.artCache[entry.key]
            if files.Delete(uri) or not files.Exists(uri)
                m.artCache.Delete(entry.key)
                m.artBytes -= entry.size
            else
                ' Keep the URI for another cleanup attempt at navigation or sign-out.
                retained.Push(entry)
            end if
        else
            retained.Push(entry)
        end if
    end for
    m.artOrder = retained
end sub

sub clearArtworkCache()
    files = CreateObject("roFileSystem")
    for each path in m.artCache
        files.Delete(m.artCache[path])
    end for
    m.artCache = {}
    m.artOrder = []
    m.artBytes = 0
end sub

function textOrEmpty(value as dynamic) as string
    if GetInterface(value, "ifString") <> invalid then return value
    return ""
end function

function isNumber(value as dynamic) as boolean
    t = type(value)
    return t = "Integer" or t = "LongInteger" or t = "Float" or t = "Double" or t = "roInteger" or t = "roLongInteger" or t = "roFloat" or t = "roDouble" or t = "Int" or t = "Long" or t = "roInt" or t = "roLong"
end function

function itemTicks(item as object) as longinteger
    if type(item) = "roAssociativeArray"
        if type(item.UserData) = "roAssociativeArray"
            if item.UserData.PlaybackPositionTicks <> invalid then return item.UserData.PlaybackPositionTicks
        end if
    end if
    return 0&
end function

function itemWatched(item as object) as boolean
    if type(item) = "roAssociativeArray"
        if type(item.UserData) = "roAssociativeArray" then return item.UserData.Played = true
    end if
    return false
end function

function itemFavorite(item as object) as boolean
    if type(item) = "roAssociativeArray"
        if type(item.UserData) = "roAssociativeArray" then return item.UserData.IsFavorite = true
    end if
    return false
end function

sub fetch(tag as string, path as string, query as object)
    sendApi(tag, "GET", path, query, {}, "onApi")
end sub

sub sendApi(tag as string, method as string, path as string, query as object, body as object, callback as string)
    enqueueTask({ tag: tag, method: method, path: path, query: query, body: body, server: m.server, authorization: authHeader(), epoch: m.epoch, dvrEpoch: m.dvrEpoch, playlistEpoch: m.playlistEpoch, searchEpoch: m.searchEpoch }, callback)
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
    if result = invalid then return
    if result.tag = "liveStream"
        handleLiveStreamResult(result)
        return
    end if
    if result.epoch <> m.epoch then return
    tag = result.tag
    if tag = "searchCategory" or (tag = "listing" and (m.page.kind = "search" or m.page.kind = "searchCategory"))
        if result.searchEpoch <> m.searchEpoch then return
    end if
    if tag = "playlistList" or tag = "playlistMeta" or tag = "playlistEntries"
        if result.playlistEpoch <> m.playlistEpoch or m.playlistSource = "local" then return
    end if
    if handleAccountResult(result) then return
    if result.code = 401
        forgetSession()
        showAccount()
        m.authStatus.text = "Session expired. Sign in again."
        return
    end if
    if tag = "liveProbe"
        if result.code >= 200 and result.code < 300
            m.liveTvAvailable = true
        else
            m.liveTvAvailable = false
        end if
        paintNav()
        return
    end if
    if tag = "liveChannels"
        m.busy = false
        if result.code >= 200 and result.code < 300
            finishLiveChannels(result.data)
        else
            showLiveTvError("Can't load Live TV", failureMessage(result.code) + " Choose Retry or Back.")
        end if
        return
    end if
    if tag = "liveGuide"
        if result.code >= 200 and result.code < 300
            finishLiveGuide(result.data)
        else
            m.guideRows.visible = false
            m.status.text = "Guide data is unavailable for these channels."
        end if
        return
    end if
    if tag = "liveClose" then return
    if tag = "dvrProbe"
        if result.code >= 200 and result.code < 300
            m.dvrPermission = true
        else
            m.dvrPermission = false
        end if
        if m.page.kind = "livetv" then paintLiveTabs()
        return
    end if
    if Left(tag, 3) = "dvr"
        m.busy = false
        if result.dvrEpoch <> m.dvrEpoch or m.page.kind <> "livetv" then return
        if result.code = 403
            m.dvrPermission = false
            paintLiveTabs()
            if tag = "dvrRecordings" or tag = "dvrTimers"
                showLiveTvDvrDenied()
            else
                m.status.text = "DVR permission denied by Jellyfin."
            end if
            return
        end if
        if tag = "dvrDefaults"
            if result.code >= 200 and result.code < 300 and type(result.data) = "roAssociativeArray"
                m.defaultTimer = result.data
                if m.confirmProgramId <> ""
                    m.busy = true
                    sendApi("dvrRecord", "POST", "/LiveTv/Timers", {}, m.defaultTimer, "onApi")
                end if
            else
                m.status.text = "Could not read server timer defaults."
            end if
            return
        end if
        if result.code >= 200 and result.code < 300
            if tag = "dvrRecord" then m.status.text = "Recording scheduled."
            if tag = "dvrCancel" then m.status.text = "Scheduled timer canceled."
            if tag = "dvrRecordings" then finishDvrRecordings(result.data)
            if tag = "dvrTimers" then finishDvrTimers(result.data)
            if tag = "dvrRecord" or tag = "dvrCancel" then showLiveSection(m.liveSection)
        else
            m.status.text = failureMessage(result.code)
        end if
        return
    end if
    if Left(tag, 4) = "dash"
        if result.epoch = m.epoch and m.page.kind = "dashboard" then onDashResult(tag, result)
        return
    end if
    if tag = "devices"
        m.busy = false
        if result.code >= 200 and result.code < 300
            finishDevices(result.data)
        else
            showDevicesError("Can't load devices", failureMessage(result.code) + " Choose Retry or Back.")
        end if
        return
    end if
    if tag = "playOn"
        m.busy = false
        if result.code >= 200 and result.code < 300
            m.status.text = "Play On sent."
        else if result.code = 403
            m.status.text = "This device refused the remote command."
        else
            m.status.text = "Could not send Play On. " + failureMessage(result.code)
        end if
        return
    end if
    if tag = "resume" or tag = "nextUp" or tag = "latest"
        finishHome(result)
        return
    end if
    m.busy = false
    if result.code < 200 or result.code >= 300
        if tag = "detail"
            showDetailError("Title unavailable.", failureMessage(result.code) + " Press Back to return.")
        else if tag = "personItems"
            showPersonError("Related titles unavailable.", failureMessage(result.code) + " Choose Retry or Back.")
        else if tag = "searchCategory"
            showSearchCategoryError(failureMessage(result.code))
            return
        else if tag = "localItems"
            m.status.text = "Could not resolve local playlist items. " + failureMessage(result.code)
            renderLocalRows()
            return
        else if tag = "playlistList" or tag = "playlistMeta" or tag = "playlistEntries"
            showPlaylistsError("Playlists unavailable.", failureMessage(result.code) + " Choose Retry or Back.")
        else if tag = "playlistCreate" or tag = "playlistAdd"
            if result.code = 403 then
                m.status.text = "Jellyfin denied this playlist action."
            else if result.code = 404 then
                m.status.text = "This playlist no longer exists on the server."
            else
                m.status.text = failureMessage(result.code)
            end if
            return
        else if tag = "playlistRename"
            if result.code = 403 then
                m.playlistCanEdit = false
                updatePlaylistActions()
                m.status.text = "Jellyfin denied renaming this playlist."
            else if result.code = 404 then
                m.status.text = "This playlist no longer exists on the server."
                ignore = goBack()
            else
                m.status.text = failureMessage(result.code)
            end if
            return
        else if tag = "playlistRemove" or tag = "playlistMove"
            if result.code = 403 then
                m.playlistCanEdit = false
                if m.playlistConfirm = "remove" then m.playlistConfirm = ""
                updatePlaylistActions()
                m.status.text = "Jellyfin denied editing this playlist."
                restorePlaylistFocus()
            else if result.code = 404 then
                m.status.text = "That entry is no longer in this playlist. Refreshing..."
                updatePlaylistActions()
                refreshPlaylistEntries()
            else
                m.status.text = failureMessage(result.code)
                updatePlaylistActions()
                restorePlaylistFocus()
            end if
            return
        else if tag = "listing"
            failRoot = CreateObject("roSGNode", "ContentNode")
            displayRows(failRoot, "Can't load this page", failureMessage(result.code) + " Press Back or choose another destination.")
        end if
        m.status.text = failureMessage(result.code)
        return
    end if
    if tag = "listing"
        finishListing(result.data)
    else if tag = "detail"
        showDetail(result.data)
    else if tag = "watched" or tag = "favorite"
        if tag = "watched" then m.page.stopTicks = invalid
        fetch("detail", "/Items/" + urlEscape(m.item.Id), { userId: m.userId, fields: "Overview,Genres,People" })
    else if tag = "seasons"
        finishSeasons(result.data)
    else if tag = "episodes"
        finishEpisodes(result.data)
    else if tag = "episodeContext"
        m.nextEpisode = findNextEpisode(responseItems(result.data))
        updateDetailActions()
    else if tag = "similar"
        finishSimilar(result.data)
    else if tag = "personItems"
        finishPersonItems(result.data)
    else if tag = "searchCategory"
        finishSearchCategory(result.data)
    else if tag = "localItems"
        finishLocalItems(result.data)
    else if tag = "playlistList"
        finishPlaylistList(result.data)
    else if tag = "playlistMeta"
        finishPlaylistMeta(result.data)
    else if tag = "playlistEntries"
        finishPlaylistEntries(result.data)
    else if tag = "playlistCreate"
        m.playlistSeedIds = []
        if m.playlistReturnItem <> invalid
            ignore = goBack()
            m.status.text = "Added to new playlist."
        else
            newId = ""
            if type(result.data) = "roAssociativeArray" then newId = textOrEmpty(result.data.Id)
            if validId(newId)
                m.playlistsBookmark = { source: "rows", row: "Server Playlists", itemId: newId }
            end if
            showPage({ kind: "playlists", title: "Playlists", activeNav: "playlists" })
            m.status.text = "Playlist created."
        end if
    else if tag = "playlistAdd"
        ignore = goBack()
        m.status.text = "Added to playlist."
    else if tag = "playlistRename"
        newName = ""
        if type(result.data) = "roAssociativeArray" then newName = textOrEmpty(result.data.Name)
        if newName <> "" then
            m.page.title = newName
            m.heading.text = newName
        end if
        updatePlaylistActions()
        restorePlaylistFocus()
        m.status.text = "Playlist renamed."
    else if tag = "playlistRemove" or tag = "playlistMove"
        m.status.text = "Refreshing playlist..."
        refreshPlaylistEntries()
    else if tag = "playback"
        m.busy = false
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
