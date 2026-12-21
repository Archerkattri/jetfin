sub init()
    m.border = m.top.FindNode("border")
    m.art = m.top.FindNode("art")
    m.name = m.top.FindNode("name")
    m.item = invalid
end sub

sub onContent()
    if m.item <> invalid
        m.item.UnobserveField("posterUri")
        m.item = invalid
    end if
    item = m.top.itemContent
    if item = invalid then return
    m.item = item
    m.name.text = item.title
    m.art.uri = item.HDPosterUrl
    if item.HasField("posterUri")
        if item.posterUri <> "" then m.art.uri = item.posterUri
        item.ObserveField("posterUri", "onPoster")
    end if
end sub

sub onPoster()
    if m.item = invalid then return
    if m.item.HasField("posterUri")
        if m.item.posterUri <> "" then m.art.uri = m.item.posterUri
    end if
end sub

sub onFocus()
    m.border.color = "0x24242BFF"
    if m.top.itemHasFocus then m.border.color = "0xFF5A42FF"
end sub
