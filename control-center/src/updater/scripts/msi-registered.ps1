$ErrorActionPreference = 'Stop'
$i = New-Object -ComObject WindowsInstaller.Installer
$get = [System.Reflection.BindingFlags]::GetProperty
$products = $i.GetType().InvokeMember('RelatedProducts', $get, $null, $i, @('{5B151487-3B93-4F4E-A46C-3C0B2D0549AE}'))
foreach ($p in $products) {
    $state = $i.GetType().InvokeMember('ProductState', $get, $null, $i, @($p))
    if ($state -eq 5) { 'registered'; exit 0 }
}
exit 1
