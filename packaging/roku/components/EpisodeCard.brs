sub init()
    m.ring = m.top.FindNode("focusRing")
    m.backplate = m.top.FindNode("backplate")
    m.art = m.top.FindNode("art")
    m.code = m.top.FindNode("code")
    m.name = m.top.FindNode("name")
    m.subtitle = m.top.FindNode("subtitle")
    m.track = m.top.FindNode("progressTrack")
    m.fill = m.top.FindNode("progressFill")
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
        m.code.text = ""
        m.name.text = ""
        m.subtitle.visible = false
        m.track.visible = false
        m.fill.visible = false
        return
    end if
    m.item = item
    m.code.text = cardText(item, "code", "")
    m.code.visible = m.code.text <> ""
    m.name.text = cardText(item, "title", "")
    m.subtitle.text = cardText(item, "subtitle", "")
    m.subtitle.visible = m.subtitle.text <> ""
    poster = cardText(item, "HDPosterUrl", "pkg:/images/hero-placeholder.png")
    if poster = "" then poster = "pkg:/images/hero-placeholder.png"
    m.art.uri = poster
    if item.HasField("posterUri")
        if item.posterUri <> "" then m.art.uri = item.posterUri
        item.ObserveField("posterUri", "onPoster")
    end if
    percent = 0
    if item.HasField("progress") then percent = Int(item.progress)
    if percent < 0 then percent = 0
    showProgress = percent > 0 and percent < 100
    m.track.visible = showProgress
    m.fill.visible = showProgress
    if showProgress
        width = Int(192 * percent / 100.0)
        if width < 2 then width = 2
        if width > 192 then width = 192
        m.fill.width = width
    end if
    paintFocus()
end sub

function cardText(item as object, field as string, fallback as string) as string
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
        m.backplate.color = uiColor("raised")
    else
        m.name.color = "0xE8E5EEFF"
        m.backplate.color = "0x15151BFF"
    end if
end sub
