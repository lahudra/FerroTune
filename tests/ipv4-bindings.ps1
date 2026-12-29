# Run inside a child powershell.exe. Replace every system target before invoking the script.
$ErrorActionPreference = 'Stop'
$source = $source.Replace('HKLM:\SOFTWARE\FerroTune', 'Mock:\Journal').Replace('exit 0','return').Replace('exit 1','throw')
$source = $source.Replace('NetAdapter','FakeAdapter').Replace('ItemProperty','FakeProperty').Replace('New-Item ','New-FakeKey ').Replace('Test-Path','Test-FakeKey')
if ($source -match 'HKLM|HKCU|NetAdapter|ItemProperty') { throw 'Unexpected system target' }
$action = [scriptblock]::Create($source)
$adapter = [pscustomobject]@{Name='Ethernet [2]';InterfaceType=6;InterfaceGuid='{fefe1ac3-aad1-4a4c-af72-2f5503d56365}'}
$items = 'ms_tcpip','ms_tcpip6','ms_server','ms_lldp','other' | ForEach-Object {
    [pscustomobject]@{Name=$adapter.Name; ComponentID=$_; Enabled=($_ -ne 'ms_lldp')}
}
function Get-FakeAdapter { $adapter }
function Get-FakeAdapterBinding($Name) { if ($adapter.Name -like $Name) { $items } }
function Disable-FakeAdapterBinding($InputObject) {
    foreach ($i in $InputObject) {
        if ($i.ComponentID -notin 'ms_server','ms_tcpip6') { throw 'Unexpected target' }
        $i.Enabled = $false
        if ($deny) { throw 'Denied' }
    }
}
function Enable-FakeAdapterBinding($InputObject) {
    if ($InputObject.ComponentID -notin 'ms_server','ms_tcpip6') { throw 'Unexpected restore target' }
    $InputObject.Enabled = $true
}
function Test-FakeKey { $true }
function Get-FakeProperty { $store }
function New-FakeProperty($Name,$Value) { $store[$Name]=$Value }
function Set-FakeProperty($Name,$Value) { $store[$Name]=$Value }
function Remove-FakeProperty($Name) { $store.Remove($Name) }
$store = @{}
$env:FERROTUNE_BINDINGS = 'apply'
& $action
$original = $store.IPv4OnlyBindings
if (!$original -or ($items.Enabled -join '') -ne 'TrueFalseFalseFalseTrue') { throw 'Apply' }
& $action
if ($store.IPv4OnlyBindings -ne $original) { throw 'Changed journal on repeat' }
$env:FERROTUNE_BINDINGS = 'undo'
& $action
if ($store.Count -or ($items.Enabled -join '') -ne 'TrueTrueTrueFalseTrue') { throw 'Undo' }
$env:FERROTUNE_BINDINGS = 'apply'
$deny=$true
try { & $action; throw 'Expected failure' } catch { if ($_.Exception.Message -ne 'Denied') { throw } }
if ($store.Count -or ($items.Enabled -join '') -ne 'TrueTrueTrueFalseTrue') { throw 'Rollback' }
exit 0
