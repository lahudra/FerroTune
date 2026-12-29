# Read-only. Run Windows PowerShell x64 elevated for other users and the image.
$ErrorActionPreference='Stop'
$os=Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$services=foreach($n in 'DiagTrack','dmwappushservice','WerSvc','DPS','WdiServiceHost','WdiSystemHost',
'diagsvc','wercplsupport','TroubleshootingSvc','whesvc',
'diagnosticshub.standardcollector.service','PcaSvc','TrkWks','WpcMonSvc','CscService','RetailDemo','PhoneSvc','Fax',
'Spooler','PrintNotify','PrintScanBrokerService','stisvc','MapsBroker','StorSvc','WlanSvc','bthserv',
'RpcSs','DcomLaunch','RpcEptMapper','NlaSvc','Dnscache','Dhcp','BFE','mpssvc','WinDefend','SysMain','WSearch'){
    $path="HKLM:\SYSTEM\CurrentControlSet\Services\$n"
    try{
        $service=Get-Service -Name $n
        $key=Get-ItemProperty -LiteralPath $path
        [pscustomobject]@{Name=$n;Status="$($service.Status)";Start=$key.Start;Delayed=$key.DelayedAutoStart
            Trigger=Test-Path "$path\TriggerInfo";Requires=@($service.ServicesDependedOn.Name);Dependents=@($service.DependentServices.Name)}
    }catch{[pscustomobject]@{Name=$n;Error=$_.Exception.Message}}
}
$tasks=Get-ScheduledTask | Where-Object TaskPath -Match '\\(Application Experience|Customer Experience Improvement Program|Feedback|Autochk|DiskDiagnostic|Windows Error Reporting)\\' |
    Select-Object TaskPath,TaskName,@{n='State';e={$_.State.ToString()}},@{n='Enabled';e={$_.Settings.Enabled}}
$policies=foreach($path in @('HKLM:\SOFTWARE\Policies\Microsoft\Windows\DataCollection',
    'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection','HKLM:\SOFTWARE\Microsoft\PolicyManager\current\device\System')){
    $item=Get-ItemProperty -LiteralPath $path -ErrorAction SilentlyContinue
    [pscustomobject]@{Path=$path;AllowTelemetry=$item.AllowTelemetry;WinningProvider=$item.AllowTelemetry_WinningProvider}
}
$names='Microsoft.GamingApp','Microsoft.XboxGamingOverlay','Microsoft.Xbox.TCUI','Microsoft.XboxIdentityProvider','Microsoft.XboxGameCallableUI'
$current=@(Get-AppxPackage | Where-Object Name -in $names | Select-Object Name,NonRemovable)
try{
    $all=@(Get-AppxPackage -AllUsers | Where-Object Name -in $names | Select-Object Name,NonRemovable,@{n='Profiles';e={@($_.PackageUserInformation | Where-Object InstallState -eq Installed).Count}})
}catch{$all=$_.Exception.Message}
try{
    $new=@(Get-AppxProvisionedPackage -Online | Where-Object DisplayName -in $names | ForEach-Object DisplayName)
}catch{$new=$_.Exception.Message}
[ordered]@{Version=$os.DisplayVersion;Build=$os.CurrentBuild;Edition=$os.EditionID
    Services=$services;Tasks=$tasks;Policies=$policies;User=$current;AllUsers=$all;Provisioned=$new
} | ConvertTo-Json -Depth 5
