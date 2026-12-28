param(
    [switch]$RefreshUI,
    [switch]$Benchmarks,
    [int]$Width = 1920,
    [int]$Fps = 30,
    [double[]]$Still
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$work = Join-Path $root '.local/jetfin-film'
$oldPath = $env:PYTHONPATH
$oldFilm = $env:JETFIN_FILM
$oldScenes = $env:JETFIN_SCENES
function Invoke-FilmCommand {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with $LASTEXITCODE" }
}
Push-Location $root
try {
    if ($Benchmarks -and $Still) { throw 'Render benchmark clips separately from stills.' }
    if ($Width -lt 320 -or $Width % 32 -ne 0 -or $Fps -lt 1) { throw 'Choose a width divisible by 32 and a positive frame rate.' }
    $env:PYTHONPATH = "$work/lib$([IO.Path]::PathSeparator)$oldPath"
    if ($RefreshUI) {
        $env:JETFIN_FILM = $work
        $env:JETFIN_SCENES = $null
        Invoke-FilmCommand python @("$PSScriptRoot/landscape.py")
        Invoke-FilmCommand cargo @('test','--locked','-p','jellyfin-egui-client','--lib','export_film_layers','--','--ignored')
        Invoke-FilmCommand cargo @('test','--locked','-p','egui-gl-host-proof','--bin','jellyfin-kattri','export_player_layers','--','--ignored')
    }
    $options = @("$PSScriptRoot/film.py",'--width',"$Width",'--fps',"$Fps")
    if ($Still) {
        $options += '--still'
        foreach ($time in $Still) { $options += $time.ToString([cultureinfo]::InvariantCulture) }
    }
    Invoke-FilmCommand python $options
    if ($Benchmarks) {
        # Skip the transition from Home. Copy the chart frames from the keyframe at 60.5 seconds.
        $video = "$work/jetfin-vs-desktop.mp4"
        $ff = @('-v','error','-y')
        Invoke-FilmCommand ffmpeg ($ff + @('-ss','60.5','-i',"$work/Jetfin.mp4",'-t','15.5','-frames:v',([string][Math]::Round(15.5 * $Fps)),
            '-map','0:v','-map','0:a','-c:v','copy','-af','afade=in:d=0.2,afade=out:st=15:d=0.5',
            '-c:a','aac','-b:a','224k','-movflags','+faststart',$video))
        # Generate the palette separately to avoid buffering the whole clip.
        $scale = 'fps=10,scale=800:-1:flags=bicubic'
        $palette = "$work/chart-palette.png"
        Invoke-FilmCommand ffmpeg ($ff + @('-i',$video,'-vf',"$scale,palettegen",'-frames:v','1','-update','1',$palette))
        Invoke-FilmCommand ffmpeg ($ff + @('-i',$video,'-i',$palette,'-filter_complex',
            "[0:v]$scale[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=4",'-loop','0',"$work/jetfin-vs-desktop.gif"))
    }
} finally {
    $env:PYTHONPATH = $oldPath
    $env:JETFIN_FILM = $oldFilm
    $env:JETFIN_SCENES = $oldScenes
    Pop-Location
}
