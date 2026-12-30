sub init()
    m.ring = m.top.FindNode("focusRing")
    m.backplate = m.top.FindNode("backplate")
    m.art = m.top.FindNode("art")
    m.name = m.top.FindNode("name")
    m.subtitle = m.top.FindNode("subtitle")
    m.item = invalid
end sub

sub onContent()
    if m.item <> invalid
        m.item.UnobserveField("posterUri")
        m.item = invalid
    end if
    item = m.top.itemContent
    if item = invalid
        m.art.uri = "pkg:/images/hero-placeholder.png"
        m.name.text = ""
        m.subtitle.visible = false
        paintFocus()
        return
    end if
    m.item = item
    m.name.text = contentText(item, "title", "")
    m.subtitle.text = contentText(item, "subtitle", "")
    m.subtitle.visible = m.subtitle.text <> ""
    m.art.uri = "pkg:/images/hero-placeholder.png"
    if item.HasField("posterUri")
        if item.posterUri <> "" then m.art.uri = item.posterUri
        item.ObserveField("posterUri", "onPoster")
    end if
    paintFocus()
end sub

function contentText(item as object, field as string, fallback as string) as string
    if item.HasField(field)
        value = item.GetField(field)
        if GetInterface(value, "ifString") <> invalid then return value
    end if
    return fallback
end function

sub onPoster()
    if m.item = invalid then return
    if m.item.HasField("posterUri")
        if m.item.posterUri <> "" then m.art.uri = m.item.posterUri
    end if
end sub

sub onFocus()
    paintFocus()
end sub

sub paintFocus()
    focused = m.top.itemHasFocus = true
    m.ring.visible = focused
    if focused
        m.name.color = uiColor("white")
        m.backplate.color = "0x1B1B24FF"
    else
        m.name.color = "0xE8E5EEFF"
        m.backplate.color = "0x15151BFF"
    end if
end sub
