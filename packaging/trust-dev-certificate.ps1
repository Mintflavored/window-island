$ErrorActionPreference = 'Stop'
$path = Join-Path $PSScriptRoot 'artifacts\WindowIsland-Development.cer'
$expected = 'E0FB58FBB1F98A060774AC8793753F90B3D3D6F6'
$cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($path)
if ($cert.Thumbprint -ne $expected) { throw 'Certificate fingerprint mismatch.' }
Import-Certificate -FilePath $path -CertStoreLocation 'Cert:\LocalMachine\TrustedPeople' | Out-Null
if (-not (Test-Path -LiteralPath "Cert:\LocalMachine\TrustedPeople\$expected")) { throw 'Certificate was not installed.' }
