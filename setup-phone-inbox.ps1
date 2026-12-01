#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [string]$InterfaceAlias,
    [ipaddress]$LocalAddress,
    [switch]$UsePhoneAccount,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$name = 'WindowIsland'
$ruleName = 'WindowIsland-PhoneInbox-SMB'
$account = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$phoneName = 'WindowIslandPhone'
$phoneLogin = "$env:COMPUTERNAME\$phoneName"
$phoneDescription = 'Window Island SMB inbox account'
$phone = Get-LocalUser -Name $phoneName -ErrorAction SilentlyContinue
if ($UsePhoneAccount -and $phone -and $phone.Description -ne $phoneDescription) {
    throw 'The phone account name is already in use.'
}
$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'WindowIsland'
$folder = Join-Path $root 'iPhone'
$share = Get-SmbShare -Name $name -ErrorAction SilentlyContinue
if ($share -and $share.Path -ne $folder) {
    throw "SMB share $name is already in use by another folder."
}

if ($Remove) {
    if ($share) { Remove-SmbShare -Name $name -Force }
    Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    if ($phone -and $phone.Description -eq $phoneDescription) {
        Disable-LocalUser -SID $phone.SID
    }
    return
}

if (-not $InterfaceAlias -or -not $LocalAddress -or
    $LocalAddress.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork) {
    throw 'Supply the home network adapter and its IPv4 address.'
}
$address = $LocalAddress.GetAddressBytes()
$isPrivate = $address[0] -eq 10 -or
    ($address[0] -eq 172 -and $address[1] -ge 16 -and $address[1] -le 31) -or
    ($address[0] -eq 192 -and $address[1] -eq 168)
if (-not $isPrivate) { throw 'The SMB inbox requires a private IPv4 address.' }

$adapterAddress = Get-NetIPAddress -IPAddress $LocalAddress.IPAddressToString -AddressFamily IPv4 |
    Where-Object InterfaceAlias -eq $InterfaceAlias | Select-Object -First 1
if (-not $adapterAddress) { throw 'That IPv4 address is not assigned to the named adapter.' }
$profile = Get-NetConnectionProfile -InterfaceIndex $adapterAddress.InterfaceIndex
if (-not $profile -or $profile.NetworkCategory -eq 'DomainAuthenticated') {
    throw 'Use this setup on a home network.'
}
if ($adapterAddress.PrefixLength -lt 16) { throw 'The selected subnet is too broad for the phone inbox.' }
if ((Get-Service -Name LanmanServer).Status -ne 'Running') { throw 'The Windows Server service is not running.' }

# Limit the rule to this IPv4 subnet, interface and local network profile.
$network = for ($i = 0; $i -lt 4; $i++) {
    $bits = [Math]::Min(8, [Math]::Max(0, $adapterAddress.PrefixLength - 8 * $i))
    $mask = 256 - [int][Math]::Pow(2, 8 - $bits)
    $address[$i] -band $mask
}
$networkPrefix = "$($network -join '.')/$($adapterAddress.PrefixLength)"
New-Item -ItemType Directory -Path $folder -Force | Out-Null
foreach ($path in @($root, $folder)) {
    if ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'The inbox must be a local folder.'
    }
}

function Read-PhonePassword {
    Add-Type -AssemblyName System.Windows.Forms
    $form = [Windows.Forms.Form]::new()
    $form.Text = 'Window Island — пароль для iPhone'
    $form.StartPosition = 'CenterScreen'
    $form.FormBorderStyle = 'FixedDialog'
    $form.MinimizeBox = $false
    $form.MaximizeBox = $false
    $form.TopMost = $true
    $form.ClientSize = [Drawing.Size]::new(424, 171)

    $label = [Windows.Forms.Label]::new()
    $label.Text = "Придумай отдельный пароль для $phoneLogin (от 12 символов)."
    $label.Location = [Drawing.Point]::new(16, 13)
    $label.Size = [Drawing.Size]::new(392, 34)
    $form.Controls.Add($label)

    $first = [Windows.Forms.TextBox]::new()
    $second = [Windows.Forms.TextBox]::new()
    foreach ($inputBox in @($first, $second)) {
        $inputBox.UseSystemPasswordChar = $true
        $inputBox.Width = 392
        $form.Controls.Add($inputBox)
    }
    $first.Location = [Drawing.Point]::new(16, 49)
    $first.PlaceholderText = 'Новый пароль'
    $second.Location = [Drawing.Point]::new(16, 79)
    $second.PlaceholderText = 'Повтори пароль'

    $save = [Windows.Forms.Button]::new()
    $save.Text = 'Сохранить'
    $save.Location = [Drawing.Point]::new(223, 123)
    $save.Width = 89
    $save.DialogResult = 'OK'
    $cancel = [Windows.Forms.Button]::new()
    $cancel.Text = 'Отмена'
    $cancel.Location = [Drawing.Point]::new(319, 123)
    $cancel.Width = 89
    $cancel.DialogResult = 'Cancel'
    $form.Controls.Add($save)
    $form.Controls.Add($cancel)
    $form.AcceptButton = $save
    $form.CancelButton = $cancel
    $save.Enabled = $false
    $validate = { $save.Enabled = $first.TextLength -ge 12 -and $first.Text -ceq $second.Text }
    $first.Add_TextChanged($validate)
    $second.Add_TextChanged($validate)

    try {
        if ($form.ShowDialog() -eq 'OK') {
            return (ConvertTo-SecureString -AsPlainText -Force $first.Text)
        }
    } finally {
        $first.Clear()
        $second.Clear()
        $form.Dispose()
    }
}

