$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$tasks = @(Get-ScheduledTask | Where-Object {
    $_.Settings.Enabled -and ($_.Triggers | Where-Object {
        $_.Enabled -and $_.CimClass.CimClassName -eq 'MSFT_TaskLogonTrigger'
    })
} | ForEach-Object {
    @{
        name = $_.TaskName
        folder = $_.TaskPath
        actions = @($_.Actions | ForEach-Object {
            @{ program = $_.Execute; arguments = $_.Arguments }
        })
    }
})
ConvertTo-Json -InputObject $tasks -Depth 4 -Compress
