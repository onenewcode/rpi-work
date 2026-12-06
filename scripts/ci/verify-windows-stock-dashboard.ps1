# Run on an interactive Windows desktop with Windows PowerShell and English OCR.
param(
    [Parameter(Mandatory)] [string] $DesktopArchive,
    [Parameter(Mandatory)] [string] $CliArchive
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$runDirectory = Join-Path ([IO.Path]::GetTempPath()) ('workrpi-dashboard-' + [Guid]::NewGuid().ToString('N'))
Write-Host "Dashboard test output: $runDirectory"
Add-Type -AssemblyName System.Drawing, System.Windows.Forms, System.Runtime.WindowsRuntime
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class DesktopInput {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr window, int command);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
}
'@
[void][DesktopInput]::SetProcessDPIAware()
[void][Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
[void][Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
[void][Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$ocr = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (!$ocr) { throw 'Windows OCR engine is unavailable' }
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
} | Select-Object -First 1
function Wait-WinRt($operation, [Type] $type) {
    $task = $asTask.MakeGenericMethod($type).Invoke($null, @($operation))
    $task.GetAwaiter().GetResult()
}
$evidence = Join-Path $runDirectory 'dashboard-evidence'
New-Item -ItemType Directory -Path $evidence | Out-Null
$screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
Write-Host "Display $($screen.Width)x$($screen.Height)"
function Read-Screen($label) {
    if ($null -ne $app) {
        $app.Refresh()
        if ($app.HasExited) { throw "WorkrPi exited with code $($app.ExitCode) before capture $label" }
    }
    $file = Join-Path $evidence "$label.png"
    $bitmap = [Drawing.Bitmap]::new($screen.Width, $screen.Height)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($screen.Left, $screen.Top, 0, 0, $bitmap.Size)
        $bitmap.Save($file, [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $bitmap.Dispose()
    }
    $storage = Wait-WinRt ([Windows.Storage.StorageFile]::GetFileFromPathAsync($file)) ([Windows.Storage.StorageFile])
    $stream = Wait-WinRt ($storage.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
    try {
        $decoder = Wait-WinRt ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
        $decoded = Wait-WinRt ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
        try { Wait-WinRt ($ocr.RecognizeAsync($decoded)) ([Windows.Media.Ocr.OcrResult]) }
        finally { $decoded.Dispose() }
    } finally { $stream.Dispose() }
}
function Click-Screen([int] $x, [int] $y) {
    [void][DesktopInput]::SetCursorPos(($screen.Left + $x), ($screen.Top + $y))
    Start-Sleep -Milliseconds 200
    [DesktopInput]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
    [DesktopInput]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 800
}
function Click-Text($capture, $text) {
    $parts = $text.Split(' ')
    foreach ($line in $capture.Lines) {
        $words = @($line.Words | ForEach-Object { $_ })
        for ($i = 0; ($i + $parts.Count) -le $words.Count; $i++) {
            $last = $i + $parts.Count - 1
            if (($words[$i..$last].Text -join ' ') -ieq $text) {
                $first = $words[$i].BoundingRect
                $end = $words[$last].BoundingRect
                Click-Screen (($first.X + $end.X + $end.Width) / 2) ($first.Y + $first.Height / 2)
                return
            }
        }
    }
    throw "Missing control '$text' in '$($capture.Text)'"
}
function Require-Text($capture, $text) {
    if ($capture.Text -notmatch [Regex]::Escape($text)) { throw "Missing '$text' in '$($capture.Text)'" }
}
$desktopDirectory = Join-Path $runDirectory 'desktop'
$cliDirectory = Join-Path $runDirectory 'cli'
Expand-Archive -LiteralPath $DesktopArchive -DestinationPath $desktopDirectory
Expand-Archive -LiteralPath $CliArchive -DestinationPath $cliDirectory
$desktop = Get-ChildItem -LiteralPath $desktopDirectory -Filter 'WorkrPi.exe' -File -Recurse | Select-Object -First 1
$cli = Get-ChildItem -LiteralPath $cliDirectory -Filter 'rpi-work.exe' -File -Recurse | Select-Object -First 1
if (!$desktop -or !$cli) { throw 'Expected WorkrPi.exe and rpi-work.exe in the supplied archives' }
$version = $desktop.VersionInfo.ProductVersion
if (!$version) { throw 'WorkrPi.exe is missing its product version' }
$env:RPI_WORK_CONFIG_DIR = Join-Path $runDirectory 'isolated-dashboard-config'
$plugin = Join-Path $repoRoot 'examples/work-plugin-token-usage/token-usage-1.0.1.tar'
& $cli.FullName install $plugin --grant-panel desktop.usageNodes --grant-panel desktop.queryUsage
if ($LASTEXITCODE) { throw 'Dashboard installation failed' }
$seen = Join-Path $env:RPI_WORK_CONFIG_DIR 'changelog-seen'
New-Item -ItemType Directory -Path $seen -Force | Out-Null
New-Item -ItemType File -Path (Join-Path $seen $version) | Out-Null
'{"locale":"en-US","color":"light","automaticUpdates":false}' | Set-Content -Path (Join-Path $env:RPI_WORK_CONFIG_DIR 'gpui-settings.json') -Encoding ascii
$env:RUST_BACKTRACE = '1'
$stderr = Join-Path $runDirectory 'workrpi-stderr.log'
$stdout = Join-Path $runDirectory 'workrpi-stdout.log'
$app = Start-Process -FilePath $desktop.FullName -RedirectStandardError $stderr -RedirectStandardOutput $stdout -PassThru
try {
    for ($attempt = 0; $attempt -lt 30 -and !$app.MainWindowHandle; $attempt++) {
        Start-Sleep -Seconds 1
        $app.Refresh()
    }
    if (!$app.MainWindowHandle) { throw 'WorkrPi window never appeared' }
    $windowBounds = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    Start-Sleep -Seconds 3
    $app.Refresh()
    $window = $app.MainWindowHandle
    Write-Host "Move WorkrPi window $window with desktop bounds $windowBounds"
    if (![DesktopInput]::SetWindowPos($window, [IntPtr]::Zero, $windowBounds.Left, $windowBounds.Top, $windowBounds.Width, $windowBounds.Height, 0x0040)) { throw 'Could not resize the workbench window' }
    [void][DesktopInput]::SetForegroundWindow($window)
    Start-Sleep -Seconds 2
    $rect = New-Object 'DesktopInput+Rect'
    [void][DesktopInput]::GetWindowRect($window, [ref]$rect)
    Write-Host "Actual workbench bounds $($rect.Left),$($rect.Top) to $($rect.Right),$($rect.Bottom)"
    Start-Sleep -Seconds 4
    $landingCapture = Read-Screen '01-startup'
    if ($landingCapture.Text -notmatch 'Token usage|Add your first project') {
        Click-Screen 753 290
        $landingCapture = Read-Screen '01-dismissed'
    }
    if ($landingCapture.Text -notmatch 'Token usage') {
        Click-Screen 90 50
        $landingCapture = Read-Screen '01-home'
    }
    Click-Text $landingCapture 'Token usage'
    Start-Sleep -Seconds 24
    $dashboard = Read-Screen '02-dashboard'
    Require-Text $dashboard 'Query usage'
    if ($dashboard.Text -notmatch 'No recorded usage|Connect to a WorkrPi node') { throw "The dashboard did not receive its node list: $($dashboard.Text)" }
    $windowBounds = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    Click-Screen 29 ($windowBounds.Bottom - $screen.Top - 33)
    $settings = Read-Screen '03-settings'
    if ($settings.Text -notmatch 'Resource Catalog') {
        Click-Screen 29 ($windowBounds.Bottom - $screen.Top - 33)
        $settings = Read-Screen '03-settings-open'
    }
    Click-Text $settings 'Resource Catalog'
    Click-Text (Read-Screen '04-catalog') 'Plugins'
    Click-Text (Read-Screen '05-grants') 'Revoke Panel Grants'
    Require-Text (Read-Screen '06-revoked') 'Panel grants revoked'
    [Windows.Forms.SendKeys]::SendWait('{ESC}')
    Start-Sleep -Milliseconds 800
    $current = Read-Screen '08-returned'
    if ($current.Text -match 'Resource Catalog') { throw 'The Settings overlay stayed open' }
    if ($current.Text -notmatch 'View recorded token usage') {
        Click-Text $current 'Token usage'
        Start-Sleep -Seconds 1
    }
    $fallback = Read-Screen '09-text-fallback'
    Require-Text $fallback 'View recorded token usage'
    if ($fallback.Text -match 'Query usage') { throw 'The interactive dashboard is still visible after revocation' }
    Write-Host 'Stock WorkrPi displayed the interactive dashboard and the revoked text fallback.'
} finally {
    Stop-Process -Id $app.Id -ErrorAction SilentlyContinue
    Get-Content $stderr -Tail 100
    Get-WinEvent -FilterHashtable @{LogName='Application'; StartTime=(Get-Date).AddMinutes(-3); Id=1000,1001} -ErrorAction SilentlyContinue |
        Where-Object Message -Match 'WorkrPi.exe' | Select-Object Id,Message | Format-List
}
