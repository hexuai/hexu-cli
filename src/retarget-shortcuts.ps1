# Points shortcuts to hexu-ui below $env:HEXU_OPT at $env:HEXU_UI_APP. Others stay as they are.
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject WScript.Shell
$folders = @(
    "$env:APPDATA\Microsoft\Windows\Start Menu\Programs"
    "$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"
    [Environment]::GetFolderPath('Desktop')
) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
foreach ($folder in $folders) {
    foreach ($file in Get-ChildItem -LiteralPath $folder -Filter *.lnk -File) {
        $link = $shell.CreateShortcut($file.FullName)
        $target = $link.TargetPath
        if (!$target.StartsWith("$env:HEXU_OPT\", 'OrdinalIgnoreCase') -or
            (Split-Path -Leaf $target) -ne 'hexu-ui.exe' -or $target -eq $env:HEXU_UI_APP) { continue }
        $link.TargetPath = $env:HEXU_UI_APP
        $link.WorkingDirectory = Split-Path -Parent $env:HEXU_UI_APP
        $link.IconLocation = "$env:HEXU_UI_APP,0"
        $link.Save()
    }
}