$password = $null
if ($UsePhoneAccount) {
    $password = Read-PhonePassword
    if (-not $password) { throw 'Phone account setup was canceled.' }
}

$created = $false
$phoneCreated = $false
$addedShareAccess = $false
$previousAcl = $null
try {
    if (-not $share) {
        $options = @{
            Name = $name
            Path = $folder
            ChangeAccess = $account
            EncryptData = $true
            CachingMode = 'None'
            FolderEnumerationMode = 'AccessBased'
            Description = 'Window Island iPhone inbox'
        }
        New-SmbShare @options | Out-Null
        $created = $true
    }
    $allowed = @(Get-SmbShareAccess -Name $name | Where-Object AccessControlType -eq 'Allow')
    $permitted = @($account)
    if ($UsePhoneAccount -or ($phone -and $phone.Description -eq $phoneDescription)) {
        $permitted += $phoneLogin
    }
    if ($allowed.Where({ $_.AccountName -eq $account -and $_.AccessRight -in @('Change','Full') }).Count -ne 1 -or
        $allowed.Where({ $_.AccountName -notin $permitted }).Count -gt 0 -or
        -not (Get-SmbShare -Name $name).EncryptData) {
        throw 'The inbox share has unexpected permissions or encryption is disabled.'
    }
    if ($UsePhoneAccount) {
        if (-not $phone) {
            $phone = New-LocalUser -Name $phoneName -Password $password -Description $phoneDescription -Disabled
            $phoneCreated = $true
        }
        $previousAcl = Get-Acl -LiteralPath $folder
        $acl = Get-Acl -LiteralPath $folder
        $permission = [Security.AccessControl.FileSystemAccessRule]::new(
            $phone.SID, 'Modify', 'ContainerInherit,ObjectInherit', 'None', 'Allow'
        )
        $acl.SetAccessRule($permission)
        Set-Acl -LiteralPath $folder -AclObject $acl
        if ($allowed.Where({ $_.AccountName -eq $phoneLogin -and $_.AccessRight -eq 'Change' }).Count -eq 0) {
            if ($allowed.Where({ $_.AccountName -eq $phoneLogin }).Count -gt 0) {
                throw 'The phone account has unexpected share permissions.'
            }
            Grant-SmbShareAccess -Name $name -AccountName $phoneLogin -AccessRight Change -Force | Out-Null
            $addedShareAccess = $true
        }
    }
    $rule = @{
        Name = $ruleName
        Profile = $profile.NetworkCategory.ToString()
        InterfaceAlias = $InterfaceAlias
        LocalAddress = $LocalAddress.IPAddressToString
        RemoteAddress = $networkPrefix
        Protocol = 'TCP'
        LocalPort = 445
        Direction = 'Inbound'
        Action = 'Allow'
        Enabled = 'True'
    }
    if (Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue) {
        Set-NetFirewallRule @rule
    } else {
        New-NetFirewallRule @rule -DisplayName 'Window Island iPhone inbox (SMB)' -EdgeTraversalPolicy Block | Out-Null
    }
    if ($UsePhoneAccount) {
        if (-not $phoneCreated) { Set-LocalUser -SID $phone.SID -Password $password }
        Enable-LocalUser -SID $phone.SID
    }
} catch {
    if ($created) { Remove-SmbShare -Name $name -Force -ErrorAction SilentlyContinue }
    elseif ($addedShareAccess) {
        Revoke-SmbShareAccess -Name $name -AccountName $phoneLogin -Force -ErrorAction SilentlyContinue | Out-Null
    }
    if ($previousAcl) { Set-Acl -LiteralPath $folder -AclObject $previousAcl -ErrorAction SilentlyContinue }
    if ($phoneCreated) { Remove-LocalUser -SID $phone.SID -ErrorAction SilentlyContinue }
    throw
} finally {
    if ($password) { $password.Dispose() }
}
$login = if ($UsePhoneAccount) { $phoneLogin } else { $account }
Write-Output "smb://$LocalAddress  $name  $login"

