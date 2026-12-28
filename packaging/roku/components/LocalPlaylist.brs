' Device-local playlist storage, scoped to the signed-in server and user.
' The registry record holds only a name and ordered entry/item GUIDs: no tokens,
' passwords, URLs, credentials or media bytes are ever written.

function localPlaylistScope() as string
    if m.server = "" or m.userId = "" then return ""
    digest = CreateObject("roEVPDigest")
    if digest = invalid then return ""
    digest.Setup("sha256")
    bytes = CreateObject("roByteArray")
    bytes.FromAsciiString(LCase(m.server) + "|" + m.userId)
    hash = digest.Process(bytes)
    if hash = invalid or Len(hash) < 16 then return ""
    return Left(hash, 16)
end function

function localPlaylistSection() as object
    if m.localPlaylistSectionRef = invalid
        m.localPlaylistSectionRef = CreateObject("roRegistrySection", "JetfinLocalPlaylist")
    end if
    return m.localPlaylistSectionRef
end function

function localPlaylistKey() as string
    return "v1_" + localPlaylistScope()
end function

function loadLocalPlaylist() as dynamic
    scope = localPlaylistScope()
    if scope = "" then return invalid
    raw = localPlaylistSection().Read(localPlaylistKey())
    if raw = "" or Len(raw) > 16384 then return invalid
    parsed = ParseJson(raw)
    if type(parsed) <> "roAssociativeArray" then return invalid
    if parsed.v <> 1 and textOrEmpty(parsed.v) <> "1" then return invalid
    if textOrEmpty(parsed.scope) <> scope then return invalid
    name = textOrEmpty(parsed.name)
    if name = "" or Len(name) > 100 then return invalid
    entries = []
    seen = {}
    if type(parsed.entries) = "roArray"
        for each item in parsed.entries
            if type(item) = "roAssociativeArray"
                entryId = textOrEmpty(item.e)
                itemId = textOrEmpty(item.i)
                if validId(entryId) and validId(itemId) and seen[entryId] <> true
                    seen[entryId] = true
                    entries.Push({ entryId: entryId, itemId: itemId, available: true })
                    if entries.Count() >= 100 then exit for
                end if
            end if
        end for
    end if
    return { name: name, scope: scope, entries: entries }
end function

function saveLocalPlaylist(model as dynamic) as boolean
    if model = invalid then return false
    scope = localPlaylistScope()
    if scope = "" or textOrEmpty(model.scope) <> scope then return false
    if textOrEmpty(model.name) = "" or Len(model.name) > 100 then return false
    if model.entries.Count() > 100 then return false
    rawEntries = []
    for each entry in model.entries
        rawEntries.Push({ e: entry.entryId, i: entry.itemId })
    end for
    payload = FormatJson({ v: 1, scope: scope, name: model.name, entries: rawEntries })
    if payload = invalid or Len(payload) > 16384 then return false
    section = localPlaylistSection()
    if not section.Write(localPlaylistKey(), payload) then return false
    return section.Flush()
end function

function newLocalEntryId() as string
    device = CreateObject("roDeviceInfo")
    if device = invalid then return ""
    return device.GetRandomUUID()
end function

function localPlaylistEntryIndex(entryId as string) as integer
    if m.localPlaylist = invalid then return -1
    for i = 0 to m.localPlaylist.entries.Count() - 1
        if m.localPlaylist.entries[i].entryId = entryId then return i
    end for
    return -1
end function

function localPlaylistSelectedEntry() as dynamic
    if m.localPlaylist = invalid then return invalid
    index = 0
    if m.focusArea = "rows" and m.rows.content <> invalid
        indices = m.rows.rowItemFocused
        if indices.Count() = 2 then index = indices[0]
    end if
    if index < 0 then index = 0
    if index >= m.localPlaylist.entries.Count() then index = m.localPlaylist.entries.Count() - 1
    if index < 0 then return invalid
    return { index: index, entry: m.localPlaylist.entries[index] }
end function

sub persistLocalPlaylist()
    if m.localPlaylist = invalid then return
    if not saveLocalPlaylist(m.localPlaylist)
        m.status.text = "Could not save the local playlist on this device."
    end if
end sub
