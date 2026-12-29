$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$components = $env:FERROTUNE_COMPONENTS -split ','
$key = 'HKLM:\SOFTWARE\FerroTune'
$entry = 'IPv4OnlyBindings'

function Get-FerroBindings([string]$id) {
    $adapter = Get-NetAdapter -Physical | Where-Object {
        $_.InterfaceType -in 6,71 -and $_.InterfaceGuid -eq $id
    }
    if (!$adapter) { throw "Adapter unavailable: $id" }
    $name = [WildcardPattern]::Escape($adapter.Name)
    Get-NetAdapterBinding -Name $name | Where-Object { $_.Name -eq $adapter.Name }
}

function Restore-FerroBindings($records) {
    $errors = @()
    foreach ($record in $records) {
        try {
            $binding = Get-FerroBindings $record.id | Where-Object ComponentID -eq $record.component
            if (!$binding) { throw "Missing binding: $($record.component)" }
            if (!$binding.Enabled) {
                Enable-NetAdapterBinding -InputObject $binding -Confirm:$false
            }
        } catch { $errors += $_.Exception.Message }
    }
    if ($errors.Count) { throw ($errors -join ' / ') }
    foreach ($record in $records) {
        if (!(Get-FerroBindings $record.id | Where-Object { $_.ComponentID -eq $record.component -and $_.Enabled })) {
            throw "Not restored: $($record.component)"
        }
    }
}

try {
    $mode = $env:FERROTUNE_BINDINGS
    $saved = @()
    if (Test-Path -LiteralPath $key) {
        $json = (Get-ItemProperty -LiteralPath $key).$entry
        # Windows PowerShell 5.1 emits the entire JSON array as one pipeline object.
        if ($json) { $saved = @((ConvertFrom-Json -InputObject $json)) }
    }
    foreach ($record in $saved) {
        if ($record.component -notin $components -or !([guid]$record.id)) { throw 'Invalid binding journal' }
    }
    if ($mode -eq 'undo') {
        if (!$saved.Count) { throw 'No bindings were changed by FerroTune.' }
        Restore-FerroBindings $saved
        Remove-ItemProperty -LiteralPath $key -Name $entry
        exit 0
    }
    $pending = @()
    foreach ($adapter in Get-NetAdapter -Physical | Where-Object InterfaceType -in 6,71) {
        $id = $adapter.InterfaceGuid
        $enabled = @(Get-FerroBindings $id | Where-Object Enabled | ForEach-Object ComponentID)
        if ('ms_tcpip' -notin $enabled) { continue }
        foreach ($component in $components) {
            if ($component -in $enabled) {
                $pending += [pscustomobject]@{ id = $id; component = $component }
            }
        }
    }
    if ($mode -eq 'preview') {
        Write-Output $pending.Count
        exit 0
    }
    if ($mode -ne 'apply') { throw 'Unknown binding operation' }
    if (!$pending.Count) {
        if (!$saved.Count) { throw 'No eligible bindings on adapters with IPv4 enabled' }
        exit 0
    }
    $all = @($saved)
    foreach ($record in $pending) {
        if (!($saved | Where-Object { $_.id -eq $record.id -and $_.component -eq $record.component })) {
            $all += $record
        }
    }
    if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key | Out-Null }
    New-ItemProperty -LiteralPath $key -Name $entry -PropertyType String -Force -Value (ConvertTo-Json -InputObject $all -Compress) | Out-Null
    try {
        foreach ($group in $pending | Group-Object id) {
            $bindings = @(Get-FerroBindings $group.Name | Where-Object { $_.Enabled -and $_.ComponentID -in $group.Group.component })
            if ($bindings.Count) { Disable-NetAdapterBinding -InputObject $bindings -Confirm:$false }
            $after = @(Get-FerroBindings $group.Name | Where-Object Enabled | ForEach-Object ComponentID)
            if ('ms_tcpip' -notin $after -or ($after | Where-Object { $_ -in $components })) {
                throw "Binding verification failed: $($group.Name)"
            }
        }
    } catch {
        $reason = $_.Exception.Message
        Restore-FerroBindings $pending
        if ($saved.Count) { Set-ItemProperty -LiteralPath $key -Name $entry -Value $json }
        else { Remove-ItemProperty -LiteralPath $key -Name $entry }
        throw $reason
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
