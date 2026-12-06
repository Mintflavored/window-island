[CmdletBinding()]
param([switch]$Remove)
$ErrorActionPreference = 'Stop'
$key = 'HKCU:\Software\WindowIsland'
if ($Remove) {
    if (Test-Path -LiteralPath $key) {
        Remove-ItemProperty -LiteralPath $key -Name DiscordVoiceChannel, DiscordBotToken -ErrorAction SilentlyContinue
    }
    return
}

$link = Read-Host 'Discord voice channel link (https://discord.com/channels/SERVER_ID/CHANNEL_ID)'
if ($link -notmatch '\Ahttps://(?:www\.)?discord\.com/channels/([0-9]{1,20})/([0-9]{1,20})/?\z') {
    throw 'Copy the link to a voice channel on your server.'
}
$location = "$($Matches[1])/$($Matches[2])"
$token = Read-Host 'Discord bot token' -AsSecureString
if (!$token.Length) { throw 'The bot token is empty.' }

Add-Type -AssemblyName System.Security
$pointer = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($token)
try {
    $clear = [Text.Encoding]::UTF8.GetBytes([Runtime.InteropServices.Marshal]::PtrToStringBSTR($pointer).Trim())
    $protected = [Security.Cryptography.ProtectedData]::Protect($clear, $null, 'CurrentUser')
    if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key | Out-Null }
    New-ItemProperty -LiteralPath $key -Name DiscordBotToken -PropertyType Binary -Value $protected -Force | Out-Null
    New-ItemProperty -LiteralPath $key -Name DiscordVoiceChannel -PropertyType String -Value $location -Force | Out-Null
    Write-Output 'Discord configuration saved. Reopen Window Island.'
} finally {
    if ($clear) { [Array]::Clear($clear, 0, $clear.Length) }
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($pointer)
    $token.Dispose()
}
